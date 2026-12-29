use anyhow::Result;

use crate::{df_binary::OS, fetch};

#[derive(Debug, Default, Serialize, Deserialize, Clone)]
pub struct Manifest {
  pub df: u32,
  pub checksum: u32,
  pub lib: String,
  pub config: String,
  pub offsets: String,
  pub dfhooks: String,
}

#[derive(Debug, Default, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct LatestManifestEntry {
  pub checksum: u32,
  pub lib: String,
  pub config: String,
  pub dfhooks: String,
}

#[derive(Debug, Default, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct LatestManifests {
  pub win64: LatestManifestEntry,
  pub linux64: LatestManifestEntry,
}

#[derive(Default)]
pub struct HookMetadata {
  pub manifest: Manifest,
  pub vec_manifests: Vec<Manifest>,
  pub latest_manifests: Option<LatestManifests>,
}

impl HookMetadata {
  pub fn from_urls(url: &str, latest_url: &str, pick_df_checksum: Option<u32>, os: Option<OS>) -> Result<Self> {
    let manifests: Vec<Manifest> = fetch::fetch_json(url)?;
    let latest_manifests: Option<LatestManifests> = fetch::fetch_optional_json(latest_url).ok();

    let mut metadata = Self {
      manifest: Manifest::default(),
      vec_manifests: manifests,
      latest_manifests,
    };
    metadata.pick(pick_df_checksum, os);

    Ok(metadata)
  }

  pub fn pick(&mut self, checksum: Option<u32>, os: Option<OS>) {
    if let Some(cs) = checksum.filter(|&cs| cs != 0) {
      if let Some(manifest) = self.vec_manifests.iter().find(|item| item.df == cs) {
        self.manifest = manifest.clone();
        return;
      }
    }

    if let (Some(target_os), Some(latest)) = (os, &self.latest_manifests) {
      let entry = match target_os {
        OS::Windows => &latest.win64,
        OS::Linux => &latest.linux64,
      };
      if entry.checksum != 0 {
        self.manifest = Manifest {
          df: 0,
          checksum: entry.checksum,
          lib: entry.lib.clone(),
          config: entry.config.clone(),
          offsets: String::new(),
          dfhooks: entry.dfhooks.clone(),
        };
        return;
      }
    }

    self.manifest = Manifest::default();
  }

  pub fn is_fallback(&self) -> bool {
    self.manifest.checksum != 0 && self.manifest.offsets.is_empty()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn sample_latest() -> LatestManifests {
    LatestManifests {
      win64: LatestManifestEntry {
        checksum: 111,
        lib: String::from("/update-data/store/libs/hook/0.4.1/hook_0.4.1.dll"),
        config: String::from("/update-data/store/config.toml"),
        dfhooks: String::from("/update-data/store/libs/dfhooks/2026-11-10/dfhooks.dll"),
      },
      linux64: LatestManifestEntry {
        checksum: 222,
        lib: String::from("/update-data/store/libs/hook/0.4.1/hook_0.4.1.so"),
        config: String::from("/update-data/store/config.toml"),
        dfhooks: String::from("/update-data/store/libs/dfhooks/2026-05-22/libdfhooks.so"),
      },
    }
  }

  #[test]
  fn pick_prefers_exact_df_checksum_over_fallback() {
    let exact = Manifest {
      df: 42,
      checksum: 999,
      lib: String::from("/update-data/store/libs/hook/0.4.1/hook_0.4.1.so"),
      config: String::from("/update-data/store/config.toml"),
      offsets: String::from("/update-data/store/offsets/53.18_steam_linux64.toml"),
      dfhooks: String::from("/update-data/store/libs/dfhooks/2026-05-22/libdfhooks.so"),
    };
    let mut meta = HookMetadata {
      manifest: Manifest::default(),
      vec_manifests: vec![exact],
      latest_manifests: Some(sample_latest()),
    };

    meta.pick(Some(42), Some(OS::Linux));
    assert_eq!(meta.manifest.checksum, 999);
    assert!(!meta.is_fallback());
  }

  #[test]
  fn pick_falls_back_to_latest_manifest_for_target_os() {
    let mut meta = HookMetadata {
      manifest: Manifest::default(),
      vec_manifests: Vec::new(),
      latest_manifests: Some(sample_latest()),
    };

    meta.pick(Some(12345), Some(OS::Windows));
    assert_eq!(meta.manifest.checksum, 111);
    assert!(meta.manifest.offsets.is_empty());
    assert!(meta.is_fallback());

    meta.pick(Some(12345), Some(OS::Linux));
    assert_eq!(meta.manifest.checksum, 222);
    assert!(meta.manifest.offsets.is_empty());
    assert!(meta.is_fallback());
  }

  #[test]
  fn pick_clears_manifest_when_no_exact_or_fallback_exists() {
    let mut meta = HookMetadata {
      manifest: Manifest::default(),
      vec_manifests: Vec::new(),
      latest_manifests: None,
    };

    meta.pick(Some(12345), Some(OS::Linux));
    assert_eq!(meta.manifest.checksum, 0);
    assert!(!meta.is_fallback());
  }
}
