use anyhow::{Context, Result};
use eframe::egui;
use std::path::{Path, PathBuf};

use crate::{
  app::{App, State},
  cache::Cache,
  constants::*,
  df_binary::DfBinary,
  dict_metadata::DictMetadata,
  dict_v4_metadata::DictV4Metadata,
  fetch::{download_bytes, verify_checksum, write_atomic},
  hook_metadata::HookMetadata,
  localization::{LOCALE, t},
  patcher,
  patcher_metadata::PatcherMetadata,
  settings::{PatcherBackend, TranslationMode},
  utils::*,
};

macro_rules! error {
  ($self:ident, $l:expr) => {
    $self.toast.error($l);
  };
  ($self:ident, $l:expr, $e:expr) => {
    $self.toast.error($l);
    write_error_log(&format!("{}\n{}", $l, $e));
  };
}

fn write_error_log(message: &str) {
  if let Err(err) = std::fs::write(PATH_ERROR_FILE, format!("{:?}\n{message}\n", chrono::Local::now())) {
    eprintln!("Unable to write {PATH_ERROR_FILE}: {err}");
  }
}

pub struct StartupData {
  pub bin: PathBuf,
  pub selected_language: String,
  pub hook_metadata: HookMetadata,
  pub dict_metadata: DictMetadata,
  pub patcher_metadata: PatcherMetadata,
  pub dict_v4_metadata: DictV4Metadata,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProgressKind {
  Hook,
  Dictionary,
  Patch,
}

pub enum Message {
  Progress(ProgressKind, String),
  HookMetadataLoaded(Result<HookMetadata>),
  DictMetadataLoaded(Result<DictMetadata>),
  PatcherMetadataLoaded(Result<PatcherMetadata>),
  DictV4MetadataLoaded(Result<DictV4Metadata>),
  HookUpdated(Result<()>),
  DictUpdated(Result<()>),
  HookSwitchCompleted(Result<()>),
  PatchUpdated(Result<()>),
  StaleBackupRecovered((PathBuf, Result<()>)),
  LocalizationDeleted((PathBuf, Result<()>)),
  StartupDataLoaded(StartupData),
  DfRunning(bool),
}

impl App {
  /// Returns whether no localization files, patch backups, or modified font are present.
  pub fn clean_installation(&self) -> bool {
    !self.any_localization_files_present()
  }

  /// Returns whether any hook files are currently installed in the game directory.
  pub fn hook_files_present(&self) -> bool {
    self.bin.valid
      && (self.bin.lib_path.is_file()
        || self.bin.dir.join(PATH_CONFIG).is_file()
        || self.bin.dir.join(PATH_OFFSETS).is_file()
        || self.bin.dir.join(PATH_DICT).is_file())
  }

  /// Returns whether executable or external-file patch backups are present.
  pub fn patch_backups_present(&self) -> bool {
    self.bin.valid && (self.bin.patch_id_path().is_file() || self.external_backups_present)
  }

  /// Returns whether any patcher binaries, v4 dictionaries, or patch backups are present.
  pub fn patch_files_present(&self) -> bool {
    self.bin.valid
      && (self.patch_backups_present()
        || self.bin.dir.join(PATH_PATCH_PENDING).exists()
        || self.bin.dir.join(PATH_LANGUAGE_STRIPPED).is_file()
        || self.bin.dir.join(PATH_PATCHER_CLI).is_file()
        || self.bin.dir.join(PATH_PATCHER_LIB).is_file()
        || self.bin.dir.join(PATH_HARDCODED_DICT).is_file()
        || self.bin.dir.join(PATH_OBJECTS_DICT).is_file()
        || self.bin.dir.join(PATH_LUA_DICT).is_file()
        || self.bin.dir.join(PATH_TEXT_SET_DICT).is_file())
  }

  /// Returns whether localization files or a modified font are present.
  pub fn any_localization_files_present(&self) -> bool {
    self.hook_files_present()
      || self.patch_files_present()
      || (self.bin.valid && (self.bin.dir.join(PATH_ENCODING).is_file() || self.font_is_modified()))
  }

  fn font_is_modified(&self) -> bool {
    std::fs::read(self.bin.dir.join(PATH_FONT)).is_ok_and(|font| crc32fast::hash(&font) != ORIGINAL_FONT_CHECKSUM)
  }

  pub fn hook_supported(&self) -> bool {
    self.bin.valid
      && self.bin.checksum != 0
      && self.hook_metadata.manifest.checksum != 0
      && (self.hook_metadata.manifest.df == self.bin.checksum || self.hook_metadata.is_fallback())
  }

  /// Returns whether the patch appears applied for the currently selected `dict_v4` manifest.
  pub fn compute_patch_applied(&self) -> bool {
    if !self.bin.valid || self.dict_v4_metadata.manifest.checksum == 0 || self.bin.dir.join(PATH_PATCH_PENDING).exists()
    {
      return false;
    }
    let hardcoded_is_empty =
      std::fs::metadata(self.bin.dir.join(PATH_HARDCODED_DICT)).is_ok_and(|meta| meta.is_file() && meta.len() == 0);
    if self.dict_v4_metadata.manifest.hardcoded_csv.is_some() {
      let expected_restore = !hardcoded_is_empty;
      if !matches!(DfBinary::needs_executable_restore(&self.bin.path), Ok(val) if val == expected_restore) {
        return false;
      }
    }
    if self.dict_v4_metadata.manifest.hardcoded_csv.is_none()
      && (!matches!(DfBinary::needs_executable_restore(&self.bin.path), Ok(false))
        || self.bin.dir.join(PATH_HARDCODED_DICT).exists())
    {
      return false;
    }
    let has_external_csvs = self.dict_v4_metadata.manifest.objects_csv.is_some()
      || self.dict_v4_metadata.manifest.lua_csv.is_some()
      || self.dict_v4_metadata.manifest.text_set_csv.is_some();
    if has_external_csvs && !self.external_backups_present {
      return false;
    }
    if self.dict_v4_metadata.manifest.strip_language_diacritics()
      && !self.external_backups_present
      && !self.bin.dir.join(PATH_LANGUAGE_STRIPPED).is_file()
    {
      return false;
    }
    true
  }

  pub fn has_stale_cleanup_pending(&self) -> bool {
    self.bin.valid && self.stale_cleanup_pending_exes.contains(&self.bin.path)
  }

  /// Refreshes local checksums and cached patch status flags from disk.
  pub fn refresh_local_state(&mut self) {
    self.external_backups_present = self.bin.valid && has_external_backups(&self.bin.dir).unwrap_or(false);
    self.hook_checksum = self.local_hook_checksum().unwrap_or(0);
    self.dict_checksum = self.local_dict_checksum().unwrap_or(0);
    self.patcher_checksum = self.local_patcher_checksum().unwrap_or(0);
    self.dict_v4_checksum = self.local_dict_v4_checksum().unwrap_or(0);
    self.patch_applied = self.compute_patch_applied();
  }

  /// Shows a native file picker filtered to Dwarf Fortress executables.
  ///
  /// Starts in `dir`, or the current working directory when `dir` is `None`.
  /// Returns the selected executable path, or `None` if the user cancels the dialog.
  pub fn file_dialog(&self, dir: Option<PathBuf>) -> Option<PathBuf> {
    let start_dir = dir.unwrap_or_else(|| std::env::current_dir().unwrap_or_default());

    let dialog = rfd::FileDialog::new()
      .set_title(&t!("Open Dwarf Fortress executable"))
      .set_directory(start_dir);

    if cfg!(windows) {
      dialog.add_filter("Executable", &["exe"]).pick_file()
    } else {
      dialog.pick_file()
    }
  }

  /// Handles the file-selection flow for the native Dwarf Fortress picker.
  ///
  /// When a valid executable is chosen, the app updates the binary state and related
  /// metadata. If the user cancels the dialog and no valid binary is available, the
  /// window is closed to avoid leaving the installer in an unusable state.
  pub fn opened_file_dialog(&mut self, ctx: &egui::Context) {
    if !self.file_picker_requested {
      return;
    }

    self.file_picker_requested = false;

    if let Some(file) = self.file_dialog(Some(self.bin.dir.clone())) {
      let bin = DfBinary::new(file);
      if !bin.valid {
        error!(self, t!("Selected file is not a valid Dwarf Fortress executable."));
        return;
      }
      self.bin = bin;
      self
        .hook_metadata
        .pick(Some(self.bin.checksum), Some(self.bin.os));
      self
        .patcher_metadata
        .pick(self.patcher_backend, self.bin.checksum);
      self.refresh_local_state();
      self.delete_old_data_show = self.delete_old_data_check();
    } else if !self.bin.valid {
      self.closing = true;
      ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }
  }

  pub fn on_close(&mut self) {
    self.settings.mode = self.mode;
    self.settings.patcher_backend = self.patcher_backend;
    if self.bin.valid {
      self.settings.bin = self.bin.path.clone();
      let language_to_save = self
        .pending_saved_language
        .as_ref()
        .unwrap_or(&self.selected_language);
      self.settings.selected_language.clone_from(language_to_save);
    }
    if self.settings.save().is_ok() && self.bin.valid {
      let _ = Cache {
        hook_manifest: self.hook_metadata.manifest.clone(),
        vec_hook_manifests: self.hook_metadata.vec_manifests.clone(),
        latest_hook_manifests: self.hook_metadata.latest_manifests.clone(),
        dfhooks_latest_manifests: self.hook_metadata.dfhooks_latest_manifests.clone(),
        dict_manifest: self.dict_metadata.manifest.clone(),
        vec_dict_manifests: self.dict_metadata.vec_manifests.clone(),
        patcher_manifest: self.patcher_metadata.manifest.clone(),
        vec_patcher_manifests: self.patcher_metadata.vec_manifests.clone(),
        dict_v4_manifest: self.dict_v4_metadata.manifest.clone(),
        vec_dict_v4_manifests: self.dict_v4_metadata.vec_manifests.clone(),
        hook_cache_version: 4,
      }
      .save();
    }
  }

  pub fn update_state(&mut self) {
    let messages: Vec<Message> = self.pool.poll().collect();
    for msg in messages {
      match msg {
        Message::HookMetadataLoaded(result) => {
          self.hook_metadata_loading = false;
          match result {
            Ok(metadata) => {
              let cached_latest = self.hook_metadata.latest_manifests.clone();
              let cached_dfhooks_latest = self.hook_metadata.dfhooks_latest_manifests.clone();
              self.hook_metadata = metadata;
              if self.hook_metadata.latest_manifests.is_none() {
                self.hook_metadata.latest_manifests = cached_latest;
              }
              if self.hook_metadata.dfhooks_latest_manifests.is_none() {
                self.hook_metadata.dfhooks_latest_manifests = cached_dfhooks_latest;
              }
              if self.bin.valid {
                self
                  .hook_metadata
                  .pick(Some(self.bin.checksum), Some(self.bin.os));
              }
              self.hook_checksum = self.local_hook_checksum().unwrap_or(0);
              if self.mode == TranslationMode::Hook && self.hook_metadata.manifest.checksum == 0 && self.bin.valid {
                error!(self, t!("This DF version is not supported"));
              }
            }
            Err(err) => {
              error!(self, t!("Unable to fetch hook metadata..."), err.to_string());
            }
          }
        }
        Message::DictMetadataLoaded(result) => {
          self.dict_metadata_loading = false;
          match result {
            Ok(metadata) => {
              self.dict_metadata = metadata;
              self.dict_metadata_live = true;
              self.sync_selected_language();
              self.refresh_local_state();
            }
            Err(err) => {
              error!(self, t!("Unable to fetch dictionary metadata..."), err.to_string());
            }
          }
        }
        Message::PatcherMetadataLoaded(result) => {
          self.patcher_metadata_loading = false;
          match result {
            Ok(metadata) => {
              self.patcher_metadata_error = None;
              self.patcher_metadata = metadata;
              if self.bin.valid {
                self
                  .patcher_metadata
                  .pick(self.patcher_backend, self.bin.checksum);
              }
              if self.mode == TranslationMode::Patch
                && self.patcher_metadata.manifest.file_checksum == 0
                && self.bin.valid
              {
                error!(self, t!("This platform is not supported by patcher"));
              }
            }
            Err(err) => {
              let msg = self.format_and_log_patch_error(err.context(t!("Unable to fetch patcher metadata...")));
              self.patcher_metadata_error = Some(msg);
            }
          }
        }
        Message::DictV4MetadataLoaded(result) => {
          self.dict_v4_metadata_loading = false;
          match result {
            Ok(metadata) => {
              self.dict_v4_metadata_error = None;
              self.dict_v4_metadata = metadata;
              self.dict_v4_metadata_live = true;
              self.sync_selected_language();
              self.refresh_local_state();
            }
            Err(err) => {
              let msg = self.format_and_log_patch_error(err.context(t!("Unable to fetch dictionary metadata...")));
              self.dict_v4_metadata_error = Some(msg);
            }
          }
        }
        Message::Progress(kind, stage) => {
          self.progress.insert(kind, stage);
        }
        Message::HookUpdated(result) => {
          self.progress.remove(&ProgressKind::Hook);
          match result {
            Ok(_) => {
              self.toast.success(t!("Hook updated"));
              self.refresh_local_state();
            }
            Err(err) => {
              self.refresh_local_state();
              self.report_hook_error(err);
            }
          };
          self.loading -= 1;
        }
        Message::DictUpdated(result) => {
          self.progress.remove(&ProgressKind::Dictionary);
          match result {
            Ok(_) => {
              self.toast.success(t!("Dictionary updated"));
              self.refresh_local_state();
            }
            Err(err) => {
              self.report_io_or_error(t!("Unable to update dictionary"), err);
            }
          };
          self.loading -= 1;
        }
        Message::HookSwitchCompleted(result) => {
          self.progress.remove(&ProgressKind::Hook);
          match result {
            Ok(_) => {
              self.toast.success(t!("Hook updated"));
              if self.bin.valid {
                self.bin = DfBinary::new(self.bin.path.clone());
              }
              self.refresh_local_state();
            }
            Err(err) => {
              self.refresh_local_state();
              self.report_hook_error(err);
            }
          };
          self.loading -= 1;
        }
        Message::PatchUpdated(result) => {
          self.progress.remove(&ProgressKind::Patch);
          match result {
            Ok(_) => {
              self.toast.success(t!("Patch applied"));
              if self.bin.valid {
                self.bin = DfBinary::new(self.bin.path.clone());
              }
              self.refresh_local_state();
            }
            Err(err) => {
              self.refresh_local_state();
              self.report_patch_error(err);
            }
          };
          self.loading -= 1;
        }
        Message::LocalizationDeleted((exe_path, result)) => {
          match result {
            Ok(_) => {
              self.stale_cleanup_pending_exes.remove(&exe_path);
              if self.bin.valid && self.bin.path == exe_path {
                self.bin = DfBinary::new(self.bin.path.clone());
              }
              self.refresh_local_state();
              self
                .toast
                .success(t!("Localization files successfully deleted"));
            }
            Err(err) => {
              self.refresh_local_state();
              self.report_io_or_error(t!("Unable to delete localization files"), err);
            }
          };
          self.loading -= 1;
        }
        Message::StaleBackupRecovered((exe_path, result)) => {
          if self.bin.valid && self.bin.path == exe_path {
            self.bin = DfBinary::new(self.bin.path.clone());
          }
          self.refresh_local_state();
          match result {
            Ok(_) => {
              self.stale_cleanup_pending_exes.remove(&exe_path);
              self.patch_error = None;
              self
                .toast
                .success(t!("Stale backup archived and external files cleaned"));
            }
            Err(err) => {
              self.stale_cleanup_pending_exes.insert(exe_path);
              self.report_io_or_error(t!("Unable to clean up stale backup"), err);
            }
          }
          self.loading -= 1;
        }
        Message::StartupDataLoaded(data) => {
          self.bin = DfBinary::new(data.bin);
          self.pending_saved_language = (data.selected_language != "None").then_some(data.selected_language.clone());
          self.selected_language = data.selected_language;
          self.hook_metadata = data.hook_metadata;
          self.dict_metadata = data.dict_metadata;
          self.patcher_metadata = data.patcher_metadata;
          self.dict_v4_metadata = data.dict_v4_metadata;
          if self.bin.valid {
            self
              .hook_metadata
              .pick(Some(self.bin.checksum), Some(self.bin.os));
            self
              .patcher_metadata
              .pick(self.patcher_backend, self.bin.checksum);
          }
          self.sync_selected_language();
          self.refresh_local_state();

          let checksum = self.bin.checksum;
          let os = self.bin.valid.then_some(self.bin.os);

          self.hook_metadata_loading = true;
          self.pool.execute(
            move || {
              HookMetadata::from_urls(
                URL_HOOK_MANIFEST,
                URL_HOOK_LATEST_MANIFEST,
                URL_DFHOOKS_LATEST_MANIFEST,
                Some(checksum),
                os,
              )
            },
            Message::HookMetadataLoaded,
          );

          self.dict_metadata_loading = true;
          let dict_lang = self
            .pending_saved_language
            .clone()
            .unwrap_or_else(|| self.selected_language.clone());
          self.pool.execute(
            move || DictMetadata::from_url(URL_DICT_MANIFEST, Some(dict_lang)),
            Message::DictMetadataLoaded,
          );

          self.reload_patch_metadata();

          self.delete_old_data_show = self.delete_old_data_check();
          self.state = State::Idle;
        }
        Message::DfRunning(result) => {
          self.df_running = result;
        }
      }
    }
  }

  fn fetch_patcher_metadata(&mut self) {
    self.patcher_metadata_error = None;
    let checksum = self.bin.checksum;
    let backend = self.patcher_backend;
    self.patcher_metadata_loading = true;
    self.pool.execute(
      move || PatcherMetadata::from_url(URL_PATCHER_MANIFEST, backend, Some(checksum)),
      Message::PatcherMetadataLoaded,
    );
  }

  fn fetch_dict_v4_metadata(&mut self) {
    self.dict_v4_metadata_error = None;
    let selected_language = self
      .pending_saved_language
      .clone()
      .unwrap_or_else(|| self.selected_language.clone());
    self.dict_v4_metadata_loading = true;
    self.pool.execute(
      move || DictV4Metadata::from_url(URL_DICT_V4_MANIFEST, Some(selected_language)),
      Message::DictV4MetadataLoaded,
    );
  }

  pub fn reload_patch_metadata(&mut self) {
    self.fetch_patcher_metadata();
    self.fetch_dict_v4_metadata();
  }

  pub fn retry_patch_metadata(&mut self) {
    if self.patcher_metadata_error.is_some() || self.patcher_metadata.vec_manifests.is_empty() {
      self.fetch_patcher_metadata();
    }
    if self.dict_v4_metadata_error.is_some() || self.dict_v4_metadata.vec_manifests.is_empty() {
      self.fetch_dict_v4_metadata();
    }
  }

  fn format_and_log_patch_error(&self, error: anyhow::Error) -> String {
    let (display_message, log_message) = format_patch_error(self.patcher_backend, &error);
    write_error_log(&log_message);
    display_message
  }

  fn report_patch_error(&mut self, error: anyhow::Error) {
    self.patch_error = Some(self.format_and_log_patch_error(error));
  }

  fn report_hook_error(&mut self, err: anyhow::Error) {
    if let Some(msg) = hook_missing_error_message(&err) {
      error!(self, msg.clone(), format!("{err:#}"));
    } else {
      self.report_io_or_error(t!("Unable to update hook..."), err);
    }
  }

  fn report_io_or_error(&mut self, default_message: String, err: anyhow::Error) {
    let is_permission_denied = err.chain().any(|cause| {
      cause
        .downcast_ref::<std::io::Error>()
        .is_some_and(|io_err| io_err.kind() == std::io::ErrorKind::PermissionDenied)
    });

    let msg = match is_permission_denied {
      true => t!("Permission denied, check if the directory and files are writable"),
      false => default_message,
    };
    error!(self, msg.clone(), format!("{err:#}"));
  }

  fn active_catalog_supports(&self, language: &str) -> (bool, bool, bool) {
    match self.mode {
      TranslationMode::Patch | TranslationMode::Hybrid => (
        !self.dict_v4_metadata.vec_manifests.is_empty(),
        self
          .dict_v4_metadata
          .vec_manifests
          .iter()
          .any(|item| item.language == language),
        self.dict_v4_metadata_live,
      ),
      TranslationMode::Hook => (
        !self.dict_metadata.vec_manifests.is_empty(),
        self
          .dict_metadata
          .vec_manifests
          .iter()
          .any(|item| item.language == language),
        self.dict_metadata_live,
      ),
    }
  }

  pub fn sync_selected_language(&mut self) {
    if let Some(saved) = self.pending_saved_language.clone() {
      let (known, supported, live) = self.active_catalog_supports(&saved);
      if supported {
        self.selected_language = saved;
        if live {
          self.pending_saved_language = None;
        }
      } else if known {
        if live {
          self.pending_saved_language = None;
        }
        self.selected_language = "None".into();
      }
    } else {
      let (known, supported, _) = self.active_catalog_supports(&self.selected_language);
      if known && !supported {
        self.selected_language = "None".into();
      }
    }

    if self.selected_language == "None" {
      let locale = sys_locale::get_locale().unwrap_or_else(|| "en-US".to_string());
      if let Some(language) = self.pick_system_language(&locale) {
        self.selected_language = language;
      }
    }

    self
      .dict_metadata
      .pick_language_by_name(self.selected_language.clone());
    self
      .dict_v4_metadata
      .pick_language_by_name(&self.selected_language);
  }

  fn pick_system_language(&mut self, locale: &str) -> Option<String> {
    locale_candidates(locale)
      .into_iter()
      .find_map(|code| match self.mode {
        TranslationMode::Patch | TranslationMode::Hybrid => self.dict_v4_metadata.pick_language_by_code(Some(&code)),
        TranslationMode::Hook => self.dict_metadata.pick_language_by_code(Some(code)),
      })
  }

  pub fn on_start(&mut self) {
    self.state = State::Loading;
    self.mode = self.settings.mode;
    self.patcher_backend = self.settings.patcher_backend;
    self.pool.execute(is_df_running, Message::DfRunning);
    let saved_bin = self.settings.bin.clone();
    let selected_language = self.settings.selected_language.clone();
    self.pool.execute(
      move || {
        let bin = if saved_bin.exists() {
          saved_bin
        } else {
          scan_df().unwrap_or_else(|| std::env::current_dir().unwrap())
        };
        let cached = Cache::load_metadata();
        StartupData {
          bin,
          selected_language,
          hook_metadata: cached.hook,
          dict_metadata: cached.dict,
          patcher_metadata: cached.patcher,
          dict_v4_metadata: cached.dict_v4,
        }
      },
      Message::StartupDataLoaded,
    );
  }

  /// Shows a warning identified by `name` and requests window closure when OK is clicked.
  pub fn guard(&mut self, ctx: &egui::Context, name: &str, text: &str) {
    egui::Modal::new(egui::Id::unique(name)).show(ctx, |ui| {
      ui.heading(t!("Warning"));
      ui.add_space(8.);
      ui.label(text);
      ui.add_space(8.);
      ui.vertical_centered(|ui| {
        if ui.button(t!("Ok")).clicked() {
          ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
      });
    });
  }

  pub fn delete_old_data_check(&self) -> bool {
    if !self.bin.valid {
      return false;
    }
    self.bin.dir.join("dfint_launcher.exe").exists() || self.bin.dir.join("dfint_data").exists()
  }

  pub fn delete_old_hook_dialog(&mut self, ctx: &egui::Context) {
    self.dialog(
      ctx,
      "delete_old_data",
      t!("Old version of translation files has been detected. It's better to delete them to avoid conflicts. Delete?"),
      |app| {
        app.delete_old_data_show = false;
      },
      |app| {
        app.delete_old_data_show = false;
        app.remove_old_data();
        app.toast.success(t!("Old files successfully deleted"));
      },
    );
  }

  pub fn delete_hook_dialog(&mut self, ctx: &egui::Context) {
    let prompt = if self.bin.stale_executable_backup {
      let stale_note = t!("Stale executable backup will be moved to dfint-stale-backups without modifying the game.");
      format!("{}\n\n{stale_note}", t!("Delete all localization files?"))
    } else {
      t!("Delete all localization files?")
    };
    self.dialog(
      ctx,
      "delete_data",
      prompt,
      |app| {
        app.delete_hook_show = false;
      },
      |app| {
        app.delete_hook_show = false;
        app.delete_localization_files();
      },
    );
  }

  /// Shows a confirmation modal identified by `tag` with the supplied warning text.
  ///
  /// Invokes `no` or `yes` when the corresponding button is clicked. Callbacks must
  /// update application state to stop showing the dialog on subsequent frames.
  fn dialog(
    &mut self,
    ctx: &egui::Context,
    tag: impl std::fmt::Display,
    text: String,
    no: impl FnOnce(&mut App),
    yes: impl FnOnce(&mut App),
  ) {
    egui::Modal::new(egui::Id::unique(tag.to_string())).show(ctx, |ui| {
      ui.heading(t!("Warning"));
      ui.add_space(8.);
      ui.label(text);
      ui.add_space(8.);
      ui.horizontal(|ui| {
        if ui.button(t!("No")).clicked() {
          no(self);
        }
        if ui.button(t!("Yes")).clicked() {
          yes(self);
        }
      });
    });
  }

  pub fn update_data(&mut self) {
    if !self.bin.valid {
      return;
    }

    match self.mode {
      TranslationMode::Hook => self.update_hook_mode(),
      TranslationMode::Patch => self.update_patch_or_hybrid_mode(false),
      TranslationMode::Hybrid => self.update_patch_or_hybrid_mode(true),
    }
  }

  fn report_progress(&mut self, kind: ProgressKind) -> impl Fn(String) + use<> {
    self.progress.insert(kind, t!("Preparing update…"));
    let sender = self.pool.sender();
    move |stage| {
      let _ = sender.send(Message::Progress(kind, stage));
    }
  }

  fn update_hook_mode(&mut self) {
    if std::fs::create_dir_all(self.bin.dir.join(PATH_DATA)).is_err() {
      error!(self, t!("Unable to create dfint-data directory"));
      return;
    }

    let hook_manifest = self.hook_metadata.manifest.clone();
    let dict_manifest = self.dict_metadata.manifest.clone();
    let hook_supported = self.hook_supported();
    let need_hook = hook_supported && hook_manifest.checksum != self.hook_checksum;
    let need_dict =
      dict_manifest.checksum != 0 && dict_manifest.checksum != self.dict_checksum && self.selected_language != "None";
    let need_clean_patch = self.patch_files_present();
    if need_clean_patch && !hook_supported {
      error!(self, t!("This DF version is not supported"));
      return;
    }

    let hook_binary_paths = need_hook.then(|| [self.bin.lib_path.clone(), self.bin.dfhooks_path.clone()]);
    let remove_stale_offsets = need_hook && hook_manifest.offsets.is_empty();
    let offsets_path = self.bin.dir.join(PATH_OFFSETS);
    let hook_downloads = if need_hook {
      match self.hook_download_pairs(&hook_manifest) {
        Ok(pairs) => Some(pairs),
        Err(err) => {
          error!(self, err.to_string());
          return;
        }
      }
    } else {
      None
    };
    let dict_downloads = need_dict.then(|| {
      vec![
        (dict_manifest.csv, self.bin.dir.join(PATH_DICT)),
        (dict_manifest.font, self.bin.dir.join(PATH_FONT)),
        (dict_manifest.encoding, self.bin.dir.join(PATH_ENCODING)),
      ]
    });

    if need_clean_patch {
      let exe_path = self.bin.path.clone();
      let game_dir = self.bin.dir.clone();
      let preferred_backend = self.patcher_backend;
      let progress = self.report_progress(ProgressKind::Hook);
      self.loading += 1;
      self.pool.execute(
        move || {
          let hook =
            prepare_downloads(hook_downloads.unwrap_or_default(), &progress).context("Prepare Hook resources")?;
          let dictionary =
            prepare_downloads(dict_downloads.unwrap_or_default(), &progress).context("Prepare Hook dictionary")?;
          progress(t!("Restoring original game files…"));
          clean_patch_artifacts(&exe_path, &game_dir, preferred_backend)?;
          for (path, bytes) in hook.iter().chain(&dictionary) {
            write_resource(path, bytes, &progress)?;
          }
          if remove_stale_offsets {
            remove_if_present(&offsets_path)?;
          }
          if let Some(paths) = &hook_binary_paths {
            verify_hook_files_present(paths)?;
          }
          Ok(())
        },
        Message::HookSwitchCompleted,
      );
      return;
    }

    if let Some(downloads) = hook_downloads {
      let offsets_path = offsets_path.clone();
      let progress = self.report_progress(ProgressKind::Hook);
      self.loading += 1;
      self.pool.execute(
        move || {
          install_downloads(downloads, &progress)?;
          if remove_stale_offsets {
            remove_if_present(&offsets_path)?;
          }
          if let Some(paths) = &hook_binary_paths {
            verify_hook_files_present(paths)?;
          }
          Ok(())
        },
        Message::HookUpdated,
      );
    }
    if let Some(downloads) = dict_downloads {
      let progress = self.report_progress(ProgressKind::Dictionary);
      self.loading += 1;
      self
        .pool
        .execute(move || install_downloads(downloads, &progress), Message::DictUpdated);
    }
  }

  fn update_patch_or_hybrid_mode(&mut self, hybrid: bool) {
    let patcher_manifest = self.patcher_metadata.manifest.clone();
    let dict_manifest = self.dict_v4_metadata.manifest.clone();
    let hook_manifest = self.hook_metadata.manifest.clone();
    if self.bin.checksum == 0
      || patcher_manifest.file_checksum == 0
      || dict_manifest.checksum == 0
      || self.selected_language == "None"
      || (hybrid && !self.hook_supported())
    {
      return;
    }

    self.patch_error = None;
    let backend = self.patcher_backend;
    let game_dir = self.bin.dir.clone();
    let exe_path = self.bin.path.clone();
    let lib_path = self.bin.lib_path.clone();
    let dfhooks_path = self.bin.dfhooks_path.clone();
    let patcher_dest = patcher::patcher_path(&game_dir, backend);
    let preserve_hook = self.hook_files_present() && !self.patch_backups_present();

    let need_hook = hybrid && self.hook_checksum != hook_manifest.checksum;
    let need_patcher = self.patcher_checksum != patcher_manifest.file_checksum || !patcher_dest.is_file();
    let need_dict = self.dict_v4_checksum != dict_manifest.checksum;

    let hook_binary_paths = hybrid.then(|| [lib_path.clone(), dfhooks_path.clone()]);
    let remove_stale_offsets = need_hook && hook_manifest.offsets.is_empty();
    let hook_downloads = if need_hook {
      match self.hook_download_pairs(&hook_manifest) {
        Ok(pairs) => Some(pairs),
        Err(err) => {
          error!(self, err.to_string());
          return;
        }
      }
    } else {
      None
    };
    let dict_downloads: Vec<(String, PathBuf)> = dict_manifest
      .resource_pairs(&game_dir)
      .into_iter()
      .map(|(url, path)| (url.to_string(), path))
      .collect();
    let stale_dicts = dict_manifest.stale_optional_dict_paths(&game_dir);
    let progress = self.report_progress(ProgressKind::Patch);

    self.loading += 1;
    self.pool.execute(
      move || {
        let data_dir = game_dir.join(PATH_DATA);
        std::fs::create_dir_all(&data_dir).with_context(|| format!("Prepare {}", data_dir.display()))?;
        let hook_resources = if let Some(downloads) = hook_downloads {
          prepare_downloads(downloads, &progress).context("Prepare Hook resources")?
        } else {
          Vec::new()
        };
        let new_patcher = if need_patcher {
          let bytes = download_resource(&patcher_manifest.url, &patcher_dest, &progress).context("Install patcher")?;
          progress(file_stage(t!("Verifying file"), &patcher_dest));
          verify_checksum(patcher_manifest.file_checksum, crc32fast::hash(&bytes))
            .with_context(|| format!("Verify downloaded patcher {}", patcher_manifest.url))?;
          Some(bytes)
        } else {
          None
        };

        let mut shared_resources = Vec::new();
        let mut patch_resources = Vec::new();
        if need_dict {
          let dictionary = prepare_downloads(dict_downloads, &progress).context("Prepare dictionary resources")?;
          progress(t!("Verifying dictionary resources…"));
          let mut crc = crc32fast::Hasher::new();
          for (_, bytes) in &dictionary {
            crc.update(bytes);
          }
          verify_checksum(dict_manifest.checksum, crc.finalize()).context("Verify dictionary resources")?;
          let (shared, patch): (Vec<_>, Vec<_>) = dictionary
            .into_iter()
            .partition(|(path, _)| path == &game_dir.join(PATH_FONT) || path == &game_dir.join(PATH_ENCODING));
          shared_resources = shared;
          patch_resources = patch;
        }

        progress(t!("Preparing to apply Patch…"));
        let hook_snapshot = preserve_hook
          .then(|| snapshot_hook(&game_dir, &lib_path, &dfhooks_path))
          .transpose()?;
        let pending = game_dir.join(PATH_PATCH_PENDING);
        let language_stripped = game_dir.join(PATH_LANGUAGE_STRIPPED);
        let untranslated_tmp = game_dir.join(PATH_DICT_UNTRANSLATED_TMP);
        let dict_path = game_dir.join(PATH_DICT);
        write_atomic(&pending, &[]).context("Mark Patch pending")?;
        remove_if_present(&language_stripped).context("Clear language-stripped marker")?;
        if let Some(bytes) = new_patcher {
          write_resource(&patcher_dest, &bytes, &progress).context("Install patcher")?;
          patcher::verify_patcher_present(&patcher_dest).context("Install patcher")?;
          if backend == PatcherBackend::Cli {
            patcher::ensure_executable_permissions(&patcher_dest)
              .with_context(|| format!("Set executable permissions on {}", patcher_dest.display()))
              .map_err(|err| {
                if !patcher_dest.is_file() {
                  err.context(patcher::PatcherMissingError {
                    path: patcher_dest.clone(),
                  })
                } else {
                  err
                }
              })
              .context("Install patcher")?;
          }
        }
        if need_dict {
          for (path, bytes) in &patch_resources {
            write_resource(path, bytes, &progress).context("Install dictionary resources")?;
          }
        }

        let apply = || -> Result<()> {
          if dict_manifest.hardcoded_csv.is_none() {
            progress(t!("Checking the executable backup…"));
          }
          if dict_manifest.hardcoded_csv.is_none()
            && DfBinary::needs_executable_restore(&exe_path)
              .with_context(|| format!("Check executable backup for {}", exe_path.display()))?
          {
            progress(file_stage(t!("Restoring original executable"), &exe_path));
            patcher::restore_executable(backend, &patcher_dest, &exe_path)
              .with_context(|| format!("Restore original executable {}", exe_path.display()))?;
          }

          progress(t!("Restoring original external files…"));
          patcher::restore_external_files(backend, &patcher_dest, &game_dir)
            .with_context(|| format!("Restore external files in {}", game_dir.display()))?;

          remove_if_present(&untranslated_tmp).context("Clear temporary untranslated dictionary")?;
          if dict_manifest.hardcoded_csv.is_some() {
            let dictionary = game_dir.join(PATH_HARDCODED_DICT);
            progress(file_stage(t!("Patching executable"), &exe_path));
            patcher::patch_executable(
              backend,
              &patcher_dest,
              &exe_path,
              &dictionary,
              hybrid.then_some(untranslated_tmp.as_path()),
            )
            .with_context(|| format!("Patch {} using {}", exe_path.display(), dictionary.display()))?;
            if hybrid {
              let untranslated_bytes = read_optional_bytes(&untranslated_tmp)?;
              write_atomic(&dict_path, &untranslated_bytes)
                .with_context(|| format!("Write {}", dict_path.display()))?;
              remove_if_present(&untranslated_tmp).context("Clean up temporary untranslated dictionary")?;
            }
          } else if hybrid {
            write_atomic(&dict_path, &[]).with_context(|| format!("Write empty {}", dict_path.display()))?;
          }

          let objects = dict_manifest
            .objects_csv
            .as_ref()
            .map(|_| game_dir.join(PATH_OBJECTS_DICT));
          let lua = dict_manifest
            .lua_csv
            .as_ref()
            .map(|_| game_dir.join(PATH_LUA_DICT));
          let text_set = dict_manifest
            .text_set_csv
            .as_ref()
            .map(|_| game_dir.join(PATH_TEXT_SET_DICT));
          let strip_language_diacritics = dict_manifest.strip_language_diacritics();
          if objects.is_some() || lua.is_some() || text_set.is_some() || strip_language_diacritics {
            progress(t!("Translating external files…"));
          }
          patcher::translate_external_files(
            backend,
            &patcher_dest,
            &game_dir,
            objects.as_deref(),
            lua.as_deref(),
            text_set.as_deref(),
            strip_language_diacritics,
          )
          .with_context(|| format!("Translate external files in {}", game_dir.display()))?;
          if strip_language_diacritics {
            write_atomic(&language_stripped, &[]).context("Mark language diacritics stripped")?;
          }

          for stale in &stale_dicts {
            remove_if_present(stale).context("Remove stale dictionary")?;
          }
          for (path, bytes) in &shared_resources {
            write_resource(path, bytes, &progress).context("Install font or encoding")?;
          }
          if hybrid {
            if !hook_resources.is_empty() {
              progress(t!("Installing Hook files…"));
              for (path, bytes) in &hook_resources {
                write_resource(path, bytes, &progress)?;
              }
              if remove_stale_offsets {
                remove_if_present(&game_dir.join(PATH_OFFSETS))?;
              }
            }
            if let Some(paths) = &hook_binary_paths {
              verify_hook_files_present(paths)?;
            }
          } else {
            progress(t!("Finishing Patch installation…"));
            remove_hook_specific_files(&game_dir, &lib_path, &dfhooks_path).context("Remove Hook files")?;
          }
          remove_if_present(&pending)
        };
        match (apply(), hook_snapshot) {
          (Err(err), Some(snapshot)) => {
            let _ = remove_if_present(&untranslated_tmp);
            progress(t!("Restoring the previous Hook…"));
            let patch_id = DfBinary::patch_id_path_for(&exe_path);
            let cleanup = match (patch_id.is_file(), has_external_backups(&game_dir)) {
              (true, _) | (false, Ok(true)) => patcher::clean(backend, &patcher_dest, &game_dir),
              (false, Ok(false)) => Ok(()),
              (false, Err(scan_err)) => Err(scan_err),
            }
            .and_then(|()| remove_if_present(&language_stripped));
            let restored = restore_hook(snapshot);
            match (cleanup, restored) {
              (Ok(()), Ok(())) => Err(err.context("Patch failed; restored the previous Hook")),
              (cleanup, restored) => {
                let details = cleanup
                  .err()
                  .into_iter()
                  .chain(restored.err())
                  .map(|error| format!("{error:#}"))
                  .collect::<Vec<_>>()
                  .join("; ");
                Err(err.context(format!("Unable to fully restore the previous Hook: {details}")))
              }
            }
          }
          (Err(err), None) => {
            let _ = remove_if_present(&untranslated_tmp);
            Err(err)
          }
          (result, _) => result,
        }
      },
      Message::PatchUpdated,
    );
  }

  pub fn recover_stale_executable_backup(&mut self) {
    if !self.bin.valid {
      return;
    }

    let exe_path = self.bin.path.clone();
    let game_dir = self.bin.dir.clone();
    let preferred_backend = self.patcher_backend;
    self.loading += 1;
    self.pool.execute(
      move || {
        let result = recover_stale_backup_and_clean_external(&exe_path, &game_dir, preferred_backend);
        (exe_path, result)
      },
      Message::StaleBackupRecovered,
    );
  }

  pub fn delete_localization_files(&mut self) {
    if !self.bin.valid {
      return;
    }

    let exe_path = self.bin.path.clone();
    let game_dir = self.bin.dir.clone();
    let lib_path = self.bin.lib_path.clone();
    let preferred_backend = self.patcher_backend;

    self.loading += 1;
    self.pool.execute(
      move || {
        let result = (|| {
          clean_patch_artifacts(&exe_path, &game_dir, preferred_backend)?;
          let font_path = game_dir.join(PATH_FONT);
          std::fs::write(&font_path, ORIGINAL_FONT).with_context(|| format!("Restore {}", font_path.display()))?;
          remove_if_present(&lib_path)?;
          let data_dir = game_dir.join(PATH_DATA);
          match std::fs::remove_dir_all(&data_dir) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            result => result.with_context(|| format!("Remove {}", data_dir.display()))?,
          }
          Ok(())
        })();
        (exe_path, result)
      },
      Message::LocalizationDeleted,
    );
  }

  fn hook_download_pairs(&self, hook_manifest: &crate::hook_metadata::Manifest) -> Result<Vec<(String, PathBuf)>> {
    let mut downloads = vec![(hook_manifest.lib.clone(), self.bin.lib_path.clone())];
    if !hook_manifest.offsets.is_empty() {
      downloads.push((hook_manifest.offsets.clone(), self.bin.dir.join(PATH_OFFSETS)));
    }
    let config_path = self.bin.dir.join(PATH_CONFIG);
    if check_hook_file(&config_path)? == HookFileStatus::Missing {
      downloads.push((String::from(URL_HOOK_CONFIG), config_path));
    }
    if check_hook_file(&self.bin.dfhooks_path)? == HookFileStatus::Missing {
      let dfhooks_url = self
        .hook_metadata
        .dfhooks_url(self.bin.os.into())
        .context("Missing dfhooks_latest manifest")?;
      downloads.push((dfhooks_url.to_string(), self.bin.dfhooks_path.clone()));
    }
    Ok(downloads)
  }

  pub fn local_hook_checksum(&self) -> Result<u32> {
    if check_hook_file(&self.bin.dir.join(PATH_CONFIG))? != HookFileStatus::Ready
      || check_hook_file(&self.bin.dfhooks_path)? != HookFileStatus::Ready
    {
      return Ok(0);
    }
    let mut files = vec![self.bin.lib_path.clone()];
    if !self.hook_metadata.is_fallback() {
      files.push(self.bin.dir.join(PATH_OFFSETS));
    }
    checksum_for_files(files)
  }

  pub fn local_dict_checksum(&self) -> Result<u32> {
    checksum_for_files(vec![
      self.bin.dir.join(PATH_DICT),
      self.bin.dir.join(PATH_FONT),
      self.bin.dir.join(PATH_ENCODING),
    ])
  }

  pub fn local_patcher_checksum(&self) -> Result<u32> {
    if !self.bin.valid {
      return Ok(0);
    }
    let path = patcher::patcher_path(&self.bin.dir, self.patcher_backend);
    let Ok(bytes) = std::fs::read(path) else {
      return Ok(0);
    };
    Ok(crc32fast::hash(&bytes))
  }

  pub fn local_dict_v4_checksum(&self) -> Result<u32> {
    if !self.bin.valid {
      return Ok(0);
    }
    self.dict_v4_metadata.manifest.local_checksum(&self.bin.dir)
  }

  pub fn remove_old_data(&self) {
    let _ = std::fs::remove_file(self.bin.dir.join("dfint_launcher.exe"));
    let _ = std::fs::remove_dir_all(self.bin.dir.join("dfint_data"));
  }
}

fn locale_candidates(locale: &str) -> Vec<String> {
  let normalized = locale.trim().replace('_', "-");
  if normalized.is_empty() {
    return vec!["en".to_owned()];
  }
  let mut candidates = vec![normalized.clone()];
  if let Some((primary, _)) = normalized.split_once('-')
    && !primary.is_empty()
  {
    candidates.push(primary.to_owned());
  }
  candidates
}

#[derive(Debug)]
struct HookMissingError {
  path: PathBuf,
}

impl std::fmt::Display for HookMissingError {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    write!(f, "Hook file is missing or unreadable: {}", self.path.display())
  }
}

impl std::error::Error for HookMissingError {}

fn verify_hook_files_present(paths: &[PathBuf]) -> Result<()> {
  for path in paths {
    if !path.is_file() {
      return Err(anyhow::Error::new(HookMissingError { path: path.clone() }));
    }
    if let Err(err) = std::fs::File::open(path) {
      let blocked = matches!(
        err.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
      ) || matches!(err.raw_os_error(), Some(225 | 226));
      if blocked {
        return Err(anyhow::Error::new(err).context(HookMissingError { path: path.clone() }));
      }
      return Err(err.into());
    }
  }
  Ok(())
}

fn hook_missing_error_message(error: &anyhow::Error) -> Option<String> {
  error.is::<HookMissingError>().then(|| {
    t!(
      "Hook file was removed or blocked after download (possibly by antivirus). Add the game folder to antivirus exclusions and try again."
    )
  })
}

fn is_patcher_missing_or_blocked(error: &anyhow::Error) -> bool {
  if error.is::<patcher::PatcherMissingError>() {
    return true;
  }

  error.is::<patcher::PatcherStartError>()
    && error.chain().any(|cause| {
      cause
        .downcast_ref::<std::io::Error>()
        .is_some_and(|io_err| {
          matches!(
            io_err.kind(),
            std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied
          ) || matches!(io_err.raw_os_error(), Some(225 | 226))
        })
    })
}

fn format_patch_error(backend: PatcherBackend, error: &anyhow::Error) -> (String, String) {
  let backend_label = match backend {
    PatcherBackend::Cli => t!("CLI"),
    PatcherBackend::Library => t!("Library"),
  };
  let details = format!("{backend_label}: {error:#}");
  let display = if is_patcher_missing_or_blocked(error) {
    let hint = t!(
      "Patcher file was removed or blocked after download (possibly by antivirus). Add the game folder to antivirus exclusions and try again."
    );
    format!("{hint}\n{details}")
  } else {
    details.clone()
  };
  (display, details)
}

fn file_stage(label: String, path: &Path) -> String {
  let filename = path.file_name().unwrap_or(path.as_os_str());
  format!("{label} {}", filename.to_string_lossy())
}

fn download_resource(url: &str, path: &Path, progress: &impl Fn(String)) -> Result<Vec<u8>> {
  progress(file_stage(t!("Downloading file"), path));
  download_bytes(url)
}

fn write_resource(path: &Path, bytes: &[u8], progress: &impl Fn(String)) -> Result<()> {
  progress(file_stage(t!("Writing file"), path));
  write_atomic(path, bytes)
}

fn install_downloads(items: Vec<(String, PathBuf)>, progress: &impl Fn(String)) -> Result<()> {
  for (url, path) in items {
    let bytes = download_resource(&url, &path, progress)?;
    write_resource(&path, &bytes, progress)?;
  }
  Ok(())
}

fn prepare_downloads(items: Vec<(String, PathBuf)>, progress: &impl Fn(String)) -> Result<Vec<(PathBuf, Vec<u8>)>> {
  items
    .into_iter()
    .map(|(url, path)| {
      let bytes = download_resource(&url, &path, progress)?;
      Ok((path, bytes))
    })
    .collect()
}

struct HookFile {
  path: PathBuf,
  bytes: Option<Vec<u8>>,
}

#[derive(PartialEq, Eq)]
enum HookFileStatus {
  Ready,
  Missing,
}

fn check_hook_file(path: &Path) -> Result<HookFileStatus> {
  match std::fs::metadata(path) {
    Ok(meta) => {
      if !meta.is_file() {
        anyhow::bail!("{} is not a regular file", path.display());
      }
      std::fs::File::open(path).with_context(|| format!("Unable to read {}", path.display()))?;
      Ok(HookFileStatus::Ready)
    }
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(HookFileStatus::Missing),
    Err(err) => Err(err).with_context(|| format!("Unable to access {}", path.display())),
  }
}

fn snapshot_hook(game_dir: &Path, lib_path: &Path, dfhooks_path: &Path) -> Result<Vec<HookFile>> {
  let paths = [
    lib_path.to_path_buf(),
    dfhooks_path.to_path_buf(),
    game_dir.join(PATH_CONFIG),
    game_dir.join(PATH_OFFSETS),
    game_dir.join(PATH_DICT),
    game_dir.join(PATH_FONT),
    game_dir.join(PATH_ENCODING),
  ];
  paths
    .into_iter()
    .map(|path| {
      let bytes = match std::fs::read(&path) {
        Ok(bytes) => Some(bytes),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
        Err(err) => return Err(err).with_context(|| format!("Read {}", path.display())),
      };
      Ok(HookFile { path, bytes })
    })
    .collect()
}

fn restore_hook(snapshot: Vec<HookFile>) -> Result<()> {
  let mut first_error = None;
  for file in snapshot {
    let restored = match file.bytes {
      Some(bytes) => write_atomic(&file.path, &bytes),
      None => remove_if_present(&file.path),
    };
    if let Err(err) = restored {
      first_error.get_or_insert(err);
    }
  }
  first_error.map_or(Ok(()), Err)
}

/// Reads `path`, returning empty bytes when the patcher omits an empty untranslated report.
fn read_optional_bytes(path: &Path) -> Result<Vec<u8>> {
  match std::fs::read(path) {
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
    result => result.with_context(|| format!("Read untranslated dictionary {}", path.display())),
  }
}

fn remove_if_present(path: &Path) -> Result<()> {
  match std::fs::remove_file(path) {
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
    result => result.with_context(|| format!("Remove {}", path.display())),
  }
}

fn remove_hook_specific_files(game_dir: &Path, lib_path: &Path, dfhooks_path: &Path) -> Result<()> {
  remove_if_present(lib_path)?;
  remove_if_present(dfhooks_path)?;
  for name in [PATH_CONFIG, PATH_OFFSETS, PATH_DICT] {
    remove_if_present(&game_dir.join(name))?;
  }
  Ok(())
}

fn remove_patch_specific_files(game_dir: &Path) -> Result<()> {
  for rel in [
    PATH_PATCHER_CLI,
    PATH_PATCHER_LIB,
    PATH_HARDCODED_DICT,
    PATH_OBJECTS_DICT,
    PATH_LUA_DICT,
    PATH_TEXT_SET_DICT,
    PATH_DICT_UNTRANSLATED_TMP,
    PATH_PATCHER_LOG,
    PATH_PATCH_PENDING,
    PATH_LANGUAGE_STRIPPED,
  ] {
    remove_if_present(&game_dir.join(rel))?;
  }
  Ok(())
}

fn recover_stale_backup_and_clean_external(
  exe_path: &Path,
  game_dir: &Path,
  preferred_backend: PatcherBackend,
) -> Result<()> {
  DfBinary::archive_stale_executable_backup(exe_path)?;
  if has_external_backups(game_dir)? {
    patcher::clean_with_installed_patcher(game_dir, preferred_backend)?;
  }
  remove_if_present(&game_dir.join(PATH_LANGUAGE_STRIPPED))?;
  remove_if_present(&game_dir.join(PATH_PATCH_PENDING))
}

fn clean_patch_artifacts(exe_path: &Path, game_dir: &Path, preferred_backend: PatcherBackend) -> Result<()> {
  DfBinary::archive_stale_executable_backup(exe_path)?;
  let patch_id = DfBinary::patch_id_path_for(exe_path);
  if patch_id.is_file() || has_external_backups(game_dir)? {
    patcher::clean_with_installed_patcher(game_dir, preferred_backend)?;
  }
  remove_patch_specific_files(game_dir)
}

/// Uses the same sidecar and path scope as the patcher's clean operation.
fn has_external_backups(game_dir: &Path) -> Result<bool> {
  for tree in ["data/vanilla", "data/init"] {
    let root = game_dir.join(tree);
    if dir_has_patch_identity(&root, &root, tree == "data/vanilla")? {
      return Ok(true);
    }
  }
  Ok(false)
}

fn dir_has_patch_identity(dir: &Path, root: &Path, includes_objects: bool) -> Result<bool> {
  let entries = match std::fs::read_dir(dir) {
    Ok(entries) => entries,
    Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
    Err(err) => return Err(err).with_context(|| format!("Read {}", dir.display())),
  };
  for entry in entries {
    let entry = entry.with_context(|| format!("Read entry in {}", dir.display()))?;
    let path = entry.path();
    let kind = entry
      .file_type()
      .with_context(|| format!("Inspect {}", path.display()))?;
    if let Some(target) = entry
      .file_name()
      .to_str()
      .and_then(|name| name.strip_suffix(".bak.patch-id"))
    {
      let target = target.to_ascii_lowercase();
      if target.ends_with(".lua") && target != "language.lua" {
        return Ok(true);
      }
      if includes_objects && target.ends_with(".txt") {
        let mut parts = path
          .strip_prefix(root)
          .expect("walk stays under root")
          .iter();
        if parts
          .next()
          .and_then(|part| part.to_str())
          .is_some_and(|name| name.starts_with("vanilla_"))
          && parts.next().is_some_and(|part| part == "objects")
          && parts.next().is_some()
        {
          return Ok(true);
        }
      }
    }
    if kind.is_dir() && dir_has_patch_identity(&path, root, includes_objects)? {
      return Ok(true);
    }
  }
  Ok(false)
}

#[cfg(test)]
mod tests {
  use super::*;

  #[test]
  fn progress_is_visible_until_its_worker_finishes() {
    let game = tempfile::tempdir().unwrap();
    let exe = game.path().join("dwarfort");
    std::fs::write(&exe, b"game executable").unwrap();
    let mut app = App {
      bin: DfBinary::new(exe),
      state: State::Idle,
      mode: TranslationMode::Hook,
      loading: 2,
      ..App::default()
    };
    let hook = app.report_progress(ProgressKind::Hook);
    let dictionary = app.report_progress(ProgressKind::Dictionary);
    hook("Loading dfhooks.so".into());
    dictionary("Loading dictionary.csv".into());

    let ctx = egui::Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(720., 500.));
    let mut output = ctx.run_ui(
      egui::RawInput {
        screen_rect: Some(screen),
        ..Default::default()
      },
      |ui| eframe::App::ui(&mut app, ui, &mut frame),
    );
    output.textures_delta.clear();
    for label in ["Loading dfhooks.so", "Loading dictionary.csv"] {
      assert!(output.shapes.iter().any(|clipped| {
        matches!(&clipped.shape, egui::Shape::Text(text)
          if text.galley.job.text == label && clipped.clip_rect.intersects(text.visual_bounding_rect()))
      }));
    }

    let sender = app.pool.sender();
    sender.send(Message::HookUpdated(Ok(()))).unwrap();
    app.update_state();
    assert!(!app.progress.contains_key(&ProgressKind::Hook));
    assert_eq!(app.progress[&ProgressKind::Dictionary], "Loading dictionary.csv");
    sender.send(Message::DictUpdated(Ok(()))).unwrap();
    app.update_state();
    assert_eq!(app.loading, 0);
    assert!(app.progress.is_empty());
  }

  #[test]
  fn plain_backup_does_not_require_a_patcher() {
    let game = tempfile::tempdir().unwrap();
    let init = game.path().join("data/init");
    std::fs::create_dir_all(&init).unwrap();
    std::fs::write(init.join("local.lua.bak"), b"user backup").unwrap();
    std::fs::write(init.join("language.lua.bak.patch-id"), b"unmanaged file").unwrap();
    std::fs::write(init.join("local.txt.bak.patch-id"), b"unmanaged file").unwrap();
    assert!(!has_external_backups(game.path()).unwrap());

    std::fs::write(init.join("local.lua.bak.patch-id"), []).unwrap();
    assert!(has_external_backups(game.path()).unwrap());
  }

  #[test]
  fn external_only_patch_requires_the_original_executable() {
    use sha2::{Digest, Sha256};

    let game = tempfile::tempdir().unwrap();
    let exe = game.path().join("dwarfort");
    std::fs::write(&exe, b"patched").unwrap();
    std::fs::write(DfBinary::backup_path_for(&exe), b"original").unwrap();
    let identity = [
      Sha256::digest(b"original"),
      Sha256::digest(b"original"),
      Sha256::digest(b"patched"),
    ]
    .concat();
    std::fs::write(DfBinary::patch_id_path_for(&exe), identity).unwrap();

    let mut app = App {
      bin: DfBinary::new(exe.clone()),
      ..App::default()
    };
    app.dict_v4_metadata.manifest.checksum = 42;
    assert!(!app.compute_patch_applied());
    std::fs::write(exe, b"original").unwrap();
    assert!(app.compute_patch_applied());
  }

  #[test]
  fn hardcoded_patch_requires_a_verified_patched_executable() {
    use sha2::{Digest, Sha256};

    let game = tempfile::tempdir().unwrap();
    let exe = game.path().join("dwarfort");
    std::fs::write(&exe, b"patched").unwrap();
    std::fs::write(DfBinary::backup_path_for(&exe), b"original").unwrap();
    let identity = [
      Sha256::digest(b"original"),
      Sha256::digest(b"original"),
      Sha256::digest(b"patched"),
    ]
    .concat();
    std::fs::write(DfBinary::patch_id_path_for(&exe), identity).unwrap();

    let mut app = App {
      bin: DfBinary::new(exe.clone()),
      ..App::default()
    };
    app.dict_v4_metadata.manifest.checksum = 42;
    app.dict_v4_metadata.manifest.hardcoded_csv = Some("/h.csv".into());
    assert!(app.compute_patch_applied());

    // Simulate a game repair restoring the original executable while backups remain.
    std::fs::write(&exe, b"original").unwrap();
    assert!(!app.compute_patch_applied());

    // Simulate a game update replacing the executable with a different build.
    std::fs::write(&exe, b"new build").unwrap();
    assert!(!app.compute_patch_applied());
  }

  #[test]
  fn empty_hardcoded_patch_accepts_unmodified_executable() {
    use sha2::{Digest, Sha256};

    let game = tempfile::tempdir().unwrap();
    let exe = game.path().join("dwarfort");
    std::fs::write(&exe, b"original").unwrap();
    std::fs::create_dir_all(game.path().join(PATH_DATA)).unwrap();
    std::fs::write(game.path().join(PATH_HARDCODED_DICT), b"").unwrap();

    let mut app = App {
      bin: DfBinary::new(exe.clone()),
      ..App::default()
    };
    app.dict_v4_metadata.manifest.checksum = 42;
    app.dict_v4_metadata.manifest.hardcoded_csv = Some("/en.csv".into());
    assert!(app.compute_patch_applied());

    // If an older executable patch is still applied, empty hardcoded.csv still requires restoring it.
    std::fs::write(&exe, b"patched").unwrap();
    std::fs::write(DfBinary::backup_path_for(&exe), b"original").unwrap();
    let identity = [
      Sha256::digest(b"original"),
      Sha256::digest(b"original"),
      Sha256::digest(b"patched"),
    ]
    .concat();
    std::fs::write(DfBinary::patch_id_path_for(&exe), identity).unwrap();
    assert!(!app.compute_patch_applied());
  }

  #[test]
  fn incomplete_patch_stays_retryable_after_startup() {
    let game = tempfile::tempdir().unwrap();
    let exe = game.path().join("dwarfort");
    std::fs::write(&exe, b"game executable").unwrap();
    std::fs::create_dir_all(game.path().join(PATH_DATA)).unwrap();
    let pending = game.path().join(PATH_PATCH_PENDING);
    std::fs::write(&pending, []).unwrap();

    let mut app = App {
      bin: DfBinary::new(exe),
      ..App::default()
    };
    app.dict_v4_metadata.manifest.checksum = 42;
    assert!(!app.compute_patch_applied());
    std::fs::remove_file(pending).unwrap();
    assert!(app.compute_patch_applied());
  }

  #[test]
  fn cached_metadata_does_not_discard_saved_language() {
    use crate::dict_v4_metadata::Manifest as V4Manifest;

    let english = V4Manifest {
      language: "English".into(),
      code: Some("en".into()),
      checksum: 1,
      ..Default::default()
    };
    let french = V4Manifest {
      language: "French".into(),
      code: Some("fr".into()),
      checksum: 2,
      ..Default::default()
    };

    let mut app = App {
      mode: TranslationMode::Patch,
      pending_saved_language: Some("French".into()),
      selected_language: "French".into(),
      ..App::default()
    };
    app.dict_v4_metadata.vec_manifests = vec![english.clone()];
    app.sync_selected_language();
    assert_eq!(app.pending_saved_language.as_deref(), Some("French"));

    // Live Hook metadata arriving while in Patch mode must not consume the saved preference.
    app.dict_metadata_live = true;
    app.sync_selected_language();
    assert_eq!(app.pending_saved_language.as_deref(), Some("French"));

    // Live Patch metadata containing French restores it and clears the pending preference.
    app.dict_v4_metadata.vec_manifests = vec![english.clone(), french];
    app.dict_v4_metadata_live = true;
    app.sync_selected_language();
    assert_eq!(app.selected_language, "French");
    assert_eq!(app.dict_v4_metadata.manifest.language, "French");
    assert_eq!(app.pending_saved_language, None);

    // Live metadata genuinely missing the saved language clears the pending preference.
    app.pending_saved_language = Some("Missing".into());
    app.dict_v4_metadata.vec_manifests = vec![english];
    app.sync_selected_language();
    assert_eq!(app.pending_saved_language, None);
    assert_ne!(app.selected_language, "Missing");
  }

  #[test]
  fn system_locale_lookup_prefers_full_tag_before_primary_subtag() {
    use crate::dict_v4_metadata::Manifest as V4Manifest;

    let mut app = App {
      mode: TranslationMode::Patch,
      ..App::default()
    };
    app.dict_v4_metadata.vec_manifests = vec![
      V4Manifest {
        language: "English".into(),
        code: Some("en".into()),
        checksum: 1,
        ..Default::default()
      },
      V4Manifest {
        language: "Português (Brasil)".into(),
        code: Some("pt-BR".into()),
        checksum: 2,
        ..Default::default()
      },
    ];

    assert_eq!(app.pick_system_language("pt-BR").as_deref(), Some("Português (Brasil)"));
    assert_eq!(app.pick_system_language("en-US").as_deref(), Some("English"));
    assert_eq!(app.pick_system_language("fr-FR"), None);

    app.mode = TranslationMode::Hybrid;
    assert_eq!(app.active_catalog_supports("Português (Brasil)"), (true, true, false));
    assert_eq!(app.pick_system_language("pt-BR").as_deref(), Some("Português (Brasil)"));
    assert_eq!(app.pick_system_language("en-US").as_deref(), Some("English"));
    assert_eq!(app.pick_system_language("fr-FR"), None);
  }

  #[test]
  fn read_optional_bytes_returns_empty_when_missing() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing.csv");
    assert!(read_optional_bytes(&missing).unwrap().is_empty());

    let present = dir.path().join("present.csv");
    std::fs::write(&present, b"orig,trans\n").unwrap();
    assert_eq!(read_optional_bytes(&present).unwrap(), b"orig,trans\n");
  }

  #[test]
  fn remove_patch_specific_files_removes_untranslated_tmp() {
    let game = tempfile::tempdir().unwrap();
    let tmp_dict = game.path().join(PATH_DICT_UNTRANSLATED_TMP);
    std::fs::create_dir_all(tmp_dict.parent().unwrap()).unwrap();
    std::fs::write(&tmp_dict, b"orig,trans\n").unwrap();

    remove_patch_specific_files(game.path()).unwrap();
    assert!(!tmp_dict.exists());
  }

  #[test]
  fn clean_patch_artifacts_checks_external_backups_on_disk() {
    let game = tempfile::tempdir().unwrap();
    let exe = game.path().join("dwarfort");
    clean_patch_artifacts(&exe, game.path(), PatcherBackend::Cli).unwrap();

    let init = game.path().join("data/init");
    std::fs::create_dir_all(&init).unwrap();
    std::fs::write(init.join("local.lua.bak.patch-id"), []).unwrap();
    let error = clean_patch_artifacts(&exe, game.path(), PatcherBackend::Cli).unwrap_err();
    assert!(format!("{error:#}").contains("no patcher was found"));
  }

  #[cfg(unix)]
  #[test]
  fn unreadable_backup_tree_fails_instead_of_skipping_cleanup() {
    use std::os::unix::fs::PermissionsExt;

    let game = tempfile::tempdir().unwrap();
    let init = game.path().join("data/init");
    std::fs::create_dir_all(&init).unwrap();
    std::fs::write(init.join("local.lua.bak.patch-id"), []).unwrap();
    let patcher = game.path().join(PATH_PATCHER_CLI);
    std::fs::create_dir_all(patcher.parent().unwrap()).unwrap();
    std::fs::write(&patcher, b"patcher").unwrap();

    std::fs::set_permissions(&init, std::fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable = std::fs::read_dir(&init).is_err();
    let scan_result = has_external_backups(game.path());
    let clean_result = clean_patch_artifacts(&game.path().join("dwarfort"), game.path(), PatcherBackend::Cli);
    std::fs::set_permissions(&init, std::fs::Permissions::from_mode(0o755)).unwrap();

    if unreadable {
      assert!(scan_result.is_err());
      assert!(clean_result.is_err());
      assert!(patcher.is_file());
    }
  }

  #[test]
  fn stale_executable_backup_archive_unblocks_cleanup_without_touching_live_exe() {
    use sha2::{Digest, Sha256};

    let game = tempfile::tempdir().unwrap();
    let exe = game.path().join("dwarfort");
    std::fs::write(&exe, b"updated build").unwrap();
    std::fs::write(DfBinary::backup_path_for(&exe), b"old original").unwrap();
    let identity = [
      Sha256::digest(b"old original"),
      Sha256::digest(b"old original"),
      Sha256::digest(b"old patched"),
    ]
    .concat();
    std::fs::write(DfBinary::patch_id_path_for(&exe), identity).unwrap();
    std::fs::create_dir_all(game.path().join(PATH_DATA)).unwrap();
    let pending = game.path().join(PATH_PATCH_PENDING);
    std::fs::write(&pending, []).unwrap();

    // Without external backups, recovery archives the stale executable backup and clears pending.
    recover_stale_backup_and_clean_external(&exe, game.path(), PatcherBackend::Cli).unwrap();
    assert_eq!(std::fs::read(&exe).unwrap(), b"updated build");
    assert!(!DfBinary::backup_path_for(&exe).exists());
    assert!(!DfBinary::patch_id_path_for(&exe).exists());
    assert!(!pending.exists());

    // When external backups exist too, cleanup continues to the installed patcher after archiving.
    let init = game.path().join("data/init");
    std::fs::create_dir_all(&init).unwrap();
    std::fs::write(init.join("local.lua.bak.patch-id"), []).unwrap();
    let error = clean_patch_artifacts(&exe, game.path(), PatcherBackend::Cli).unwrap_err();
    assert!(format!("{error:#}").contains("no patcher was found"));
  }

  #[test]
  fn format_patch_error_explains_missing_or_blocked_patcher() {
    let game = tempfile::tempdir().unwrap();
    let expected_hint = t!(
      "Patcher file was removed or blocked after download (possibly by antivirus). Add the game folder to antivirus exclusions and try again."
    );

    for backend in [PatcherBackend::Cli, PatcherBackend::Library] {
      let missing = patcher::patcher_path(game.path(), backend);
      let err = patcher::clean(backend, &missing, game.path()).unwrap_err();
      let (display, log) = format_patch_error(backend, &err);
      assert!(display.contains(&expected_hint), "display was: {display}");
      assert!(log.contains("Patcher file is missing"), "log was: {log}");
    }

    let blocked_err = anyhow::Error::new(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "blocked"))
      .context("Failed to execute patcher CLI")
      .context(patcher::PatcherStartError);
    let (display, _) = format_patch_error(PatcherBackend::Cli, &blocked_err);
    assert!(display.contains(&expected_hint));

    let ordinary_err = anyhow::anyhow!("Patcher CLI failed (exit status: 1)");
    let (display, log) = format_patch_error(PatcherBackend::Cli, &ordinary_err);
    assert!(!display.contains(&expected_hint));
    assert_eq!(display, log);

    let write_err = anyhow::Error::new(std::io::Error::new(std::io::ErrorKind::StorageFull, "no space left"))
      .context("Write dfint-data/df_translation_cli")
      .context("Install patcher");
    let (display, log) = format_patch_error(PatcherBackend::Cli, &write_err);
    assert!(!display.contains(&expected_hint));
    assert_eq!(display, log);
  }

  #[test]
  fn verify_hook_files_present_detects_missing_or_blocked_files() {
    let game = tempfile::tempdir().unwrap();
    let lib = game.path().join("libdfint_hook.so");
    let dfhooks = game.path().join("dfhooks.so");
    std::fs::write(&lib, b"hook lib").unwrap();
    std::fs::write(&dfhooks, b"dfhooks").unwrap();

    verify_hook_files_present(&[lib.clone(), dfhooks.clone()]).unwrap();

    std::fs::remove_file(&dfhooks).unwrap();
    let missing_err = verify_hook_files_present(&[lib.clone(), dfhooks.clone()]).unwrap_err();
    assert!(missing_err.is::<HookMissingError>());
    assert!(hook_missing_error_message(&missing_err).is_some());

    #[cfg(unix)]
    {
      use std::os::unix::fs::PermissionsExt;
      std::fs::write(&dfhooks, b"dfhooks").unwrap();
      std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o000)).unwrap();
      if std::fs::File::open(&lib).is_err() {
        let blocked_err = verify_hook_files_present(&[lib.clone(), dfhooks.clone()]).unwrap_err();
        assert!(blocked_err.is::<HookMissingError>());
        assert!(hook_missing_error_message(&blocked_err).is_some());
      }
      let _ = std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o644));
    }

    let other_err = anyhow::anyhow!("network error");
    assert!(hook_missing_error_message(&other_err).is_none());
  }

  #[test]
  fn non_cp437_encoding_requires_external_backups_or_stripped_marker_without_external_csvs() {
    let game = tempfile::tempdir().unwrap();
    let exe = game.path().join("dwarfort");
    std::fs::write(&exe, b"original").unwrap();

    let mut app = App {
      bin: DfBinary::new(exe),
      ..App::default()
    };
    app.dict_v4_metadata.manifest.checksum = 42;
    app.dict_v4_metadata.manifest.encoding = "/update-data/store/encodings/cp866.toml".into();

    assert!(!app.compute_patch_applied());

    app.external_backups_present = true;
    assert!(app.compute_patch_applied());

    app.external_backups_present = false;
    let stripped = game.path().join(PATH_LANGUAGE_STRIPPED);
    std::fs::create_dir_all(stripped.parent().unwrap()).unwrap();
    std::fs::write(&stripped, b"").unwrap();
    assert!(app.compute_patch_applied());

    let pending = game.path().join(PATH_PATCH_PENDING);
    std::fs::write(&pending, b"").unwrap();
    assert!(!app.compute_patch_applied());

    std::fs::remove_file(&pending).unwrap();
    std::fs::remove_file(&stripped).unwrap();
    app.dict_v4_metadata.manifest.encoding = "/update-data/store/encodings/cp437.toml".into();
    assert!(app.compute_patch_applied());
  }

  #[test]
  fn snapshot_and_remove_hook_files_cover_both_runtime_libraries() {
    let game = tempfile::tempdir().unwrap();
    let lib = game.path().join("dfint_hook.dll");
    let dfhooks = game.path().join("dfhooks.dll");
    std::fs::write(&lib, b"hook").unwrap();
    std::fs::write(&dfhooks, b"dfhooks").unwrap();

    let snapshot = snapshot_hook(game.path(), &lib, &dfhooks).unwrap();
    remove_hook_specific_files(game.path(), &lib, &dfhooks).unwrap();
    assert!(!lib.exists());
    assert!(!dfhooks.exists());

    restore_hook(snapshot).unwrap();
    assert_eq!(std::fs::read(&lib).unwrap(), b"hook");
    assert_eq!(std::fs::read(&dfhooks).unwrap(), b"dfhooks");
  }

  #[test]
  fn stale_cleanup_pending_persists_across_df_binary_rebuild_until_retry_succeeds() {
    use sha2::{Digest, Sha256};

    let game = tempfile::tempdir().unwrap();
    let exe = game.path().join("dwarfort");
    std::fs::write(&exe, b"updated build").unwrap();
    std::fs::write(DfBinary::backup_path_for(&exe), b"old original").unwrap();
    let identity = [
      Sha256::digest(b"old original"),
      Sha256::digest(b"old original"),
      Sha256::digest(b"old patched"),
    ]
    .concat();
    std::fs::write(DfBinary::patch_id_path_for(&exe), identity).unwrap();
    let init = game.path().join("data/init");
    std::fs::create_dir_all(&init).unwrap();
    std::fs::write(init.join("local.lua.bak.patch-id"), []).unwrap();

    // First attempt archives the executable backup pair, then fails because no patcher is installed.
    let err = recover_stale_backup_and_clean_external(&exe, game.path(), PatcherBackend::Cli).unwrap_err();
    assert!(!DfBinary::backup_path_for(&exe).exists());
    assert!(!DfBinary::patch_id_path_for(&exe).exists());

    let mut app = App {
      bin: DfBinary::new(exe.clone()),
      loading: 1,
      ..Default::default()
    };
    assert!(!app.bin.stale_executable_backup);
    app
      .pool
      .sender()
      .send(Message::StaleBackupRecovered((exe.clone(), Err(err))))
      .unwrap();
    app.update_state();

    assert!(app.has_stale_cleanup_pending());
    assert_eq!(app.loading, 0);

    // Switching to another executable hides the retry action while keeping the first executable pending.
    let other_game = tempfile::tempdir().unwrap();
    let other_exe = other_game.path().join("dwarfort");
    std::fs::write(&other_exe, b"other build").unwrap();
    app.bin = DfBinary::new(other_exe);
    assert!(!app.has_stale_cleanup_pending());

    app.bin = DfBinary::new(exe.clone());
    assert!(app.has_stale_cleanup_pending());

    // Retry skips already-archived executable backup and succeeds once external backups are gone.
    std::fs::remove_file(init.join("local.lua.bak.patch-id")).unwrap();
    let retry_result = recover_stale_backup_and_clean_external(&exe, game.path(), PatcherBackend::Cli);
    assert!(retry_result.is_ok());

    app.loading = 1;
    app
      .pool
      .sender()
      .send(Message::StaleBackupRecovered((exe, retry_result)))
      .unwrap();
    app.update_state();
    assert!(!app.has_stale_cleanup_pending());
  }

  #[test]
  fn hook_downloads_only_missing_config_and_dfhooks_and_excludes_them_from_checksum() {
    use crate::df_binary::OS;
    use crate::hook_metadata::{DfhooksLatestEntry, DfhooksLatestManifests, Manifest as HookManifest};

    let game = tempfile::tempdir().unwrap();
    let exe = game.path().join("dwarfort");
    std::fs::write(&exe, b"elf").unwrap();
    let mut bin = DfBinary::new(exe);
    bin.os = OS::Linux;
    bin.lib_path = game.path().join("libdfhooks_dfint.so");
    bin.dfhooks_path = game.path().join("libdfhooks.so");

    let manifest = HookManifest {
      df: 42,
      checksum: 1,
      lib: String::from("/update-data/store/libs/hook/0.4.1/hook_0.4.1.so"),
      offsets: String::from("/update-data/store/offsets/53.18_steam_linux64.toml"),
    };
    let app = App {
      bin,
      hook_metadata: HookMetadata {
        manifest: manifest.clone(),
        vec_manifests: vec![manifest.clone()],
        latest_manifests: None,
        dfhooks_latest_manifests: Some(DfhooksLatestManifests {
          win64: DfhooksLatestEntry::default(),
          linux64: DfhooksLatestEntry {
            checksum: 9,
            dfhooks: String::from("/update-data/store/libs/dfhooks/2026-05-22/libdfhooks.so"),
          },
        }),
      },
      ..Default::default()
    };

    // Missing config.toml and dfhooks: both are queued for download and local checksum reports incomplete (0).
    let pairs = app.hook_download_pairs(&manifest).unwrap();
    assert_eq!(pairs.len(), 4);
    assert!(pairs.iter().any(|(u, _)| u == URL_HOOK_CONFIG));
    assert!(
      pairs
        .iter()
        .any(|(u, _)| u == "/update-data/store/libs/dfhooks/2026-05-22/libdfhooks.so")
    );
    std::fs::write(&app.bin.lib_path, b"hook-lib").unwrap();
    std::fs::create_dir_all(game.path().join(PATH_DATA)).unwrap();
    std::fs::write(game.path().join(PATH_OFFSETS), b"offsets").unwrap();
    assert_eq!(app.local_hook_checksum().unwrap(), 0);

    // Existing config.toml and dfhooks are preserved (not queued for download) and excluded from checksum.
    std::fs::write(game.path().join(PATH_CONFIG), b"custom-config").unwrap();
    assert_eq!(app.local_hook_checksum().unwrap(), 0);
    std::fs::write(&app.bin.dfhooks_path, b"custom-dfhooks").unwrap();

    let pairs_existing = app.hook_download_pairs(&manifest).unwrap();
    assert_eq!(pairs_existing.len(), 2);
    assert!(!pairs_existing.iter().any(|(u, _)| u == URL_HOOK_CONFIG));
    assert!(
      !pairs_existing
        .iter()
        .any(|(u, _)| u == "/update-data/store/libs/dfhooks/2026-05-22/libdfhooks.so")
    );

    let expected_cs = checksum_for_files(vec![app.bin.lib_path.clone(), game.path().join(PATH_OFFSETS)]).unwrap();
    assert_eq!(app.local_hook_checksum().unwrap(), expected_cs);

    // A directory at config.toml is rejected instead of overwritten.
    std::fs::remove_file(game.path().join(PATH_CONFIG)).unwrap();
    std::fs::create_dir(game.path().join(PATH_CONFIG)).unwrap();
    assert!(app.hook_download_pairs(&manifest).is_err());
    assert!(app.local_hook_checksum().is_err());
  }
}
