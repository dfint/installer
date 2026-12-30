use anyhow::Result;

use crate::{
  constants::PATH_CACHE_FILE,
  dict_metadata::{DictMetadata, Manifest as DictManifest},
  dict_v4_metadata::{DictV4Metadata, Manifest as DictV4Manifest},
  hook_metadata::{DfhooksLatestManifests, HookMetadata, LatestManifests, Manifest as HookManifest},
  patcher_metadata::{Manifest as PatcherManifest, PatcherMetadata},
};

pub struct CachedMetadata {
  pub hook: HookMetadata,
  pub dict: DictMetadata,
  pub patcher: PatcherMetadata,
  pub dict_v4: DictV4Metadata,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Cache {
  pub hook_manifest: HookManifest,
  pub vec_hook_manifests: Vec<HookManifest>,
  pub latest_hook_manifests: Option<LatestManifests>,
  pub dfhooks_latest_manifests: Option<DfhooksLatestManifests>,
  pub dict_manifest: DictManifest,
  pub vec_dict_manifests: Vec<DictManifest>,
  pub patcher_manifest: PatcherManifest,
  pub vec_patcher_manifests: Vec<PatcherManifest>,
  pub dict_v4_manifest: DictV4Manifest,
  pub vec_dict_v4_manifests: Vec<DictV4Manifest>,
  pub hook_cache_version: u32,
}

impl Cache {
  fn load() -> Result<Self> {
    let content = std::fs::read_to_string(PATH_CACHE_FILE)?;
    Ok(serde_json::from_str(&content)?)
  }

  pub fn save(&self) -> Result<()> {
    std::fs::write(PATH_CACHE_FILE, serde_json::to_string_pretty(self)?)?;
    Ok(())
  }

  pub fn load_metadata() -> CachedMetadata {
    let cache = Self::load().unwrap_or_default();
    let hook = if cache.hook_cache_version >= 4 {
      HookMetadata {
        manifest: cache.hook_manifest,
        vec_manifests: cache.vec_hook_manifests,
        latest_manifests: cache.latest_hook_manifests,
        dfhooks_latest_manifests: cache.dfhooks_latest_manifests,
      }
    } else {
      HookMetadata::default()
    };
    CachedMetadata {
      hook,
      dict: DictMetadata {
        manifest: cache.dict_manifest,
        vec_manifests: cache.vec_dict_manifests,
      },
      patcher: PatcherMetadata {
        manifest: cache.patcher_manifest,
        vec_manifests: cache.vec_patcher_manifests,
      },
      dict_v4: DictV4Metadata {
        manifest: cache.dict_v4_manifest,
        vec_manifests: cache.vec_dict_v4_manifests,
      },
    }
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::settings::Settings;
  use egui::ThemePreference;
  use std::path::PathBuf;

  #[test]
  fn legacy_cache_supplies_settings_and_manifests() {
    let mut legacy = serde_json::to_value(Cache::default()).unwrap();
    legacy["bin"] = serde_json::json!("dwarfort");
    legacy["selected_language"] = serde_json::json!("English");
    legacy["hook_manifest"]["checksum"] = serde_json::json!(42);

    let settings: Settings = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(settings.bin, PathBuf::from("dwarfort"));
    assert_eq!(settings.selected_language, "English");
    assert_eq!(settings.theme_preference(), ThemePreference::System);

    legacy["theme"] = serde_json::json!("dark");
    let settings: Settings = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(settings.theme_preference(), ThemePreference::Dark);

    let cache: Cache = serde_json::from_value(legacy).unwrap();
    assert_eq!(cache.hook_manifest.checksum, 42);
    let cache = serde_json::to_value(cache).unwrap();
    for key in ["bin", "selected_language", "theme"] {
      assert!(cache.get(key).is_none());
    }
  }
}
