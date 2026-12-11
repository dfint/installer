use anyhow::Result;
use std::path::{Path, PathBuf};

use crate::{constants::*, fetch};

#[derive(Debug, Serialize, Deserialize, Clone)]
pub struct Manifest {
  pub language: String,
  pub code: Option<String>,
  pub hardcoded_csv: Option<String>,
  pub objects_csv: Option<String>,
  pub lua_csv: Option<String>,
  pub text_set_csv: Option<String>,
  pub font: String,
  pub encoding: String,
  pub checksum: u32,
}

impl Default for Manifest {
  fn default() -> Self {
    Self {
      language: "-".to_string(),
      code: None,
      hardcoded_csv: None,
      objects_csv: None,
      lua_csv: None,
      text_set_csv: None,
      font: "".to_string(),
      encoding: "".to_string(),
      checksum: 0,
    }
  }
}

impl Manifest {
  /// Returns `(remote_url, local_path)` pairs in the order used by `dict_v4.json` checksum generation.
  pub fn resource_pairs(&self, game_dir: &Path) -> Vec<(&str, PathBuf)> {
    let mut pairs = Vec::with_capacity(6);
    if let Some(url) = &self.hardcoded_csv {
      pairs.push((url.as_str(), game_dir.join(PATH_HARDCODED_DICT)));
    }
    if let Some(url) = &self.objects_csv {
      pairs.push((url.as_str(), game_dir.join(PATH_OBJECTS_DICT)));
    }
    if let Some(url) = &self.lua_csv {
      pairs.push((url.as_str(), game_dir.join(PATH_LUA_DICT)));
    }
    if let Some(url) = &self.text_set_csv {
      pairs.push((url.as_str(), game_dir.join(PATH_TEXT_SET_DICT)));
    }
    if !self.font.is_empty() {
      pairs.push((self.font.as_str(), game_dir.join(PATH_FONT)));
    }
    if !self.encoding.is_empty() {
      pairs.push((self.encoding.as_str(), game_dir.join(PATH_ENCODING)));
    }
    pairs
  }

  /// Returns local paths of dictionaries that are `None` in this manifest.
  pub fn stale_optional_dict_paths(&self, game_dir: &Path) -> Vec<PathBuf> {
    let mut stale = Vec::new();
    if self.hardcoded_csv.is_none() {
      stale.push(game_dir.join(PATH_HARDCODED_DICT));
    }
    if self.objects_csv.is_none() {
      stale.push(game_dir.join(PATH_OBJECTS_DICT));
    }
    if self.lua_csv.is_none() {
      stale.push(game_dir.join(PATH_LUA_DICT));
    }
    if self.text_set_csv.is_none() {
      stale.push(game_dir.join(PATH_TEXT_SET_DICT));
    }
    stale
  }

  /// Computes the local CRC32 matching `dict_v4.json`, or `0` if any expected resource is missing.
  pub fn local_checksum(&self, game_dir: &Path) -> Result<u32> {
    if self.checksum == 0 {
      return Ok(0);
    }
    let mut data = Vec::new();
    for (_, path) in self.resource_pairs(game_dir) {
      let Ok(mut bytes) = std::fs::read(path) else {
        return Ok(0);
      };
      data.append(&mut bytes);
    }
    Ok(crc32fast::hash(&data))
  }

  /// Returns whether `LANGUAGE` file diacritics should be stripped for this manifest's encoding.
  ///
  /// Only non-CP437 encodings need CP437 diacritics stripped from vanilla `LANGUAGE` files.
  pub fn strip_language_diacritics(&self) -> bool {
    let trimmed = self.encoding.trim();
    if trimmed.is_empty() {
      return false;
    }
    let file_name = trimmed.rsplit(['/', '\\']).next().unwrap_or(trimmed);
    let file_name = file_name.split(['?', '#']).next().unwrap_or(file_name);
    !file_name.eq_ignore_ascii_case("cp437.toml")
  }
}

#[derive(Default)]
pub struct DictV4Metadata {
  pub manifest: Manifest,
  pub vec_manifests: Vec<Manifest>,
}

impl DictV4Metadata {
  pub fn from_url(url: &str, pick_language: Option<String>) -> Result<Self> {
    let manifests: Vec<Manifest> = fetch::fetch_json(url)?;
    let picked = pick_language
      .and_then(|language| {
        manifests
          .iter()
          .find(|item| item.language == language)
          .cloned()
      })
      .unwrap_or_default();

    Ok(Self {
      manifest: picked,
      vec_manifests: manifests,
    })
  }

  pub fn pick_language_by_name(&mut self, language: &str) {
    self.manifest = self
      .vec_manifests
      .iter()
      .find(|item| item.language == language)
      .cloned()
      .unwrap_or_default();
  }

  pub fn pick_language_by_code(&mut self, code: Option<&str>) -> Option<String> {
    if let Some(manifest) = self
      .vec_manifests
      .iter()
      .find(|item| item.code.as_deref() == code)
    {
      self.manifest = manifest.clone();
      return Some(manifest.language.clone());
    }
    None
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::time::{SystemTime, UNIX_EPOCH};

  fn temp_dir(name: &str) -> PathBuf {
    let nanos = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .unwrap()
      .as_nanos();
    let dir = std::env::temp_dir().join(format!("dfint-installer-{name}-{nanos}"));
    std::fs::create_dir_all(dir.join(PATH_DATA)).unwrap();
    std::fs::create_dir_all(dir.join("data/art")).unwrap();
    dir
  }

  #[test]
  fn local_checksum_skips_null_optional_csvs_and_requires_present_ones() {
    let dir = temp_dir("dict-v4");
    let hardcoded = b"hardcoded";
    let objects = b"objects";
    let font = b"font";
    let encoding = b"encoding";

    let mut combined = Vec::new();
    combined.extend_from_slice(hardcoded);
    combined.extend_from_slice(objects);
    combined.extend_from_slice(font);
    combined.extend_from_slice(encoding);
    let expected = crc32fast::hash(&combined);

    let manifest = Manifest {
      language: "Test".into(),
      code: Some("ts".into()),
      hardcoded_csv: Some("/h.csv".into()),
      objects_csv: Some("/o.csv".into()),
      lua_csv: None,
      text_set_csv: None,
      font: "/f.png".into(),
      encoding: "/e.toml".into(),
      checksum: expected,
    };

    std::fs::write(dir.join(PATH_HARDCODED_DICT), hardcoded).unwrap();
    std::fs::write(dir.join(PATH_OBJECTS_DICT), objects).unwrap();
    std::fs::write(dir.join(PATH_FONT), font).unwrap();
    // encoding is still missing -> checksum must report 0
    assert_eq!(manifest.local_checksum(&dir).unwrap(), 0);

    std::fs::write(dir.join(PATH_ENCODING), encoding).unwrap();
    assert_eq!(manifest.local_checksum(&dir).unwrap(), expected);

    let stale = manifest.stale_optional_dict_paths(&dir);
    assert_eq!(stale, vec![dir.join(PATH_LUA_DICT), dir.join(PATH_TEXT_SET_DICT)]);

    let _ = std::fs::remove_dir_all(&dir);
  }

  #[test]
  fn strip_language_diacritics_only_for_non_cp437_encodings() {
    let make = |encoding: &str| Manifest {
      encoding: encoding.into(),
      ..Default::default()
    };

    assert!(!make("").strip_language_diacritics());
    assert!(!make("   ").strip_language_diacritics());
    assert!(!make("/update-data/store/encodings/cp437.toml").strip_language_diacritics());
    assert!(!make("https://example.com/encodings/CP437.toml?v=1").strip_language_diacritics());

    assert!(make("/update-data/store/encodings/cp866.toml").strip_language_diacritics());
    assert!(make("/update-data/store/encodings/cp1251.toml").strip_language_diacritics());
    assert!(make("/update-data/store/encodings/cp852.toml").strip_language_diacritics());
    assert!(make("/update-data/store/encodings/viscii.toml").strip_language_diacritics());
  }
}
