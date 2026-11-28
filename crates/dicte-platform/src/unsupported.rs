//! Placeholder for systems that have no backend yet (Linux, macOS): everything compiles, the
//! hotkey and text insertion report that they are not available.

use std::time::Duration;

use anyhow::{bail, Result};

use crate::{AppInfo, HotkeyEvent};

pub struct Hotkey;

impl Hotkey {
    pub fn install(_keys: &[String], _on_event: Box<dyn Fn(HotkeyEvent) + Send + Sync>) -> Result<Hotkey> {
        bail!("global hotkeys are not implemented on this system yet")
    }

    pub fn set_keys(_keys: &[String]) {}
}

pub fn type_text(_text: &str) -> Result<()> {
    bail!("typing into other applications is not implemented on this system yet")
}

pub fn press_paste() -> Result<()> {
    bail!("pasting into other applications is not implemented on this system yet")
}

pub fn wait_modifiers_released(_timeout: Duration) {}

pub fn foreground_app() -> AppInfo {
    AppInfo::default()
}

pub fn single_instance(_name: &str) -> bool {
    true
}

pub fn set_autostart(_name: &str, _command: Option<&str>) -> Result<()> {
    bail!("starting at sign-in is not implemented on this system yet")
}

pub fn autostart_command(_name: &str) -> Option<String> {
    None
}

pub fn cursor_pos() -> (i32, i32) {
    (-1, -1)
}

pub fn system_prefers_dark() -> bool {
    true
}

pub fn make_overlay(_handle: isize) {}

pub fn place(_handle: isize, _x: i32, _y: i32, _width: i32, _height: i32) {}

pub fn set_visible(_handle: isize, _visible: bool) {}

pub fn bring_to_front(_handle: isize) {}

pub fn work_area() -> (i32, i32, i32, i32) {
    (0, 0, 1920, 1080)
}
