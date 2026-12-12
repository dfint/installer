use anyhow::{Context, Result, bail};
use std::{
  ffi::{CString, OsString, c_char, c_int},
  path::{Path, PathBuf},
  process::{Command, Stdio},
};

use crate::{
  constants::{PATH_PATCHER_CLI, PATH_PATCHER_LIB},
  settings::PatcherBackend,
};

type PatchExecutableFileFn = unsafe extern "C" fn(*const c_char, *const c_char, *const c_char, *const c_char) -> c_int;
type SetLogFileFn = unsafe extern "C" fn(*const c_char) -> c_int;
type SinglePathFn = unsafe extern "C" fn(*const c_char) -> c_int;
type TranslateExternalFilesFn =
  unsafe extern "C" fn(*const c_char, *const c_char, *const c_char, *const c_char, bool) -> c_int;

pub fn patcher_path(game_dir: &Path, backend: PatcherBackend) -> PathBuf {
  match backend {
    PatcherBackend::Cli => game_dir.join(PATH_PATCHER_CLI),
    PatcherBackend::Library => game_dir.join(PATH_PATCHER_LIB),
  }
}

fn patcher_log_path(patcher_path: &Path) -> PathBuf {
  patcher_path.with_file_name("df-translation-library.log")
}

/// Finds installed backends in preferred-first order.
fn installed_patchers(game_dir: &Path, preferred: PatcherBackend) -> impl Iterator<Item = (PatcherBackend, PathBuf)> {
  let order = match preferred {
    PatcherBackend::Cli => [PatcherBackend::Cli, PatcherBackend::Library],
    PatcherBackend::Library => [PatcherBackend::Library, PatcherBackend::Cli],
  };
  order.into_iter().filter_map(|backend| {
    let path = patcher_path(game_dir, backend);
    path.is_file().then_some((backend, path))
  })
}

#[derive(Debug)]
pub struct PatcherStartError;

impl std::fmt::Display for PatcherStartError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.write_str("Unable to start patcher")
  }
}

impl std::error::Error for PatcherStartError {}

#[derive(Debug)]
pub struct PatcherMissingError {
  pub path: PathBuf,
}

impl std::fmt::Display for PatcherMissingError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "Patcher file is missing: {}", self.path.display())
  }
}

impl std::error::Error for PatcherMissingError {}

/// Verifies that the patcher file still exists on disk.
pub fn verify_patcher_present(patcher_path: &Path) -> Result<()> {
  if !patcher_path.is_file() {
    return Err(anyhow::Error::new(PatcherMissingError {
      path: patcher_path.to_path_buf(),
    }));
  }
  Ok(())
}

fn wrap_start_error(err: anyhow::Error, patcher_path: &Path) -> anyhow::Error {
  let err = if !patcher_path.is_file() {
    err.context(PatcherMissingError {
      path: patcher_path.to_path_buf(),
    })
  } else {
    err
  };
  err.context(PatcherStartError)
}

pub fn clean_with_installed_patcher(game_dir: &Path, preferred: PatcherBackend) -> Result<()> {
  clean_with_installed_patcher_using(game_dir, preferred, clean)
}

fn clean_with_installed_patcher_using(
  game_dir: &Path,
  preferred: PatcherBackend,
  mut run_clean: impl FnMut(PatcherBackend, &Path, &Path) -> Result<()>,
) -> Result<()> {
  let mut candidates = installed_patchers(game_dir, preferred);
  let Some((backend, path)) = candidates.next() else {
    bail!(
      "Patch backups exist, but no patcher was found for {}",
      game_dir.display()
    );
  };
  match run_clean(backend, &path, game_dir) {
    Err(err) if err.is::<PatcherStartError>() => {
      let Some((other, other_path)) = candidates.next() else {
        return Err(err);
      };
      run_clean(other, &other_path, game_dir).with_context(|| format!("First backend also failed: {err:#}"))
    }
    result => result,
  }
}

/// Ensures executable permissions are set for the downloaded CLI binary on Unix.
pub fn ensure_executable_permissions(path: &Path) -> Result<()> {
  #[cfg(unix)]
  {
    use std::os::unix::fs::PermissionsExt;
    let mut permissions = std::fs::metadata(path)?.permissions();
    let mode = permissions.mode();
    if mode & 0o100 == 0 {
      permissions.set_mode(mode | 0o755);
      std::fs::set_permissions(path, permissions)?;
    }
  }
  #[cfg(not(unix))]
  let _ = path;
  Ok(())
}

fn build_patch_executable_cli_args(
  exe_path: &Path,
  hardcoded_csv: &Path,
  untranslated_csv: Option<&Path>,
) -> Vec<OsString> {
  let mut args = vec![
    OsString::from("patch_executable"),
    OsString::from("--source"),
    exe_path.as_os_str().to_os_string(),
    OsString::from("--dictionary"),
    hardcoded_csv.as_os_str().to_os_string(),
  ];
  if let Some(untranslated) = untranslated_csv {
    args.push(OsString::from("--untranslated"));
    args.push(untranslated.as_os_str().to_os_string());
  }
  args
}

/// Patches the game executable in place using `hardcoded_csv`, optionally exporting untranslated strings.
pub fn patch_executable(
  backend: PatcherBackend,
  patcher_path: &Path,
  exe_path: &Path,
  hardcoded_csv: &Path,
  untranslated_csv: Option<&Path>,
) -> Result<()> {
  match backend {
    PatcherBackend::Cli => {
      let args = build_patch_executable_cli_args(exe_path, hardcoded_csv, untranslated_csv);
      run_cli(patcher_path, &args)
    }
    PatcherBackend::Library => run_library(patcher_path, "patch_executable_file", |lib| {
      let source = path_to_cstring(exe_path)?;
      let dict = path_to_cstring(hardcoded_csv)?;
      let untranslated = untranslated_csv.map(path_to_cstring).transpose()?;
      let untranslated_ptr = untranslated
        .as_ref()
        .map_or(std::ptr::null(), |s| s.as_ptr());
      // SAFETY: Symbol signature matches `patch_executable_file` in df-translation-library C ABI.
      let func: libloading::Symbol<PatchExecutableFileFn> = unsafe { lib.get(b"patch_executable_file\0")? };
      Ok(unsafe { func(source.as_ptr(), dict.as_ptr(), std::ptr::null(), untranslated_ptr) })
    }),
  }
}

/// Restores the selected game executable from its adjacent backup.
pub fn restore_executable(backend: PatcherBackend, patcher_path: &Path, exe_path: &Path) -> Result<()> {
  match backend {
    PatcherBackend::Cli => run_cli(
      patcher_path,
      &[
        OsString::from("restore_executable"),
        OsString::from("--source"),
        exe_path.into(),
      ],
    ),
    PatcherBackend::Library => run_single_game_library_fn(patcher_path, b"restore_executable\0", exe_path),
  }
}

fn build_translate_external_files_cli_args(
  game_dir: &Path,
  objects_csv: Option<&Path>,
  lua_csv: Option<&Path>,
  text_set_csv: Option<&Path>,
  strip_language_diacritics: bool,
) -> Vec<OsString> {
  let mut args = vec![
    OsString::from("translate_external_files"),
    OsString::from("--game"),
    game_dir.as_os_str().to_os_string(),
  ];
  if let Some(raw) = objects_csv {
    args.push(OsString::from("--raw_dictionary"));
    args.push(raw.as_os_str().to_os_string());
  }
  if let Some(text_set) = text_set_csv {
    args.push(OsString::from("--text_set_dictionary"));
    args.push(text_set.as_os_str().to_os_string());
  }
  if let Some(lua) = lua_csv {
    args.push(OsString::from("--lua_dictionary"));
    args.push(lua.as_os_str().to_os_string());
  }
  if strip_language_diacritics {
    args.push(OsString::from("--strip_language_diacritics"));
  }
  args
}

/// Translates vanilla RAW, TEXT_SET, and Lua files using the provided dictionaries
/// and optionally strips CP437 diacritics from `LANGUAGE` files.
pub fn translate_external_files(
  backend: PatcherBackend,
  patcher_path: &Path,
  game_dir: &Path,
  objects_csv: Option<&Path>,
  lua_csv: Option<&Path>,
  text_set_csv: Option<&Path>,
  strip_language_diacritics: bool,
) -> Result<()> {
  if objects_csv.is_none() && lua_csv.is_none() && text_set_csv.is_none() && !strip_language_diacritics {
    return Ok(());
  }

  match backend {
    PatcherBackend::Cli => {
      let args = build_translate_external_files_cli_args(
        game_dir,
        objects_csv,
        lua_csv,
        text_set_csv,
        strip_language_diacritics,
      );
      run_cli(patcher_path, &args)
    }
    PatcherBackend::Library => run_library(patcher_path, "translate_external_files", |lib| {
      let game = path_to_cstring(game_dir)?;
      let raw = objects_csv.map(path_to_cstring).transpose()?;
      let text_set = text_set_csv.map(path_to_cstring).transpose()?;
      let lua = lua_csv.map(path_to_cstring).transpose()?;
      // SAFETY: Symbol signature matches `translate_external_files` in df-translation-library C ABI.
      let func: libloading::Symbol<TranslateExternalFilesFn> = unsafe { lib.get(b"translate_external_files\0")? };
      Ok(unsafe {
        func(
          game.as_ptr(),
          optional_ptr(&raw),
          optional_ptr(&text_set),
          optional_ptr(&lua),
          strip_language_diacritics,
        )
      })
    }),
  }
}

/// Restores external game files from their `.bak` backups (keeping the backups).
pub fn restore_external_files(backend: PatcherBackend, patcher_path: &Path, game_dir: &Path) -> Result<()> {
  match backend {
    PatcherBackend::Cli => {
      let args = vec![
        OsString::from("restore_external_files"),
        OsString::from("--game"),
        game_dir.as_os_str().to_os_string(),
      ];
      run_cli(patcher_path, &args)
    }
    PatcherBackend::Library => run_single_game_library_fn(patcher_path, b"restore_external_files\0", game_dir),
  }
}

/// Restores the game executable and external files and removes managed `.bak` / `.bak.patch-id` backups.
pub fn clean(backend: PatcherBackend, patcher_path: &Path, game_dir: &Path) -> Result<()> {
  match backend {
    PatcherBackend::Cli => {
      let args = vec![
        OsString::from("clean"),
        OsString::from("--game"),
        game_dir.as_os_str().to_os_string(),
      ];
      run_cli(patcher_path, &args)
    }
    PatcherBackend::Library => run_single_game_library_fn(patcher_path, b"clean\0", game_dir),
  }
}

fn run_single_game_library_fn(patcher_path: &Path, symbol: &'static [u8], game_dir: &Path) -> Result<()> {
  let op_name = std::str::from_utf8(&symbol[..symbol.len() - 1]).unwrap_or("patcher");
  run_library(patcher_path, op_name, |lib| {
    let game = path_to_cstring(game_dir)?;
    // SAFETY: Symbol signature matches single-path functions in df-translation-library C ABI.
    let func: libloading::Symbol<SinglePathFn> = unsafe { lib.get(symbol)? };
    Ok(unsafe { func(game.as_ptr()) })
  })
}

fn run_cli(patcher_path: &Path, args: &[OsString]) -> Result<()> {
  verify_patcher_present(patcher_path).context(PatcherStartError)?;
  ensure_executable_permissions(patcher_path)
    .with_context(|| format!("Set executable permissions on {}", patcher_path.display()))
    .map_err(|err| wrap_start_error(err, patcher_path))?;

  let log_path = patcher_log_path(patcher_path);

  let mut cmd = Command::new(patcher_path);
  cmd
    .arg("--log_file")
    .arg(&log_path)
    .args(args)
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
  #[cfg(windows)]
  {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
  }

  let output = cmd
    .spawn()
    .with_context(|| format!("Failed to execute patcher CLI: {}", patcher_path.display()))
    .map_err(|err| wrap_start_error(err, patcher_path))?
    .wait_with_output()
    .with_context(|| format!("Wait for patcher CLI: {}", patcher_path.display()))?;
  if output.status.success() {
    return Ok(());
  }

  let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
  let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
  let details = match (stdout.is_empty(), stderr.is_empty()) {
    (false, false) => format!("{stderr}\n{stdout}"),
    (true, false) => stderr,
    (false, true) => stdout,
    (true, true) => format!("exit status {}", output.status),
  };
  bail!("Patcher CLI failed ({}): {}", output.status, details);
}

fn run_library<F>(patcher_path: &Path, operation: &str, call: F) -> Result<()>
where
  F: FnOnce(&libloading::Library) -> Result<c_int>,
{
  verify_patcher_present(patcher_path).context(PatcherStartError)?;
  std::fs::File::open(patcher_path)
    .with_context(|| format!("Open patcher library: {}", patcher_path.display()))
    .map_err(|err| wrap_start_error(err, patcher_path))?;
  // SAFETY: Library path points to df_translation_library downloaded from update-data; handle is dropped before return.
  let lib = unsafe { libloading::Library::new(patcher_path) }
    .with_context(|| format!("Failed to load patcher library: {}", patcher_path.display()))
    .map_err(|err| wrap_start_error(err, patcher_path))?;
  let log_path = patcher_log_path(patcher_path);
  let previous_log_size = std::fs::metadata(&log_path).map_or(0, |metadata| metadata.len());
  let log_path_cstr = path_to_cstring(&log_path).context(PatcherStartError)?;
  // SAFETY: Symbol signature matches `set_log_file` in df-translation-library C ABI.
  let set_log_file: libloading::Symbol<SetLogFileFn> = unsafe { lib.get(b"set_log_file\0") }
    .with_context(|| format!("Resolve set_log_file in {}", patcher_path.display()))
    .context(PatcherStartError)?;
  if unsafe { set_log_file(log_path_cstr.as_ptr()) } != 0 {
    return Err(anyhow::anyhow!(
      "Failed to configure patcher library log file: {}",
      log_path.display()
    ))
    .context(PatcherStartError);
  }
  // The Rust callback can fail while preparing arguments or resolving a symbol.
  // Once the C function is called, its status is returned as an integer.
  let code = call(&lib)
    .with_context(|| format!("Call patcher library operation {operation}"))
    .context(PatcherStartError)?;
  unsafe {
    let _ = set_log_file(std::ptr::null());
  }
  drop(lib);

  match code {
    0 => Ok(()),
    1 => {
      let log_tail = read_patcher_log_tail(&log_path, previous_log_size);
      match log_tail {
        Some(tail) => bail!("Patcher library {operation} failed (code 1): {tail}"),
        None => bail!("Patcher library {operation} failed (code 1)"),
      }
    }
    2 => bail!("Patcher library {operation} reported missing required argument (code 2)"),
    other => bail!("Patcher library {operation} returned unexpected status {other}"),
  }
}

fn path_to_cstring(path: &Path) -> Result<CString> {
  let utf8 = path
    .to_str()
    .with_context(|| format!("Path is not valid UTF-8: {}", path.display()))?;
  CString::new(utf8).with_context(|| format!("Path contains interior NUL byte: {}", path.display()))
}

fn optional_ptr(path: &Option<CString>) -> *const c_char {
  path
    .as_ref()
    .map_or(std::ptr::null(), |value| value.as_ptr())
}

fn read_patcher_log_tail(log_path: &Path, previous_size: u64) -> Option<String> {
  use std::io::{Read, Seek, SeekFrom};

  let mut file = std::fs::File::open(log_path).ok()?;
  if file.metadata().ok()?.len() >= previous_size {
    file.seek(SeekFrom::Start(previous_size)).ok()?;
  }
  let mut content = String::new();
  file.read_to_string(&mut content).ok()?;
  let lines: Vec<&str> = content
    .lines()
    .filter(|line| !line.trim().is_empty())
    .collect();
  if lines.is_empty() {
    return None;
  }
  let start = lines.len().saturating_sub(5);
  Some(lines[start..].join(" | "))
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn patcher_path_and_discovery_respect_backend_preference() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
      patcher_path(dir.path(), PatcherBackend::Cli),
      dir.path().join(PATH_PATCHER_CLI)
    );
    assert_eq!(
      patcher_path(dir.path(), PatcherBackend::Library),
      dir.path().join(PATH_PATCHER_LIB)
    );
    assert!(
      installed_patchers(dir.path(), PatcherBackend::Cli)
        .next()
        .is_none()
    );
  }

  #[test]
  fn cleanup_falls_back_only_before_a_backend_starts() {
    let game = tempfile::tempdir().unwrap();
    let cli = patcher_path(game.path(), PatcherBackend::Cli);
    let library = patcher_path(game.path(), PatcherBackend::Library);
    std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
    std::fs::write(&library, b"not a shared library").unwrap();
    std::fs::write(&cli, b"stub cli").unwrap();

    let load_err = clean(PatcherBackend::Library, &library, game.path()).unwrap_err();
    assert!(load_err.is::<PatcherStartError>());

    let mut calls = Vec::new();
    clean_with_installed_patcher_using(game.path(), PatcherBackend::Library, |backend, _, _| {
      calls.push(backend);
      match backend {
        PatcherBackend::Library => Err(anyhow::Error::new(PatcherStartError)),
        PatcherBackend::Cli => Ok(()),
      }
    })
    .unwrap();
    assert_eq!(calls, vec![PatcherBackend::Library, PatcherBackend::Cli]);

    let mut calls = Vec::new();
    let error = clean_with_installed_patcher_using(game.path(), PatcherBackend::Cli, |backend, _, _| {
      calls.push(backend);
      Err(anyhow::anyhow!("Patcher CLI failed (exit status: 7)"))
    })
    .unwrap_err();
    assert_eq!(calls, vec![PatcherBackend::Cli]);
    assert!(!error.is::<PatcherStartError>());
    assert!(format!("{error:#}").contains("exit status: 7"));
  }

  #[test]
  fn path_to_cstring_and_optional_ptr_handle_none() {
    let cstr = path_to_cstring(Path::new("dfint-data/hardcoded.csv")).unwrap();
    assert_eq!(cstr.to_str().unwrap(), "dfint-data/hardcoded.csv");
    assert!(optional_ptr(&None).is_null());
    assert!(!optional_ptr(&Some(cstr)).is_null());
  }

  #[test]
  fn missing_patcher_reports_patcher_missing_and_start_error() {
    let game = tempfile::tempdir().unwrap();
    for backend in [PatcherBackend::Cli, PatcherBackend::Library] {
      let missing = patcher_path(game.path(), backend);
      let err = clean(backend, &missing, game.path()).unwrap_err();
      assert!(err.is::<PatcherStartError>());
      assert!(err.chain().any(|cause| cause.is::<PatcherMissingError>()));
    }
  }

  #[cfg(unix)]
  #[test]
  fn unreadable_library_reports_permission_denied_distinct_from_corrupt_library() {
    use std::os::unix::fs::PermissionsExt;

    let game = tempfile::tempdir().unwrap();
    let library = patcher_path(game.path(), PatcherBackend::Library);
    std::fs::create_dir_all(library.parent().unwrap()).unwrap();
    std::fs::write(&library, b"not a shared library").unwrap();

    let corrupt_err = clean(PatcherBackend::Library, &library, game.path()).unwrap_err();
    assert!(corrupt_err.is::<PatcherStartError>());
    assert!(!corrupt_err.chain().any(|cause| {
      cause
        .downcast_ref::<std::io::Error>()
        .is_some_and(|io_err| io_err.kind() == std::io::ErrorKind::PermissionDenied)
    }));

    std::fs::set_permissions(&library, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::File::open(&library).is_err() {
      let blocked_err = clean(PatcherBackend::Library, &library, game.path()).unwrap_err();
      assert!(blocked_err.is::<PatcherStartError>());
      assert!(blocked_err.chain().any(|cause| {
        cause
          .downcast_ref::<std::io::Error>()
          .is_some_and(|io_err| io_err.kind() == std::io::ErrorKind::PermissionDenied)
      }));
    }
    let _ = std::fs::set_permissions(&library, std::fs::Permissions::from_mode(0o644));
  }

  #[test]
  fn translate_external_files_cli_args_include_strip_flag_when_enabled() {
    let game = Path::new("/tmp/df");
    let raw = Path::new("/tmp/df/objects.csv");

    let without_strip = build_translate_external_files_cli_args(game, Some(raw), None, None, false);
    assert_eq!(
      without_strip,
      vec![
        OsString::from("translate_external_files"),
        OsString::from("--game"),
        OsString::from("/tmp/df"),
        OsString::from("--raw_dictionary"),
        OsString::from("/tmp/df/objects.csv"),
      ]
    );

    let with_strip = build_translate_external_files_cli_args(game, None, None, None, true);
    assert_eq!(
      with_strip,
      vec![
        OsString::from("translate_external_files"),
        OsString::from("--game"),
        OsString::from("/tmp/df"),
        OsString::from("--strip_language_diacritics"),
      ]
    );
  }

  #[test]
  fn translate_external_files_runs_without_csvs_only_when_stripping_diacritics() {
    let game = tempfile::tempdir().unwrap();
    let missing_cli = patcher_path(game.path(), PatcherBackend::Cli);

    translate_external_files(PatcherBackend::Cli, &missing_cli, game.path(), None, None, None, false).unwrap();

    let err =
      translate_external_files(PatcherBackend::Cli, &missing_cli, game.path(), None, None, None, true).unwrap_err();
    assert!(err.is::<PatcherStartError>());
    assert!(err.chain().any(|cause| cause.is::<PatcherMissingError>()));
  }

  #[cfg(unix)]
  #[test]
  fn ensure_executable_permissions_checks_owner_execute_bit() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let other_only = dir.path().join("other_only");
    std::fs::write(&other_only, b"bin").unwrap();
    std::fs::set_permissions(&other_only, std::fs::Permissions::from_mode(0o645)).unwrap();

    ensure_executable_permissions(&other_only).unwrap();
    let updated_mode = std::fs::metadata(&other_only).unwrap().permissions().mode() & 0o777;
    assert_ne!(updated_mode & 0o100, 0);

    let owner_exec = dir.path().join("owner_exec");
    std::fs::write(&owner_exec, b"bin").unwrap();
    std::fs::set_permissions(&owner_exec, std::fs::Permissions::from_mode(0o700)).unwrap();

    ensure_executable_permissions(&owner_exec).unwrap();
    let unchanged_mode = std::fs::metadata(&owner_exec).unwrap().permissions().mode() & 0o777;
    assert_eq!(unchanged_mode, 0o700);
  }

  #[cfg(unix)]
  #[test]
  fn run_cli_passes_log_file_before_command() {
    use std::os::unix::fs::PermissionsExt;

    let game = tempfile::tempdir().unwrap();
    let cli = patcher_path(game.path(), PatcherBackend::Cli);
    let expected_log = patcher_log_path(&cli);
    std::fs::create_dir_all(cli.parent().unwrap()).unwrap();
    std::fs::write(
      &cli,
      format!(
        "#!/bin/sh\nif [ \"$1\" != \"--log_file\" ] || [ \"$2\" != \"{}\" ] || [ \"$3\" != \"clean\" ]; then exit 9; fi\n",
        expected_log.display()
      ),
    )
    .unwrap();
    std::fs::set_permissions(&cli, std::fs::Permissions::from_mode(0o755)).unwrap();

    clean(PatcherBackend::Cli, &cli, game.path()).unwrap();
  }

  #[test]
  fn patch_executable_cli_args_include_untranslated_when_provided() {
    let exe = Path::new("/tmp/df/dwarfort");
    let hardcoded = Path::new("/tmp/df/dfint-data/hardcoded.csv");
    let untranslated = Path::new("/tmp/df/dfint-data/dictionary.csv.untranslated");

    assert_eq!(
      build_patch_executable_cli_args(exe, hardcoded, None),
      vec![
        OsString::from("patch_executable"),
        OsString::from("--source"),
        OsString::from("/tmp/df/dwarfort"),
        OsString::from("--dictionary"),
        OsString::from("/tmp/df/dfint-data/hardcoded.csv"),
      ]
    );

    assert_eq!(
      build_patch_executable_cli_args(exe, hardcoded, Some(untranslated)),
      vec![
        OsString::from("patch_executable"),
        OsString::from("--source"),
        OsString::from("/tmp/df/dwarfort"),
        OsString::from("--dictionary"),
        OsString::from("/tmp/df/dfint-data/hardcoded.csv"),
        OsString::from("--untranslated"),
        OsString::from("/tmp/df/dfint-data/dictionary.csv.untranslated"),
      ]
    );
  }
}
