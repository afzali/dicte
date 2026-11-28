//! Operating-system glue. Everything the desktop app needs from the OS goes through this crate,
//! so porting Dicte to another system means adding one module here.

use std::time::Duration;

use anyhow::Result;

#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as imp;

#[cfg(not(windows))]
mod unsupported;
#[cfg(not(windows))]
use unsupported as imp;

pub mod keys;

/// What the global hotkey reports. Called on the hotkey thread; must return quickly.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HotkeyEvent {
    /// All keys of the shortcut are down.
    Pressed,
    /// One of them was released.
    Released,
    /// Another key was pressed while the shortcut was held: the user meant a different shortcut.
    Interrupted,
}

/// A system-wide keyboard shortcut made of keys that are held together (e.g. Ctrl+Win).
pub struct Hotkey {
    _inner: imp::Hotkey,
}

impl Hotkey {
    /// `keys` are names from [`keys::KEY_NAMES`]. Only one `Hotkey` can exist per process.
    pub fn install(keys: &[String], on_event: impl Fn(HotkeyEvent) + Send + Sync + 'static) -> Result<Hotkey> {
        Ok(Hotkey { _inner: imp::Hotkey::install(keys, Box::new(on_event))? })
    }

    /// Changes the keys of the installed shortcut.
    pub fn set_keys_global(keys: &[String]) {
        imp::Hotkey::set_keys(keys)
    }
}

/// Types `text` into whatever has the keyboard focus, as if it came from the keyboard.
pub fn type_text(text: &str) -> Result<()> {
    imp::type_text(text)
}

/// Inserts `text` by putting it on the clipboard and pressing the paste shortcut; the previous
/// clipboard text is put back afterwards.
pub fn paste_text(text: &str) -> Result<()> {
    let mut clipboard = arboard::Clipboard::new()?;
    let previous = clipboard.get_text().ok();
    let previous_image = if previous.is_none() { clipboard.get_image().ok() } else { None };
    set_private(&mut clipboard, text)?;
    std::thread::sleep(Duration::from_millis(40));
    imp::press_paste()?;
    // The application reads the clipboard when it handles the shortcut; give it time to.
    std::thread::sleep(Duration::from_millis(300));
    match previous {
        Some(previous) => {
            let _ = set_private(&mut clipboard, &previous);
        }
        None => match previous_image {
            Some(image) => {
                let _ = clipboard.set_image(image);
            }
            None => {
                let _ = clipboard.clear();
            }
        },
    }
    Ok(())
}

/// Puts text on the clipboard without it entering the clipboard history or cloud sync.
fn set_private(clipboard: &mut arboard::Clipboard, text: &str) -> Result<()> {
    #[cfg(windows)]
    {
        use arboard::SetExtWindows;
        clipboard.set().exclude_from_history().exclude_from_cloud().text(text.to_string())?;
    }
    #[cfg(not(windows))]
    clipboard.set_text(text.to_string())?;
    Ok(())
}

pub fn copy_to_clipboard(text: &str) -> Result<()> {
    arboard::Clipboard::new()?.set_text(text.to_string())?;
    Ok(())
}

/// Waits until Ctrl, Shift, Alt and the Windows/Command key are all up (or `timeout` passes), so
/// typed text is not taken for a keyboard shortcut.
pub fn wait_modifiers_released(timeout: Duration) {
    imp::wait_modifiers_released(timeout)
}

/// The application that currently has the keyboard focus.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppInfo {
    /// Executable file name, e.g. `chrome.exe`.
    pub exe: String,
    pub window_title: String,
}

pub fn foreground_app() -> AppInfo {
    imp::foreground_app()
}

/// Starting the application when the user signs in.
pub mod autostart {
    use anyhow::Result;

    use super::imp;

    const NAME: &str = "Dicte";

    /// The command that starts this executable quietly (window hidden).
    fn command() -> Result<String> {
        Ok(format!("\"{}\" --hidden", std::env::current_exe()?.display()))
    }

    /// Turns starting at sign-in on or off. Turning it on again after the executable has moved
    /// (Dicte is portable) points the entry at the new location.
    pub fn set(enabled: bool) -> Result<()> {
        if enabled {
            imp::set_autostart(NAME, Some(&command()?))
        } else {
            imp::set_autostart(NAME, None)
        }
    }

    /// Whether this executable is registered to start at sign-in.
    pub fn is_enabled() -> bool {
        match (imp::autostart_command(NAME), command()) {
            (Some(registered), Ok(ours)) => registered.eq_ignore_ascii_case(&ours),
            _ => false,
        }
    }
}

/// The mouse pointer's position on screen, in physical pixels.
pub fn cursor_pos() -> (i32, i32) {
    imp::cursor_pos()
}

/// Whether the system is set to a dark theme.
pub fn system_prefers_dark() -> bool {
    imp::system_prefers_dark()
}

/// Opens a folder in the system file manager.
pub fn open_folder(path: &std::path::Path) {
    #[cfg(windows)]
    let program = "explorer";
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(all(not(windows), not(target_os = "macos")))]
    let program = "xdg-open";
    let _ = std::process::Command::new(program).arg(path).spawn();
}

/// Returns `false` when another copy of the application already holds `name`.
pub fn single_instance(name: &str) -> bool {
    imp::single_instance(name)
}

/// Helpers for the floating bar: a window that stays on top and never takes the keyboard focus.
/// `handle` is the native window handle (an `HWND` on Windows). Sizes are physical pixels.
pub mod overlay {
    use super::imp;

    /// Makes the window non-activating, always on top and hidden from the taskbar.
    pub fn make_overlay(handle: isize) {
        imp::make_overlay(handle)
    }

    /// Moves and resizes the window without activating it.
    pub fn place(handle: isize, x: i32, y: i32, width: i32, height: i32) {
        imp::place(handle, x, y, width, height)
    }

    /// Raises an ordinary window above the others and gives it the keyboard focus.
    pub fn bring_to_front(handle: isize) {
        imp::bring_to_front(handle)
    }

    pub fn set_visible(handle: isize, visible: bool) {
        imp::set_visible(handle, visible)
    }

    /// Usable area of the primary screen (without the taskbar): x, y, width, height.
    pub fn work_area() -> (i32, i32, i32, i32) {
        imp::work_area()
    }
}
