//! Windows backend: low-level keyboard hook, `SendInput`, and window styles for the floating bar.

use std::collections::HashSet;
use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, LPARAM, LRESULT, POINT, RECT, WPARAM,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::{
    RegDeleteKeyValueW, RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateMutexW, OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_UNICODE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetCursorPos, GetForegroundWindow, GetMessageW, GetWindowLongPtrW, GetWindowTextW, GetWindowThreadProcessId,
    SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowsHookExW, ShowWindow, SystemParametersInfoW, GWL_EXSTYLE,
    HWND_TOPMOST, KBDLLHOOKSTRUCT, MSG, SPI_GETWORKAREA, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE,
    WH_KEYBOARD_LL, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WS_EX_APPWINDOW, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

use crate::{AppInfo, HotkeyEvent};

const VK_SHIFT: u32 = 0x10;
const VK_CONTROL: u32 = 0x11;
const VK_MENU: u32 = 0x12;
const VK_RETURN: u16 = 0x0D;
const VK_V: u16 = 0x56;
const VK_LWIN: u32 = 0x5B;
const VK_RWIN: u32 = 0x5C;
const VK_LSHIFT: u32 = 0xA0;
const VK_RSHIFT: u32 = 0xA1;
const VK_LCONTROL: u32 = 0xA2;
const VK_RCONTROL: u32 = 0xA3;
const VK_LMENU: u32 = 0xA4;
const VK_RMENU: u32 = 0xA5;
/// A key code no keyboard has. Sending it while Win or Alt is held stops Windows from opening
/// the Start menu or a window menu when that key is released on its own.
const VK_MASK: u16 = 0xE8;
const LLKHF_INJECTED: u32 = 0x10;

/// The virtual-key codes a key name stands for (`Ctrl` is either Ctrl key).
fn key_codes(name: &str) -> Option<Vec<u32>> {
    let n = name.trim().to_ascii_lowercase();
    let codes = match n.as_str() {
        "ctrl" | "control" => vec![VK_LCONTROL, VK_RCONTROL],
        "shift" => vec![VK_LSHIFT, VK_RSHIFT],
        "alt" => vec![VK_LMENU, VK_RMENU],
        "win" | "super" | "meta" => vec![VK_LWIN, VK_RWIN],
        "leftctrl" => vec![VK_LCONTROL],
        "rightctrl" => vec![VK_RCONTROL],
        "leftshift" => vec![VK_LSHIFT],
        "rightshift" => vec![VK_RSHIFT],
        "leftalt" => vec![VK_LMENU],
        "rightalt" => vec![VK_RMENU],
        "leftwin" => vec![VK_LWIN],
        "rightwin" => vec![VK_RWIN],
        "space" => vec![0x20],
        "capslock" => vec![0x14],
        "tab" => vec![0x09],
        "escape" | "esc" => vec![0x1B],
        "insert" => vec![0x2D],
        "pause" => vec![0x13],
        "scrolllock" => vec![0x91],
        "menu" => vec![0x5D],
        _ => {
            if let Some(num) = n.strip_prefix('f').and_then(|d| d.parse::<u32>().ok()) {
                if (1..=24).contains(&num) {
                    return Some(vec![0x70 + num - 1]);
                }
            }
            let mut chars = n.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) if c.is_ascii_alphanumeric() => vec![c.to_ascii_uppercase() as u32],
                _ => return None,
            }
        }
    };
    Some(codes)
}

fn is_modifier(vk: u32) -> bool {
    matches!(vk, VK_LSHIFT | VK_RSHIFT | VK_LCONTROL | VK_RCONTROL | VK_LMENU | VK_RMENU | VK_LWIN | VK_RWIN)
}

fn key_is_down(vk: u32) -> bool {
    unsafe { (GetAsyncKeyState(vk as i32) as u16 & 0x8000) != 0 }
}

struct HookState {
    /// One entry per key of the shortcut: the codes that satisfy it.
    binding: Vec<Vec<u32>>,
    down: HashSet<u32>,
    active: bool,
    /// After an interruption: wait until every shortcut key is up before arming again.
    blocked: bool,
    on_event: Arc<dyn Fn(HotkeyEvent) + Send + Sync>,
}

impl HookState {
    fn in_binding(&self, vk: u32) -> bool {
        self.binding.iter().any(|codes| codes.contains(&vk))
    }

    fn satisfied(&self) -> bool {
        !self.binding.is_empty()
            && self.binding.iter().all(|codes| codes.iter().any(|c| self.down.contains(c)))
            && self.down.iter().all(|&vk| self.in_binding(vk))
    }

    fn needs_mask(&self) -> bool {
        self.binding.iter().flatten().any(|&vk| matches!(vk, VK_LWIN | VK_RWIN | VK_LMENU | VK_RMENU))
    }

    /// Handles one physical key event. Returns the event to report and whether to swallow the key.
    fn key(&mut self, vk: u32, down: bool) -> (Option<HotkeyEvent>, bool) {
        if down {
            let repeat = self.down.contains(&vk);
            // Forget keys whose release we never saw (lock screen, elevated windows).
            self.down.retain(|&k| k == vk || key_is_down(k));
            self.down.insert(vk);
            if repeat {
                return (None, self.active && self.in_binding(vk) && !is_modifier(vk));
            }
            if self.active {
                if !self.in_binding(vk) {
                    self.active = false;
                    self.blocked = true;
                    return (Some(HotkeyEvent::Interrupted), false);
                }
                return (None, !is_modifier(vk));
            }
            if !self.blocked && self.satisfied() {
                self.active = true;
                return (Some(HotkeyEvent::Pressed), !is_modifier(vk));
            }
            (None, false)
        } else {
            self.down.remove(&vk);
            let ours = self.in_binding(vk);
            if !self.down.iter().any(|&k| self.in_binding(k)) {
                self.blocked = false;
            }
            if self.active && ours {
                self.active = false;
                return (Some(HotkeyEvent::Released), !is_modifier(vk));
            }
            (None, false)
        }
    }
}

static STATE: OnceLock<Mutex<HookState>> = OnceLock::new();

unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let info = &*(lparam as *const KBDLLHOOKSTRUCT);
        let msg = wparam as u32;
        let down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
        let up = msg == WM_KEYUP || msg == WM_SYSKEYUP;
        if (down || up) && info.flags & LLKHF_INJECTED == 0 {
            if let Some(state) = STATE.get() {
                let (event, swallow, callback, mask) = {
                    let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                    let (event, swallow) = s.key(info.vkCode, down);
                    (event, swallow, s.on_event.clone(), s.needs_mask())
                };
                if let Some(event) = event {
                    if event == HotkeyEvent::Pressed && mask {
                        send_keys(&[(VK_MASK, false), (VK_MASK, true)]);
                    }
                    callback(event);
                }
                if swallow {
                    return 1;
                }
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam)
}

pub struct Hotkey;

impl Hotkey {
    pub fn install(keys: &[String], on_event: Box<dyn Fn(HotkeyEvent) + Send + Sync>) -> Result<Hotkey> {
        let state = HookState {
            binding: parse_binding(keys),
            down: HashSet::new(),
            active: false,
            blocked: false,
            on_event: Arc::from(on_event),
        };
        if STATE.set(Mutex::new(state)).is_err() {
            bail!("the hotkey is already installed");
        }
        let (tx, rx) = std::sync::mpsc::channel::<bool>();
        std::thread::Builder::new().name("dicte-hotkey".into()).spawn(move || unsafe {
            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(hook_proc), GetModuleHandleW(std::ptr::null()), 0);
            let _ = tx.send(!hook.is_null());
            if hook.is_null() {
                return;
            }
            // A low-level hook is called through this thread's message loop.
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {}
        })?;
        match rx.recv() {
            Ok(true) => Ok(Hotkey),
            _ => Err(anyhow!("Windows refused the keyboard hook")),
        }
    }

    pub fn set_keys(keys: &[String]) {
        if let Some(state) = STATE.get() {
            let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
            s.binding = parse_binding(keys);
            s.active = false;
            s.blocked = false;
        }
    }
}

fn parse_binding(keys: &[String]) -> Vec<Vec<u32>> {
    keys.iter()
        .filter_map(|k| {
            let codes = key_codes(k);
            if codes.is_none() {
                log::warn!("unknown key name {k:?} in the hotkey");
            }
            codes
        })
        .collect()
}

fn key_input(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    }
}

fn send(inputs: &[INPUT]) -> bool {
    if inputs.is_empty() {
        return true;
    }
    let sent = unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
    sent as usize == inputs.len()
}

/// Presses or releases virtual keys: `(key, is_release)`.
fn send_keys(keys: &[(u16, bool)]) -> bool {
    let inputs: Vec<INPUT> =
        keys.iter().map(|&(vk, up)| key_input(vk, 0, if up { KEYEVENTF_KEYUP } else { 0 })).collect();
    send(&inputs)
}

pub fn type_text(text: &str) -> Result<()> {
    let env = |name: &str, default: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(default);
    // An application that falls behind the injected keys shows the wrong characters (the new
    // Windows Notepad replaces every late one with the newest), so keys go out one character at a
    // time with a pause that slow text boxes can keep up with, right-to-left text included.
    let burst = env("DICTE_TYPE_BURST", 1) as usize * 2;
    let pause = env("DICTE_TYPE_PAUSE_MS", 20);
    let mut inputs: Vec<INPUT> = Vec::new();
    let flush = |inputs: &mut Vec<INPUT>| -> Result<()> {
        if !send(inputs) {
            bail!("Windows blocked the simulated typing (is the target window running as administrator?)");
        }
        inputs.clear();
        // Give slow applications a moment between bursts.
        std::thread::sleep(Duration::from_millis(pause));
        Ok(())
    };
    for ch in text.chars() {
        match ch {
            '\r' => {}
            '\n' => {
                inputs.push(key_input(VK_RETURN, 0, 0));
                inputs.push(key_input(VK_RETURN, 0, KEYEVENTF_KEYUP));
            }
            _ => {
                let mut units = [0u16; 2];
                for &unit in ch.encode_utf16(&mut units).iter() {
                    inputs.push(key_input(0, unit, KEYEVENTF_UNICODE));
                    inputs.push(key_input(0, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP));
                }
            }
        }
        if inputs.len() >= burst {
            flush(&mut inputs)?;
        }
    }
    flush(&mut inputs)
}

pub fn press_paste() -> Result<()> {
    let ctrl = VK_CONTROL as u16;
    if !send_keys(&[(ctrl, false), (VK_V, false), (VK_V, true), (ctrl, true)]) {
        bail!("Windows blocked the paste shortcut (is the target window running as administrator?)");
    }
    Ok(())
}

pub fn wait_modifiers_released(timeout: Duration) {
    let start = Instant::now();
    let held = || [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN].iter().any(|&vk| key_is_down(vk));
    while held() && start.elapsed() < timeout {
        std::thread::sleep(Duration::from_millis(10));
    }
}

pub fn foreground_app() -> AppInfo {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.is_null() {
            return AppInfo::default();
        }
        let mut title = [0u16; 512];
        let n = GetWindowTextW(hwnd, title.as_mut_ptr(), title.len() as i32).max(0) as usize;
        let window_title = String::from_utf16_lossy(&title[..n]);

        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut pid);
        let mut exe = String::new();
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if !process.is_null() {
            let mut path = [0u16; 1024];
            let mut len = path.len() as u32;
            if QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut len) != 0 {
                let full = String::from_utf16_lossy(&path[..len as usize]);
                exe = full.rsplit(['\\', '/']).next().unwrap_or("").to_string();
            }
            CloseHandle(process);
        }
        AppInfo { exe, window_title }
    }
}

pub fn single_instance(name: &str) -> bool {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        // The handle is kept for the life of the process on purpose.
        let handle = CreateMutexW(std::ptr::null(), 0, wide.as_ptr());
        !handle.is_null() && GetLastError() != ERROR_ALREADY_EXISTS
    }
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Programs started at sign-in for this user (no administrator rights needed).
const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

/// Adds (`Some(command)`) or removes (`None`) the program `name` from the ones started at sign-in.
pub fn set_autostart(name: &str, command: Option<&str>) -> Result<()> {
    let (key, value) = (wide(RUN_KEY), wide(name));
    let status = unsafe {
        match command {
            Some(command) => {
                let data = wide(command);
                RegSetKeyValueW(
                    HKEY_CURRENT_USER,
                    key.as_ptr(),
                    value.as_ptr(),
                    REG_SZ,
                    data.as_ptr() as *const c_void,
                    (data.len() * 2) as u32,
                )
            }
            None => match RegDeleteKeyValueW(HKEY_CURRENT_USER, key.as_ptr(), value.as_ptr()) {
                ERROR_FILE_NOT_FOUND => 0,
                status => status,
            },
        }
    };
    if status != 0 {
        bail!("Windows refused to change the programs started at sign-in (error {status})");
    }
    Ok(())
}

/// The command registered to start `name` at sign-in, if any.
pub fn autostart_command(name: &str) -> Option<String> {
    let (key, value) = (wide(RUN_KEY), wide(name));
    let mut buffer = vec![0u16; 1024];
    let mut size = (buffer.len() * 2) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_SZ,
            std::ptr::null_mut(),
            buffer.as_mut_ptr() as *mut c_void,
            &mut size,
        )
    };
    if status != 0 {
        return None;
    }
    let len = (size as usize / 2).saturating_sub(1);
    Some(String::from_utf16_lossy(&buffer[..len]))
}

pub fn cursor_pos() -> (i32, i32) {
    let mut point = POINT { x: 0, y: 0 };
    unsafe {
        GetCursorPos(&mut point);
    }
    (point.x, point.y)
}

/// Whether Windows is set to the dark theme for applications.
pub fn system_prefers_dark() -> bool {
    let key: Vec<u16> = "Software\\Microsoft\\Windows\\CurrentVersion\\Themes\\Personalize\0".encode_utf16().collect();
    let value: Vec<u16> = "AppsUseLightTheme\0".encode_utf16().collect();
    let mut data = 1u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            value.as_ptr(),
            RRF_RT_REG_DWORD,
            std::ptr::null_mut(),
            &mut data as *mut u32 as *mut c_void,
            &mut size,
        )
    };
    status == 0 && data == 0
}

pub fn make_overlay(handle: isize) {
    let hwnd = handle as *mut c_void;
    unsafe {
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let style = (style | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST) & !WS_EX_APPWINDOW;
        // The taskbar only notices the change when the window is shown again.
        ShowWindow(hwnd, SW_HIDE);
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, style as isize);
        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
    }
}

pub fn place(handle: isize, x: i32, y: i32, width: i32, height: i32) {
    let hwnd = handle as *mut c_void;
    unsafe {
        // The windowing library may rewrite the styles; make sure ours are still there.
        let style = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32;
        let wanted = (style | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST) & !WS_EX_APPWINDOW;
        if wanted != style {
            SetWindowLongPtrW(hwnd, GWL_EXSTYLE, wanted as isize);
        }
        SetWindowPos(hwnd, HWND_TOPMOST, x, y, width, height, SWP_NOACTIVATE);
    }
}

pub fn bring_to_front(handle: isize) {
    unsafe {
        SetForegroundWindow(handle as *mut c_void);
    }
}

pub fn set_visible(handle: isize, visible: bool) {
    unsafe {
        ShowWindow(handle as *mut c_void, if visible { SW_SHOWNOACTIVATE } else { SW_HIDE });
    }
}

pub fn work_area() -> (i32, i32, i32, i32) {
    let mut rect = RECT { left: 0, top: 0, right: 1920, bottom: 1080 };
    unsafe {
        SystemParametersInfoW(SPI_GETWORKAREA, 0, &mut rect as *mut RECT as *mut c_void, 0);
    }
    (rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state(keys: &[&str]) -> HookState {
        let keys: Vec<String> = keys.iter().map(|k| k.to_string()).collect();
        HookState {
            binding: parse_binding(&keys),
            down: HashSet::new(),
            active: false,
            blocked: false,
            on_event: Arc::new(|_| {}),
        }
    }

    #[test]
    fn parses_key_names() {
        assert_eq!(key_codes("Ctrl"), Some(vec![VK_LCONTROL, VK_RCONTROL]));
        assert_eq!(key_codes("F9"), Some(vec![0x78]));
        assert_eq!(key_codes("a"), Some(vec![0x41]));
        assert_eq!(key_codes("nonsense"), None);
    }

    #[test]
    fn release_ends_an_active_shortcut() {
        // Key state is tracked from the events alone here: the physical keys are not down, so the
        // stale-key cleanup would drop them. Fill `down` directly to model held keys.
        let mut s = state(&["Ctrl", "Win"]);
        s.down.insert(VK_LCONTROL);
        s.down.insert(VK_LWIN);
        s.active = true;
        assert_eq!(s.key(VK_LWIN, false), (Some(HotkeyEvent::Released), false));
        assert!(!s.active);
        assert_eq!(s.key(VK_LCONTROL, false), (None, false));
    }

    #[test]
    fn satisfied_only_without_extra_keys() {
        let mut s = state(&["Ctrl", "Win"]);
        s.down.insert(VK_RCONTROL);
        assert!(!s.satisfied());
        s.down.insert(VK_LWIN);
        assert!(s.satisfied());
        s.down.insert(0x44); // D
        assert!(!s.satisfied());
    }
}
