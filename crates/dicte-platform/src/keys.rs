//! Platform-neutral key names used in the settings file.

/// Names accepted in a hotkey, besides single letters, digits and `F1`..`F24`.
pub const KEY_NAMES: &[&str] = &[
    "Ctrl", "Shift", "Alt", "Win", "LeftCtrl", "RightCtrl", "LeftShift", "RightShift", "LeftAlt", "RightAlt",
    "LeftWin", "RightWin", "Space", "CapsLock", "Tab", "Escape", "Insert", "Pause", "ScrollLock", "Menu",
];

/// Human-readable form of a shortcut, e.g. `Ctrl + Win`.
pub fn describe(keys: &[String]) -> String {
    keys.join(" + ")
}

/// Shortcuts offered in the settings window.
pub fn presets() -> Vec<Vec<String>> {
    [
        &["Ctrl", "Win"][..],
        &["Ctrl", "Alt"],
        &["Ctrl", "Shift", "Space"],
        &["Alt", "Space"],
        &["RightAlt"],
        &["RightCtrl"],
        &["CapsLock"],
        &["F8"],
        &["F9"],
    ]
    .iter()
    .map(|keys| keys.iter().map(|k| k.to_string()).collect())
    .collect()
}
