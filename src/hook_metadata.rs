use anyhow::Result;

use crate::{df_binary::OS, fetch};

#[derive(Debug, Default, Serialize, Deserialize, Clone)]
pub struct Manifest {
  pub df: u32,
  pub checksum: u32,
  pub lib: String,
  pub offsets: String,
}

#[derive(Debug, Default, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct LatestManifestEntry {
  pub checksum: u32,
  pub lib: String,
}

#[derive(Debug, Default, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct LatestManifests {
  pub win64: LatestManifestEntry,
  pub linux64: LatestManifestEntry,
}

#[derive(Debug, Default, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct DfhooksLatestEntry {
  pub checksum: u32,
  pub dfhooks: String,
}

#[derive(Debug, Default, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct DfhooksLatestManifests {
  pub win64: DfhooksLatestEntry,
  pub linux64: DfhooksLatestEntry,
}

#[derive(Default)]
pub struct HookMetadata {
  pub manifest: Manifest,
  pub vec_manifests: Vec<Manifest>,
  pub latest_manifests: Option<LatestManifests>,
  pub dfhooks_latest_manifests: Option<DfhooksLatestManifests>,
}

impl HookMetadata {
  pub fn from_urls(
    url: &str,
    latest_url: &str,
    dfhooks_latest_url: &str,
    pick_df_checksum: Option<u32>,
    os: Option<OS>,
  ) -> Result<Self> {
    let manifests: Vec<Manifest> = fetch::fetch_json(url)?;
    let latest_manifests: Option<LatestManifests> = fetch::fetch_optional_json(latest_url).ok();
    let dfhooks_latest_manifests: Option<DfhooksLatestManifests> = fetch::fetch_optional_json(dfhooks_latest_url).ok();

    let mut metadata = Self {
      manifest: Manifest::default(),
      vec_manifests: manifests,
      latest_manifests,
      dfhooks_latest_manifests,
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
          offsets: String::new(),
        };
        return;
      }
    }

    self.manifest = Manifest::default();
  }

  pub fn is_fallback(&self) -> bool {
    self.manifest.checksum != 0 && self.manifest.offsets.is_empty()
  }

  pub fn dfhooks_url(&self, os: Option<OS>) -> Option<&str> {
    let (target_os, dfhooks) = (os?, self.dfhooks_latest_manifests.as_ref()?);
    let url = match target_os {
      OS::Windows => &dfhooks.win64.dfhooks,
      OS::Linux => &dfhooks.linux64.dfhooks,
    };
    (!url.is_empty()).then_some(url.as_str())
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
      },
      linux64: LatestManifestEntry {
        checksum: 222,
        lib: String::from("/update-data/store/libs/hook/0.4.1/hook_0.4.1.so"),
      },
    }
  }

  fn sample_dfhooks_latest() -> DfhooksLatestManifests {
    DfhooksLatestManifests {
      win64: DfhooksLatestEntry {
        checksum: 333,
        dfhooks: String::from("/update-data/store/libs/dfhooks/2026-11-10/dfhooks.dll"),
      },
      linux64: DfhooksLatestEntry {
        checksum: 444,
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
      offsets: String::from("/update-data/store/offsets/53.18_steam_linux64.toml"),
    };
    let mut meta = HookMetadata {
      manifest: Manifest::default(),
      vec_manifests: vec![exact],
      latest_manifests: Some(sample_latest()),
      dfhooks_latest_manifests: Some(sample_dfhooks_latest()),
    };

    meta.pick(Some(42), Some(OS::Linux));
    assert_eq!(meta.manifest.checksum, 999);
    assert!(!meta.is_fallback());
    assert_eq!(
      meta.dfhooks_url(Some(OS::Linux)),
      Some("/update-data/store/libs/dfhooks/2026-05-22/libdfhooks.so")
    );
  }

  #[test]
  fn pick_falls_back_to_latest_manifest_for_target_os() {
    let mut meta = HookMetadata {
      manifest: Manifest::default(),
      vec_manifests: Vec::new(),
      latest_manifests: Some(sample_latest()),
      dfhooks_latest_manifests: Some(sample_dfhooks_latest()),
    };

    meta.pick(Some(12345), Some(OS::Windows));
    assert_eq!(meta.manifest.checksum, 111);
    assert!(meta.manifest.offsets.is_empty());
    assert!(meta.is_fallback());
    assert_eq!(
      meta.dfhooks_url(Some(OS::Windows)),
      Some("/update-data/store/libs/dfhooks/2026-11-10/dfhooks.dll")
    );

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
      dfhooks_latest_manifests: None,
    };

    meta.pick(Some(12345), Some(OS::Linux));
    assert_eq!(meta.manifest.checksum, 0);
    assert!(!meta.is_fallback());
    assert_eq!(meta.dfhooks_url(Some(OS::Linux)), None);
  }
}
