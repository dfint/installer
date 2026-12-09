use anyhow::Result;

use crate::{fetch, settings::PatcherBackend};

#[derive(Debug, Default, Serialize, Deserialize, Clone, PartialEq, Eq)]
pub struct Manifest {
  pub platform: String,
  #[serde(rename = "type")]
  pub asset_type: String,
  pub df_checksum: Option<u32>,
  pub file_checksum: u32,
  pub url: String,
}

#[derive(Default)]
pub struct PatcherMetadata {
  pub manifest: Manifest,
  pub vec_manifests: Vec<Manifest>,
}

pub fn host_platform() -> &'static str {
  if cfg!(windows) { "windows" } else { "linux" }
}

pub fn asset_type(backend: PatcherBackend) -> &'static str {
  match backend {
    PatcherBackend::Cli => "cli",
    PatcherBackend::Library => "library",
  }
}

impl PatcherMetadata {
  pub fn from_url(url: &str, backend: PatcherBackend, df_checksum: Option<u32>) -> Result<Self> {
    let manifests: Vec<Manifest> = fetch::fetch_json(url)?;
    let mut metadata = Self {
      manifest: Manifest::default(),
      vec_manifests: manifests,
    };
    if let Some(checksum) = df_checksum {
      metadata.pick(backend, checksum);
    }
    Ok(metadata)
  }

  pub fn pick(&mut self, backend: PatcherBackend, df_checksum: u32) {
    self.manifest = Self::pick_for_platform(&self.vec_manifests, host_platform(), asset_type(backend), df_checksum);
  }

  fn pick_for_platform(manifests: &[Manifest], platform: &str, asset_type: &str, df_checksum: u32) -> Manifest {
    manifests
      .iter()
      .find(|item| item.platform == platform && item.asset_type == asset_type && item.df_checksum == Some(df_checksum))
      .or_else(|| {
        manifests
          .iter()
          .find(|item| item.platform == platform && item.asset_type == asset_type && item.df_checksum.is_none())
      })
      .cloned()
      .unwrap_or_default()
  }
}

#[cfg(test)]
mod tests {
  use super::*;

  fn sample_manifests() -> Vec<Manifest> {
    vec![
      Manifest {
        platform: "linux".into(),
        asset_type: "cli".into(),
        df_checksum: None,
        file_checksum: 100,
        url: "/linux/cli".into(),
      },
      Manifest {
        platform: "linux".into(),
        asset_type: "library".into(),
        df_checksum: None,
        file_checksum: 200,
        url: "/linux/lib".into(),
      },
      Manifest {
        platform: "linux".into(),
        asset_type: "cli".into(),
        df_checksum: Some(42),
        file_checksum: 300,
        url: "/linux/cli-42".into(),
      },
      Manifest {
        platform: "windows".into(),
        asset_type: "library".into(),
        df_checksum: None,
        file_checksum: 400,
        url: "/win/lib".into(),
      },
    ]
  }

  #[test]
  fn picks_specific_df_checksum_before_default() {
    let manifests = sample_manifests();
    let specific = PatcherMetadata::pick_for_platform(&manifests, "linux", "cli", 42);
    assert_eq!(specific.file_checksum, 300);

    let fallback = PatcherMetadata::pick_for_platform(&manifests, "linux", "cli", 99);
    assert_eq!(fallback.file_checksum, 100);
  }

  #[test]
  fn picks_requested_backend_and_platform() {
    let manifests = sample_manifests();
    let lib = PatcherMetadata::pick_for_platform(&manifests, "linux", "library", 42);
    assert_eq!(lib.file_checksum, 200);

    let win = PatcherMetadata::pick_for_platform(&manifests, "windows", "library", 42);
    assert_eq!(win.file_checksum, 400);

    let missing = PatcherMetadata::pick_for_platform(&manifests, "windows", "cli", 42);
    assert_eq!(missing.file_checksum, 0);
  }
}
