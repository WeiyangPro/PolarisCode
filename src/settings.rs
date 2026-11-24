//! What ElyCode keeps between runs: its theme, its glass, its last folder and
//! the files it opened most recently.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// The theme the owner chose. `System` follows the window's appearance.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeChoice {
    /// Dark text on light grounds.
    Light,
    /// Light text on dark grounds.
    Dark,
    /// Whatever the window's system appearance says.
    #[default]
    System,
}

/// Everything kept between runs.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The theme chosen in Settings.
    pub theme: ThemeChoice,
    /// Whether the window and its furniture show the desktop through them.
    pub glass: bool,
    /// Whether the explorer column is open.
    pub sidebar: bool,
    /// The editor text size against Ely's base, between 0.8 and 1.6.
    pub editor_scale: f32,
    /// The last folder opened, as a path.
    pub last_folder: Option<String>,
    /// Recently opened files, newest first, as absolute paths.
    pub recent_files: Vec<String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeChoice::System,
            glass: true,
            sidebar: true,
            editor_scale: 1.0,
            last_folder: None,
            recent_files: Vec::new(),
        }
    }
}

/// Where the settings file lives, if the platform names a config folder.
///
/// Windows keeps it under `%APPDATA%`, macOS under
/// `~/Library/Application Support`, and other systems under
/// `$XDG_CONFIG_HOME` or `~/.config`.
pub fn config_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    let base = if cfg!(target_os = "windows") {
        std::env::var_os("APPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        home.map(|home| home.join("Library").join("Application Support"))
    } else {
        std::env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| home.map(|home| home.join(".config")))
    }?;
    Some(base.join("ElyCode").join("settings.json"))
}

/// Reads the settings, or Ely's defaults when the file is missing or does not
/// read. A settings file that does not parse is left on disk untouched.
pub fn load() -> Settings {
    let Some(path) = config_path() else {
        return Settings::default();
    };
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Settings::default();
        }
        Err(error) => {
            log::error!("settings: {} does not read: {error}", path.display());
            return Settings::default();
        }
    };
    match serde_json::from_str(&text) {
        Ok(settings) => settings,
        Err(error) => {
            log::error!(
                "settings: {} is not the JSON this editor writes: {error}",
                path.display()
            );
            Settings::default()
        }
    }
}

/// Writes the settings, creating their folder when it is missing.
pub fn save(settings: &Settings) {
    let Some(path) = config_path() else {
        log::warn!("settings: this platform names no config folder");
        return;
    };
    if let Some(dir) = path.parent() {
        if let Err(error) = std::fs::create_dir_all(dir) {
            log::error!("settings: {} does not make: {error}", dir.display());
            return;
        }
    }
    let text = match serde_json::to_string_pretty(settings) {
        Ok(text) => text,
        Err(error) => {
            log::error!("settings: the settings do not write: {error}");
            return;
        }
    };
    if let Err(error) = std::fs::write(&path, text) {
        log::error!("settings: {} does not write: {error}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::{Settings, ThemeChoice};

    #[test]
    fn defaults_are_a_system_theme_with_glass_and_no_folder() {
        let settings = Settings::default();
        assert_eq!(settings.theme, ThemeChoice::System);
        assert!(settings.glass);
        assert!(settings.sidebar);
        assert!((settings.editor_scale - 1.0).abs() < f32::EPSILON);
        assert!(settings.last_folder.is_none());
        assert!(settings.recent_files.is_empty());
    }

    #[test]
    fn a_missing_theme_field_reads_the_default() {
        let settings: Settings = serde_json::from_str(r#"{"glass": false}"#).expect("JSON reads");
        assert_eq!(settings.theme, ThemeChoice::System);
        assert!(!settings.glass);
        assert!(settings.sidebar);
    }

    #[test]
    fn every_choice_round_trips_through_json() {
        for choice in [ThemeChoice::Light, ThemeChoice::Dark, ThemeChoice::System] {
            let settings = Settings {
                theme: choice,
                ..Settings::default()
            };
            let text = serde_json::to_string(&settings).expect("JSON writes");
            let back: Settings = serde_json::from_str(&text).expect("JSON reads");
            assert_eq!(back.theme, choice);
        }
    }
}
