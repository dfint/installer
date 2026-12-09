use anyhow::{Context, Result, ensure};
use exe::{PE, VecPE};
use sha2::{Digest, Sha256};

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

const MAX_BETA: u32 = 10_000;

enum PatchIdentityMatch {
  None,
  Original,
  Patched { original: [u8; 32] },
  Stale(String),
  Invalid(String),
}

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum OS {
  Linux = 0,
  Windows = 1,
}

impl std::fmt::Display for OS {
  fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
    match self {
      OS::Linux => std::write!(f, "🐧 Linux"),
      OS::Windows => std::write!(f, " Windows"),
    }
  }
}

pub struct DfBinary {
  pub path: PathBuf,
  pub dir: PathBuf,
  pub checksum: u32,
  pub backup_diagnostic: Option<String>,
  pub stale_executable_backup: bool,
  pub os: OS,
  pub version: String,
  pub steam: bool,
  pub valid: bool,
  pub lib_path: PathBuf,
  pub dfhooks_path: PathBuf,
}

impl Default for DfBinary {
  fn default() -> Self {
    Self {
      path: std::env::current_dir().expect("Unable to locate current dir"),
      dir: std::env::current_dir().expect("Unable to locate current dir"),
      checksum: 0,
      backup_diagnostic: None,
      stale_executable_backup: false,
      os: OS::Windows,
      version: String::from("Unknown"),
      steam: false,
      valid: false,
      lib_path: std::env::current_dir().expect("Unable to locate current dir"),
      dfhooks_path: std::env::current_dir().expect("Unable to locate current dir"),
    }
  }
}

impl std::fmt::Display for DfBinary {
  fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
    std::write!(f, "{}", self.path.as_path().display())
  }
}

impl DfBinary {
  pub fn new(path: PathBuf) -> Self {
    if !path.exists()
      || !(path.file_name() == Some(OsStr::new("Dwarf Fortress.exe"))
        || path.file_name() == Some(OsStr::new("dwarfort")))
    {
      return Self::default();
    }

    let os = Self::os(&path);
    let Ok(data) = std::fs::read(&path) else {
      return Self::default();
    };
    let (checksum, backup_diagnostic, stale_executable_backup) = match os {
      OS::Windows => {
        let Ok(pefile) = VecPE::from_disk_file(&path) else {
          return Self::default();
        };
        let Ok(headers) = pefile.get_nt_headers_64() else {
          return Self::default();
        };
        let (diagnostic, stale) = match Self::inspect_patch_identity(&path, &data) {
          PatchIdentityMatch::Stale(msg) => (Some(msg), true),
          PatchIdentityMatch::Invalid(msg) => (Some(msg), false),
          PatchIdentityMatch::None | PatchIdentityMatch::Original | PatchIdentityMatch::Patched { .. } => (None, false),
        };
        (headers.file_header.time_date_stamp, diagnostic, stale)
      }
      OS::Linux => Self::linux_checksum_with_status(&path, &data),
    };
    let parent = path.parent().expect("Unable to get parent dir");
    let version = Self::detect_df_version(&data);
    let steam_api = Self::detect_steam_api(&data);

    Self {
      path: path.clone(),
      dir: parent.to_path_buf(),
      checksum,
      backup_diagnostic,
      stale_executable_backup,
      os,
      version: version.unwrap_or_default(),
      steam: steam_api,
      valid: true,
      lib_path: Self::get_lib_path(parent, os, "dfhooks_dfint"),
      dfhooks_path: Self::get_lib_path(parent, os, "dfhooks"),
    }
  }

  fn os(path: &Path) -> OS {
    if path.file_name() == Some(OsStr::new("Dwarf Fortress.exe")) {
      OS::Windows
    } else {
      OS::Linux
    }
  }

  // BackupManager writes SHA-256 digests for the original, previous and next images.
  fn read_patch_identity(path: &Path) -> Result<Option<[[u8; 32]; 3]>> {
    let identity_path = Self::patch_id_path_for(path);
    let identity = match std::fs::read(&identity_path) {
      Ok(identity) => identity,
      Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
      Err(err) => return Err(err).with_context(|| format!("Read {}", identity_path.display())),
    };
    ensure!(
      identity.len() == 96,
      "Invalid patch identity {}",
      identity_path.display()
    );
    let mut digests = [[0; 32]; 3];
    for (digest, bytes) in digests.iter_mut().zip(identity.chunks_exact(32)) {
      digest.copy_from_slice(bytes);
    }
    Ok(Some(digests))
  }

  fn inspect_patch_identity(path: &Path, live: &[u8]) -> PatchIdentityMatch {
    let [original, previous, next] = match Self::read_patch_identity(path) {
      Ok(Some(identity)) => identity,
      Ok(None) => return PatchIdentityMatch::None,
      Err(err) => return PatchIdentityMatch::Invalid(format!("{err:#}")),
    };
    let digest = Sha256::digest(live);
    if digest.as_slice() == original {
      return PatchIdentityMatch::Original;
    }
    if digest.as_slice() != previous && digest.as_slice() != next {
      return PatchIdentityMatch::Stale(format!(
        "Patch identity {} belongs to a different game build",
        Self::patch_id_path_for(path).display()
      ));
    }
    PatchIdentityMatch::Patched { original }
  }

  fn linux_checksum_with_status(path: &Path, live: &[u8]) -> (u32, Option<String>, bool) {
    match Self::inspect_patch_identity(path, live) {
      PatchIdentityMatch::None | PatchIdentityMatch::Original => (crc32fast::hash(live), None, false),
      PatchIdentityMatch::Stale(msg) => (crc32fast::hash(live), Some(msg), true),
      PatchIdentityMatch::Invalid(msg) => (0, Some(msg), false),
      PatchIdentityMatch::Patched { original } => {
        let backup = Self::backup_path_for(path);
        match std::fs::read(&backup) {
          Ok(data) if Sha256::digest(&data).as_slice() == original => (crc32fast::hash(&data), None, false),
          Ok(_) => (
            0,
            Some(format!("Backup {} does not match the patch identity", backup.display())),
            false,
          ),
          Err(err) => (0, Some(format!("Read {}: {err}", backup.display())), false),
        }
      }
    }
  }

  #[cfg(test)]
  fn linux_checksum(path: &Path, live: &[u8]) -> (u32, Option<String>) {
    let (checksum, diagnostic, _) = Self::linux_checksum_with_status(path, live);
    (checksum, diagnostic)
  }

  /// Moves confirmed stale executable backup artifacts out of the game root without modifying `path`.
  pub fn quarantine_stale_executable_backup(path: &Path) -> Result<bool> {
    if Self::read_patch_identity(path)?.is_none() {
      return Ok(false);
    }
    let live = std::fs::read(path).with_context(|| format!("Read {}", path.display()))?;
    match Self::inspect_patch_identity(path, &live) {
      PatchIdentityMatch::Stale(_) => {}
      PatchIdentityMatch::Invalid(msg) => anyhow::bail!("{msg}"),
      PatchIdentityMatch::None | PatchIdentityMatch::Original | PatchIdentityMatch::Patched { .. } => {
        return Ok(false);
      }
    }

    let game_dir = path
      .parent()
      .context("Executable has no parent directory")?;
    let quarantine_root = game_dir.join("dfint-stale-backups");
    let base_stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let quarantine_dir = unique_quarantine_dir(&quarantine_root, &base_stamp)?;

    let backup = Self::backup_path_for(path);
    if let Some(backup_name) = backup.file_name() {
      match std::fs::rename(&backup, quarantine_dir.join(backup_name)) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        result => result.with_context(|| format!("Quarantine {}", backup.display()))?,
      }
    }

    let patch_id = Self::patch_id_path_for(path);
    let patch_id_name = patch_id
      .file_name()
      .context("Patch identity path has no filename")?;
    std::fs::rename(&patch_id, quarantine_dir.join(patch_id_name))
      .with_context(|| format!("Quarantine {}", patch_id.display()))?;
    Ok(true)
  }

  /// Returns whether a managed patch must be restored and validates the backup before it can be used.
  pub fn needs_executable_restore(path: &Path) -> Result<bool> {
    let Some([original, previous, next]) = Self::read_patch_identity(path)? else {
      return Ok(false);
    };
    let live = std::fs::read(path).with_context(|| format!("Read {}", path.display()))?;
    let digest = Sha256::digest(&live);
    if digest.as_slice() == original {
      return Ok(false);
    }
    ensure!(
      digest.as_slice() == previous || digest.as_slice() == next,
      "Patch identity {} belongs to a different game build",
      Self::patch_id_path_for(path).display()
    );
    let backup = Self::backup_path_for(path);
    let data = std::fs::read(&backup).with_context(|| format!("Read {}", backup.display()))?;
    ensure!(
      Sha256::digest(&data).as_slice() == original,
      "Backup {} does not match the patch identity",
      backup.display()
    );
    Ok(true)
  }

  pub fn backup_path_for(path: &Path) -> PathBuf {
    Self::append_suffix(path, ".bak")
  }

  pub fn patch_id_path_for(path: &Path) -> PathBuf {
    Self::append_suffix(path, ".bak.patch-id")
  }

  pub fn patch_id_path(&self) -> PathBuf {
    Self::patch_id_path_for(&self.path)
  }

  fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut os_str = path.as_os_str().to_os_string();
    os_str.push(suffix);
    PathBuf::from(os_str)
  }

  fn get_lib_path(dir: &Path, os: OS, name: &str) -> PathBuf {
    match os {
      OS::Windows => dir.join(format!("{name}.dll")),
      OS::Linux => dir.join(format!("lib{name}.so")),
    }
  }

  fn version_comparing_key(version: &str) -> Option<(u32, u32, u32)> {
    let (major, rest) = version.split_once('.')?;
    let (minor, beta) = match rest.split_once('-') {
      Some((minor, suffix)) => {
        let digit = suffix.find(|c: char| c.is_ascii_digit())?;
        if digit == 0 {
          return None;
        }
        (minor, suffix[digit..].parse().ok()?)
      }
      None => (rest, MAX_BETA),
    };
    if !major.bytes().all(|b| b.is_ascii_digit()) || !minor.bytes().all(|b| b.is_ascii_digit()) {
      return None;
    }
    Some((major.parse().ok()?, minor.parse().ok()?, beta))
  }

  pub fn detect_df_version(data: &[u8]) -> Option<String> {
    let mut boundaries = memchr::memchr_iter(0, data);
    let mut start = boundaries.next()?;
    let mut best = None;
    for end in boundaries {
      let bytes = &data[start + 1..end];
      start = end;
      if !bytes.first().is_some_and(u8::is_ascii_digit) {
        continue;
      }
      let Ok(version) = std::str::from_utf8(bytes) else {
        continue;
      };
      if let Some(key) = Self::version_comparing_key(version)
        && best.is_none_or(|(previous, _)| key >= previous)
      {
        best = Some((key, version));
      }
    }
    best.map(|(_, version)| version.to_owned())
  }

  pub fn detect_steam_api(data: &[u8]) -> bool {
    memchr::memmem::find(data, b"SteamAPI_Init").is_some()
  }
}

fn unique_quarantine_dir(root: &Path, base_stamp: &str) -> Result<PathBuf> {
  std::fs::create_dir_all(root).with_context(|| format!("Create {}", root.display()))?;
  for suffix in 0usize..1000 {
    let name = if suffix == 0 {
      base_stamp.to_owned()
    } else {
      format!("{base_stamp}-{suffix}")
    };
    let candidate = root.join(name);
    match std::fs::create_dir(&candidate) {
      Ok(()) => return Ok(candidate),
      Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
      Err(err) => return Err(err).with_context(|| format!("Create {}", candidate.display())),
    }
  }
  anyhow::bail!("Unable to allocate quarantine directory in {}", root.display())
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn detects_latest_version_in_binary_data() {
    let data =
      b"99.99\x00\xff\x000.55.1\x0055.02-beta2\x0055.02-beta10\x0055.02\x0055.03-beta99x\x004294967296.01\x0066.99";
    assert_eq!(DfBinary::detect_df_version(data).as_deref(), Some("55.02"));
    assert_eq!(
      DfBinary::detect_df_version(b"\x0055.02-beta2\x0055.02-beta10\x00").as_deref(),
      Some("55.02-beta10")
    );
  }

  #[test]
  fn backup_and_patch_id_paths_keep_extension() {
    let win = PathBuf::from("Dwarf Fortress.exe");
    assert_eq!(DfBinary::backup_path_for(&win), PathBuf::from("Dwarf Fortress.exe.bak"));

    let lin = DfBinary::new(PathBuf::from("nonexistent/dwarfort"));
    assert!(!lin.valid);
    assert_eq!(
      DfBinary::backup_path_for(Path::new("/game/dwarfort")),
      PathBuf::from("/game/dwarfort.bak")
    );
  }

  #[test]
  fn linux_checksum_requires_a_matching_patch_identity() {
    let nanos = std::time::SystemTime::now()
      .duration_since(std::time::UNIX_EPOCH)
      .unwrap()
      .as_nanos();
    let dir = std::env::temp_dir().join(format!("dfint-installer-bin-{nanos}"));
    std::fs::create_dir_all(&dir).unwrap();
    let exe = dir.join("dwarfort");
    let backup = dir.join("dwarfort.bak");
    std::fs::write(&backup, b"original").unwrap();
    let live = b"patched";
    assert_eq!(DfBinary::linux_checksum(&exe, live), (crc32fast::hash(live), None));

    let identity = [
      Sha256::digest(b"original"),
      Sha256::digest(b"old patch"),
      Sha256::digest(live),
    ]
    .concat();
    std::fs::write(dir.join("dwarfort.bak.patch-id"), identity).unwrap();
    assert_eq!(
      DfBinary::linux_checksum(&exe, live),
      (crc32fast::hash(b"original"), None)
    );
    let stale = DfBinary::linux_checksum(&exe, b"new build");
    assert_eq!(stale.0, crc32fast::hash(b"new build"));
    assert!(stale.1.unwrap().contains("different game build"));
    std::fs::write(&exe, live).unwrap();
    assert!(DfBinary::needs_executable_restore(&exe).unwrap());
    std::fs::write(&backup, b"unrelated backup").unwrap();
    assert!(DfBinary::needs_executable_restore(&exe).is_err());
    std::fs::write(&exe, b"original").unwrap();
    assert!(!DfBinary::needs_executable_restore(&exe).unwrap());
    std::fs::write(&exe, b"new build").unwrap();
    assert!(DfBinary::needs_executable_restore(&exe).is_err());

    std::fs::remove_file(backup).unwrap();
    let missing = DfBinary::linux_checksum(&exe, live);
    assert_eq!(missing.0, 0);
    assert!(missing.1.unwrap().contains("dwarfort.bak"));
    std::fs::remove_dir_all(dir).unwrap();
  }

  #[test]
  fn quarantine_moves_only_confirmed_stale_executable_backups() {
    let game = tempfile::tempdir().unwrap();
    let exe = game.path().join("dwarfort");
    let backup = DfBinary::backup_path_for(&exe);
    let patch_id = DfBinary::patch_id_path_for(&exe);
    std::fs::write(&exe, b"patched").unwrap();
    std::fs::write(&backup, b"original").unwrap();
    let identity = [
      Sha256::digest(b"original"),
      Sha256::digest(b"original"),
      Sha256::digest(b"patched"),
    ]
    .concat();
    std::fs::write(&patch_id, identity).unwrap();

    assert!(!DfBinary::new(exe.clone()).stale_executable_backup);
    assert!(!DfBinary::quarantine_stale_executable_backup(&exe).unwrap());
    assert!(backup.is_file());
    assert!(patch_id.is_file());

    // Simulate a game update replacing the executable while leaving the old backup artifacts.
    std::fs::write(&exe, b"updated build").unwrap();
    let info = DfBinary::new(exe.clone());
    assert!(info.stale_executable_backup);
    assert!(
      info
        .backup_diagnostic
        .as_deref()
        .is_some_and(|msg| msg.contains("different game build"))
    );

    assert!(DfBinary::quarantine_stale_executable_backup(&exe).unwrap());
    assert_eq!(std::fs::read(&exe).unwrap(), b"updated build");
    assert!(!backup.exists());
    assert!(!patch_id.exists());
    assert!(!DfBinary::new(exe).stale_executable_backup);

    let quarantine_root = game.path().join("dfint-stale-backups");
    let mut entries = std::fs::read_dir(&quarantine_root).unwrap();
    let batch = entries.next().unwrap().unwrap().path();
    assert_eq!(std::fs::read(batch.join("dwarfort.bak")).unwrap(), b"original");
    assert!(batch.join("dwarfort.bak.patch-id").is_file());
  }

  #[test]
  fn bin() {
    let bin = DfBinary::new(PathBuf::from("D:\\Downloads\\Dwarf Fortress.exe"));
    println!("steam: {:?}, version: {:?}", bin.steam, bin.version);
  }
}
