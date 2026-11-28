//! Where Dicte keeps its files.
//!
//! Dicte is portable: by default everything lives next to the executable, so the whole folder can
//! be copied to another machine or a USB stick. Two environment variables override this:
//! `DICTE_DATA_DIR` and `DICTE_MODELS_DIR`.

use std::path::PathBuf;

fn exe_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|p| p.to_path_buf()))
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Folder for settings and history.
pub fn data_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("DICTE_DATA_DIR") {
        return PathBuf::from(dir);
    }
    exe_dir().join("data")
}

pub fn config_file() -> PathBuf {
    data_dir().join("config.toml")
}

pub fn history_file() -> PathBuf {
    data_dir().join("history.sqlite")
}

/// Words learned from text files the user gave Dicte: one `word<TAB>count` per line.
pub fn vocabulary_file() -> PathBuf {
    data_dir().join("vocabulary.tsv")
}

/// Where downloaded models are saved: the first existing models folder, or a new `models`
/// folder next to the executable.
pub fn default_models_dir() -> PathBuf {
    model_dirs().into_iter().next().unwrap_or_else(|| exe_dir().join("models"))
}

/// Folders searched for model files, most specific first.
///
/// Besides the folder next to the executable, its parents are searched too, so a development
/// build in `target/debug` finds the `models` folder at the repository root.
pub fn model_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Some(dir) = std::env::var_os("DICTE_MODELS_DIR") {
        dirs.push(PathBuf::from(dir));
    }
    let exe = exe_dir();
    let mut cursor = Some(exe.as_path());
    for _ in 0..4 {
        let Some(dir) = cursor else { break };
        dirs.push(dir.join("models"));
        cursor = dir.parent();
    }
    dirs.push(data_dir().join("models"));
    if let Ok(cwd) = std::env::current_dir() {
        dirs.push(cwd.join("models"));
    }
    let mut unique: Vec<PathBuf> = Vec::new();
    for dir in dirs {
        if dir.is_dir() && !unique.contains(&dir) {
            unique.push(dir);
        }
    }
    unique
}
