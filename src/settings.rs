use anyhow::Result;
use egui::ThemePreference;
use std::path::PathBuf;

use crate::constants::{PATH_CACHE_FILE, PATH_SETTINGS_FILE};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranslationMode {
  #[default]
  Hook,
  Patch,
  Hybrid,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PatcherBackend {
  #[default]
  Cli,
  Library,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
  pub bin: PathBuf,
  pub selected_language: String,
  pub theme: String,
  // Settings from before mode selection used Hook.
  #[serde(default)]
  pub mode: TranslationMode,
  pub patcher_backend: PatcherBackend,
}

impl Default for Settings {
  fn default() -> Self {
    Self {
      bin: PathBuf::new(),
      selected_language: "None".into(),
      theme: "system".into(),
      mode: TranslationMode::Hybrid,
      patcher_backend: PatcherBackend::default(),
    }
  }
}

impl Settings {
  pub fn load() -> Self {
    let content = match std::fs::read_to_string(PATH_SETTINGS_FILE) {
      Err(err) if err.kind() == std::io::ErrorKind::NotFound => std::fs::read_to_string(PATH_CACHE_FILE),
      result => result,
    };
    content
      .ok()
      .and_then(|content| serde_json::from_str(&content).ok())
      .unwrap_or_default()
  }

  pub fn save(&self) -> Result<()> {
    std::fs::write(PATH_SETTINGS_FILE, serde_json::to_string_pretty(self)?)?;
    Ok(())
  }

  pub fn theme_preference(&self) -> ThemePreference {
    match self.theme.as_str() {
      "light" => ThemePreference::Light,
      "dark" => ThemePreference::Dark,
      _ => ThemePreference::System,
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn first_launch_defaults_to_hybrid() {
    assert_eq!(Settings::default().mode, TranslationMode::Hybrid);
  }

  #[test]
  fn settings_defaults_new_fields_for_legacy_json() {
    let legacy = r#"{"bin":"dwarfort","selected_language":"Russian","theme":"dark"}"#;
    let settings: Settings = serde_json::from_str(legacy).unwrap();
    assert_eq!(settings.mode, TranslationMode::Hook);
    assert_eq!(settings.patcher_backend, PatcherBackend::Cli);
  }

  #[test]
  fn settings_round_trips_mode_and_patcher_backend() {
    let settings = Settings {
      mode: TranslationMode::Patch,
      patcher_backend: PatcherBackend::Library,
      ..Default::default()
    };
    let json = serde_json::to_string(&settings).unwrap();
    let parsed: Settings = serde_json::from_str(&json).unwrap();
    assert_eq!(parsed.mode, TranslationMode::Patch);
    assert_eq!(parsed.patcher_backend, PatcherBackend::Library);

    let hybrid = Settings {
      mode: TranslationMode::Hybrid,
      ..Default::default()
    };
    let parsed_hybrid: Settings = serde_json::from_str(&serde_json::to_string(&hybrid).unwrap()).unwrap();
    assert_eq!(parsed_hybrid.mode, TranslationMode::Hybrid);

    let hook = Settings {
      mode: TranslationMode::Hook,
      ..Default::default()
    };
    let parsed_hook: Settings = serde_json::from_str(&serde_json::to_string(&hook).unwrap()).unwrap();
    assert_eq!(parsed_hook.mode, TranslationMode::Hook);
  }
}
