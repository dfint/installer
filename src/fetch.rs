use anyhow::{Context, Result};
use std::{
  io::Read,
  path::PathBuf,
  sync::atomic::{AtomicUsize, Ordering},
};

use crate::{constants::BASE_URL, fetch};

static BASE_URL_INDEX: AtomicUsize = AtomicUsize::new(0);

pub fn get_base_url() -> &'static str {
  let index = BASE_URL_INDEX.load(Ordering::Relaxed);
  BASE_URL[index.min(BASE_URL.len() - 1)]
}

/// Advances to the next fallback base URL, leaving the index unchanged at the last URL.
pub fn switch_to_next_base_url() {
  BASE_URL_INDEX
    .try_update(Ordering::Relaxed, Ordering::Relaxed, |index| {
      let max_index = BASE_URL.len() - 1;
      if index < max_index { Some(index + 1) } else { None }
    })
    .ok();
}

pub fn fetch_json<T: for<'de> serde::Deserialize<'de>>(path: &str) -> Result<T> {
  let base_url = get_base_url();
  let url = format!("{}{}", base_url, path);

  match ureq::get(&url).call() {
    Ok(res) => {
      serde_json::from_reader(res.into_body().into_reader()).with_context(|| format!("Invalid metadata from {url}"))
    }
    Err(e) => {
      if get_base_url() == base_url {
        switch_to_next_base_url();
        if get_base_url() != base_url {
          return fetch_json(path);
        }
      } else {
        return fetch_json(path);
      }

      Err(anyhow::Error::from(e).context(url))
    }
  }
}

pub fn fetch_bytes(path: &str) -> Result<Vec<u8>> {
  let base_url = get_base_url();
  let url = format!("{}{}", base_url, path);

  match ureq::get(&url).call() {
    Ok(res) => {
      let mut bytes = Vec::new();
      res
        .into_body()
        .into_reader()
        .read_to_end(&mut bytes)
        .with_context(|| format!("Read response from {url}"))?;
      Ok(bytes)
    }
    Err(e) => {
      if get_base_url() == base_url {
        switch_to_next_base_url();
        if get_base_url() != base_url {
          return fetch_bytes(path);
        }
      } else {
        return fetch_bytes(path);
      }

      Err(anyhow::Error::from(e).context(url))
    }
  }
}

pub fn download_bytes(url: &str) -> Result<Vec<u8>> {
  fetch::fetch_bytes(url).with_context(|| format!("Download {url}"))
}

pub fn verify_checksum(expected: u32, actual: u32) -> Result<()> {
  anyhow::ensure!(
    actual == expected,
    "CRC32 mismatch (expected {expected:08x}, got {actual:08x})"
  );
  Ok(())
}

pub fn write_atomic(path: &std::path::Path, data: &[u8]) -> Result<()> {
  use std::io::Write;

  let write = || -> Result<()> {
    let parent = path
      .parent()
      .context("Destination has no parent directory")?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(data)?;
    match std::fs::metadata(path) {
      Ok(metadata) => file.as_file().set_permissions(metadata.permissions())?,
      Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
      Err(err) => return Err(err.into()),
    }
    file.persist(path)?;
    Ok(())
  };
  write().with_context(|| format!("Write {}", path.display()))
}

pub fn batch_download_to_file(items: Vec<(String, PathBuf)>) -> Result<()> {
  for (url, file) in items {
    write_atomic(&file, &download_bytes(&url)?)?;
  }
  Ok(())
}
