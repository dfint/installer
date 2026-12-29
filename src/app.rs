use eframe::egui::{
  Align, Button, CentralPanel, ComboBox, FontId, Grid, Image, Layout, Panel, Spinner, TextStyle, ThemePreference, Ui,
};
use std::{
  collections::{BTreeMap, BTreeSet},
  path::PathBuf,
};

use crate::{
  constants::*,
  df_binary::DfBinary,
  dict_metadata::DictMetadata,
  dict_v4_metadata::DictV4Metadata,
  hook_metadata::HookMetadata,
  localization::{LOCALE, t},
  logic::{Message, ProgressKind},
  patcher_metadata::PatcherMetadata,
  settings::{PatcherBackend, Settings, TranslationMode},
  thread_pool::ThreadPool,
};

#[derive(PartialEq)]
pub enum State {
  Startup,
  Loading,
  Idle,
}

#[allow(dead_code)]
pub struct App {
  pub settings: Settings,
  pub pool: ThreadPool<Message>,
  pub toast: egui_notify::Toasts,
  pub file_picker_requested: bool,
  pub opened_file: Option<PathBuf>,
  pub delete_old_data_show: bool,
  pub delete_hook_show: bool,
  pub on_start: bool,
  pub closing: bool,
  pub loading: u8,
  pub df_running: bool,
  pub selected_language: String,
  pub pending_saved_language: Option<String>,
  pub ui_locale: String,
  pub mode: TranslationMode,
  pub patcher_backend: PatcherBackend,
  pub hook_checksum: u32,
  pub dict_checksum: u32,
  pub patcher_checksum: u32,
  pub dict_v4_checksum: u32,
  pub hook_metadata_loading: bool,
  pub dict_metadata_loading: bool,
  pub patcher_metadata_loading: bool,
  pub dict_v4_metadata_loading: bool,
  pub dict_metadata_live: bool,
  pub dict_v4_metadata_live: bool,
  pub hook_metadata: HookMetadata,
  pub dict_metadata: DictMetadata,
  pub patcher_metadata: PatcherMetadata,
  pub dict_v4_metadata: DictV4Metadata,
  pub patch_applied: bool,
  pub patch_error: Option<String>,
  pub patcher_metadata_error: Option<String>,
  pub dict_v4_metadata_error: Option<String>,
  pub progress: BTreeMap<ProgressKind, String>,
  pub external_backups_present: bool,
  pub stale_cleanup_pending_exes: BTreeSet<PathBuf>,
  pub bin: DfBinary,
  pub state: State,
}

impl Default for App {
  fn default() -> Self {
    let settings = Settings::load();
    let mode = settings.mode;
    let patcher_backend = settings.patcher_backend;
    Self {
      settings,
      pool: ThreadPool::new(),
      toast: egui_notify::Toasts::default().with_anchor(egui_notify::Anchor::BottomRight),
      file_picker_requested: false,
      opened_file: None,
      delete_old_data_show: false,
      delete_hook_show: false,
      on_start: true,
      closing: false,
      loading: 0,
      df_running: false,
      selected_language: "None".to_string(),
      pending_saved_language: None,
      ui_locale: LOCALE.read().current_locale(),
      mode,
      patcher_backend,
      hook_checksum: 0,
      dict_checksum: 0,
      patcher_checksum: 0,
      dict_v4_checksum: 0,
      hook_metadata_loading: false,
      dict_metadata_loading: false,
      patcher_metadata_loading: false,
      dict_v4_metadata_loading: false,
      dict_metadata_live: false,
      dict_v4_metadata_live: false,
      hook_metadata: HookMetadata::default(),
      dict_metadata: DictMetadata::default(),
      patcher_metadata: PatcherMetadata::default(),
      dict_v4_metadata: DictV4Metadata::default(),
      patch_applied: false,
      patch_error: None,
      patcher_metadata_error: None,
      dict_v4_metadata_error: None,
      progress: BTreeMap::new(),
      external_backups_present: false,
      stale_cleanup_pending_exes: BTreeSet::new(),
      bin: DfBinary::default(),
      state: State::Startup,
    }
  }
}

impl eframe::App for App {
  /// Processes pending state updates and renders the installer UI for the current frame.
  fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
    let ctx = ui.ctx().clone();
    self.pool.set_egui_ctx(&ctx);
    // handle incoming messages from thread pool
    self.update_state();
    // close event
    if ctx.input(|i| i.viewport().close_requested()) {
      if self.loading > 0 {
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        self
          .toast
          .info(t!("Wait for the current operation to finish before closing."));
      } else {
        self.on_close();
      }
    }
    // guards
    if self.df_running {
      self.guard(
        &ctx,
        "df_is_running",
        &t!("Dwarf Fortress is running. Close it before using the installer."),
      );
      return;
    }
    // on first update (on startup)
    if self.state == State::Startup {
      self.on_start();
    }
    // if binary not picked, force to do it
    if !self.closing && !self.bin.valid && !self.file_picker_requested && self.state == State::Idle {
      self.file_picker_requested = true;
    }
    // if file dialog opened
    self.opened_file_dialog(&ctx);
    if self.closing {
      return;
    }
    // if delete old data dialog opened
    if self.delete_old_data_show {
      self.delete_old_hook_dialog(&ctx)
    }
    // if delete hook dialog opened
    if self.delete_hook_show {
      self.delete_hook_dialog(&ctx)
    }
    // Keep the interface visible, but inactive, until startup data is loaded.
    if self.state != State::Idle {
      ui.disable();
    }

    // UI block
    // status bar
    Panel::bottom("status")
      .default_size(25.)
      .size_range(25.0..=f32::INFINITY)
      .show(ui, |ui| {
        ui.horizontal_centered(|ui| {
          ui.add(
            Image::new(GITHUB_ICON.to_owned())
              .max_height(15.)
              .max_width(15.),
          );
          ui.hyperlink_to(t!("Report bug"), URL_BUGS);
          ui.add(
            Image::new(TRANSIFEX_ICON.to_owned())
              .max_height(15.)
              .max_width(15.),
          );
          ui.hyperlink_to(t!("Help with translation"), URL_TRANSIFEX);
          ui.label(format!("v{VERSION}"));
          ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if self.any_localization_files_present() {
              ui.add_enabled_ui(self.loading == 0, |ui| {
                let button = ui
                  .add_sized([20., 20.], Button::new("🗑"))
                  .on_hover_text(t!("Delete localization files"));
                if button.clicked() {
                  self.delete_hook_show = true;
                }
              });
            }
            ComboBox::from_id_salt("locale")
              .selected_text(&self.ui_locale)
              .width(50.)
              .show_ui(ui, |ui| {
                let mut lock = LOCALE.write();
                for item in lock.locales() {
                  if ui
                    .selectable_value(&mut self.ui_locale, item.clone(), item.clone())
                    .clicked()
                  {
                    lock.set(&item)
                  }
                }
              });
            let theme = ctx.options(|options| options.theme_preference);
            let (fill, tooltip) = match theme {
              ThemePreference::System => (egui::Color32::TRANSPARENT, t!("System theme")),
              ThemePreference::Light => (egui::Color32::WHITE, t!("Light theme")),
              ThemePreference::Dark => (egui::Color32::BLACK, t!("Dark theme")),
            };
            let button = ui
              .add_sized([20., 20.], Button::new(""))
              .on_hover_text(tooltip);
            let center = button.rect.center();
            let radius = 5.;
            let stroke = ui.style().interact(&button).fg_stroke;
            ui.painter().circle(center, radius, fill, stroke);
            if theme == ThemePreference::System {
              let points = (0..=12)
                .map(|step| {
                  let angle = std::f32::consts::PI * (0.5 + step as f32 / 12.);
                  center + radius * eframe::egui::Vec2::angled(angle)
                })
                .collect();
              ui.painter().add(eframe::egui::Shape::convex_polygon(
                points,
                stroke.color,
                eframe::egui::Stroke::NONE,
              ));
            }
            if button.clicked() {
              let system_theme = ctx
                .system_theme()
                .unwrap_or_else(|| ctx.options(|options| options.fallback_theme));
              let (opposite, matching) = match system_theme {
                egui::Theme::Dark => (ThemePreference::Light, ThemePreference::Dark),
                egui::Theme::Light => (ThemePreference::Dark, ThemePreference::Light),
              };
              let next = match theme {
                ThemePreference::System => opposite,
                current if current == opposite => matching,
                _ => ThemePreference::System,
              };
              ctx.set_theme(next);
              self.settings.theme = next.name().into();
              if let Err(err) = self.settings.save() {
                self
                  .toast
                  .error(format!("{} {err}", t!("Unable to save theme preference.")));
              }
            }
          });
        });
      });

    CentralPanel::default().show(ui, |ui| {
      ui.add_space(5.);
      ui.heading("Dwarf Fortress");
      ui.separator();
      Grid::new("executable grid")
        .num_columns(2)
        .min_col_width(150.)
        .max_col_width(450.)
        .spacing([5., 5.])
        .striped(true)
        .show(ui, |ui| {
          ui.label(t!("Path"));
          ui.label(self.bin.to_string());
          ui.add_enabled_ui(self.loading == 0, |ui| {
            if ui.small_button("🔍").clicked() {
              self.file_picker_requested = true;
            }
          });
          ui.end_row();
          ui.label(t!("Version"));
          ui.label(format!(
            "{} | {} | {}",
            self.bin.version,
            self.bin.os,
            match self.bin.steam {
              true => "steam",
              false => "non-steam",
            }
          ));
          ui.end_row();
          ui.label(t!("Checksum"));
          ui.label(format!("{:x}", self.bin.checksum));
          ui.end_row();
          if let Some(diagnostic) = &self.bin.backup_diagnostic {
            ui.colored_label(COLOR_ERROR, diagnostic);
            ui.end_row();
          }
          if self.bin.stale_executable_backup || self.has_stale_cleanup_pending() {
            ui.label("");
            ui.add_enabled_ui(self.loading == 0, |ui| {
              let label = if self.bin.stale_executable_backup {
                t!("Archive stale backup")
              } else {
                t!("Retry stale backup cleanup")
              };
              if ui.button(label).clicked() {
                self.recover_stale_executable_backup();
              }
            });
            ui.end_row();
          }
          ui.label(t!("Mode"));
          ui.add_enabled_ui(self.loading == 0, |ui| {
            ui.horizontal(|ui| {
              let previous_mode = self.mode;
              ui.selectable_value(&mut self.mode, TranslationMode::Hook, t!("Hook"));
              ui.selectable_value(&mut self.mode, TranslationMode::Patch, t!("Patch"));
              ui.selectable_value(&mut self.mode, TranslationMode::Hybrid, t!("Hybrid"));
              if previous_mode != self.mode {
                self.sync_selected_language();
                self.refresh_local_state();
              }
            });
          });
          ui.end_row();
        });
      ui.add_space(20.);

      match self.mode {
        TranslationMode::Hook => self.render_hook_mode(ui),
        TranslationMode::Patch => self.render_patch_mode(ui),
        TranslationMode::Hybrid => self.render_hybrid_mode(ui),
      }
      ui.add_space(20.);

      self.render_action_button(ui);
      if matches!(self.mode, TranslationMode::Patch | TranslationMode::Hybrid) {
        let metadata_errors = [
          self.patcher_metadata_error.as_deref(),
          self.dict_v4_metadata_error.as_deref(),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>();
        let combined_error = [self.patch_error.as_deref()]
          .into_iter()
          .flatten()
          .chain(metadata_errors.iter().copied())
          .collect::<Vec<_>>()
          .join("\n\n");
        if !combined_error.is_empty() {
          egui::ScrollArea::vertical().max_height(85.).show(ui, |ui| {
            ui.colored_label(COLOR_ERROR, combined_error);
          });
        }
        let needs_metadata_retry = (!self.patcher_metadata_loading && !self.dict_v4_metadata_loading)
          && (!metadata_errors.is_empty()
            || self.patcher_metadata.vec_manifests.is_empty()
            || self.dict_v4_metadata.vec_manifests.is_empty());
        if needs_metadata_retry && ui.button(t!("Retry loading Patch metadata")).clicked() {
          self.retry_patch_metadata();
        }
      }
    });

    self.toast.show(&ctx);

    if self.state != State::Idle {
      egui::Modal::new(egui::Id::unique("startup_loading")).show(&ctx, |ui| {
        ui.add(Spinner::new().size(40.));
      });
    }
  }
}

impl App {
  fn render_hook_section(&mut self, ui: &mut Ui) {
    ui.horizontal(|ui| {
      ui.heading(t!("Hook"));
    });
    ui.separator();

    Grid::new("hook grid")
      .num_columns(4)
      .min_col_width(150.)
      .spacing([5., 5.])
      .striped(true)
      .show(ui, |ui| {
        ui.label(t!("Version"));
        ui.label(self.hook_checksum.to_string());
        render_remote_checksum(ui, self.hook_metadata.manifest.checksum);

        let (text, color) = if self.state != State::Idle || self.hook_metadata_loading {
          (format!("○ {}", t!("loading data")), COLOR_LOADING)
        } else {
          match (
            self.hook_metadata.manifest.df == self.bin.checksum,
            self.hook_metadata.is_fallback(),
            self.hook_metadata.manifest.checksum == self.hook_checksum,
            self.hook_metadata.manifest.checksum == 0,
            self.hook_metadata.vec_manifests.is_empty(),
          ) {
            (_, _, _, true, true) => (format!("✖ {}", t!("hook data was not loaded")), COLOR_ERROR),
            (false, false, _, _, _) => (format!("✖ {}", t!("this DF version is not supported")), COLOR_ERROR),
            (false, true, true, _, _) => (format!("✅ {}", t!("up-to-date (auto-offsets)")), COLOR_UP_TO_DATE),
            (false, true, false, _, _) => (
              format!("⚠ {}", t!("update available (auto-offsets)")),
              COLOR_UPDATE_AVAILABLE,
            ),
            (true, _, true, _, _) => (format!("✅ {}", t!("up-to-date")), COLOR_UP_TO_DATE),
            (true, _, false, _, _) => (format!("⚠ {}", t!("update available")), COLOR_UPDATE_AVAILABLE),
          }
        };
        ui.colored_label(color, text);
        ui.end_row();
      });
  }

  fn render_patcher_section(&mut self, ui: &mut Ui) {
    ui.heading(t!("Patcher"));
    ui.separator();

    Grid::new("patcher grid")
      .num_columns(4)
      .min_col_width(150.)
      .spacing([5., 5.])
      .striped(true)
      .show(ui, |ui| {
        ui.add_enabled_ui(self.loading == 0, |ui| {
          let selected_text = match self.patcher_backend {
            PatcherBackend::Cli => t!("CLI"),
            PatcherBackend::Library => t!("Library"),
          };
          ComboBox::from_id_salt("patcher_backend")
            .selected_text(selected_text)
            .width(140.)
            .show_ui(ui, |ui| {
              let cli_clicked = ui
                .selectable_value(&mut self.patcher_backend, PatcherBackend::Cli, t!("CLI"))
                .clicked();
              let lib_clicked = ui
                .selectable_value(&mut self.patcher_backend, PatcherBackend::Library, t!("Library"))
                .clicked();
              if cli_clicked || lib_clicked {
                if self.bin.valid {
                  self
                    .patcher_metadata
                    .pick(self.patcher_backend, self.bin.checksum);
                }
                self.patcher_checksum = self.local_patcher_checksum().unwrap_or(0);
              }
            });
        });

        ui.label(self.patcher_checksum.to_string());
        render_remote_checksum(ui, self.patcher_metadata.manifest.file_checksum);

        let (text, color) = if self.state != State::Idle || self.patcher_metadata_loading {
          (format!("○ {}", t!("loading data")), COLOR_LOADING)
        } else {
          match (
            self.patcher_metadata.vec_manifests.is_empty(),
            self.patcher_metadata.manifest.file_checksum == 0,
            self.patcher_metadata.manifest.file_checksum == self.patcher_checksum,
          ) {
            (true, _, _) => (format!("✖ {}", t!("patcher data was not loaded")), COLOR_ERROR),
            (false, true, _) => (
              format!("✖ {}", t!("this platform is not supported by patcher")),
              COLOR_ERROR,
            ),
            (false, false, true) => (format!("✅ {}", t!("up-to-date")), COLOR_UP_TO_DATE),
            (false, false, false) => (format!("⚠ {}", t!("update available")), COLOR_UPDATE_AVAILABLE),
          }
        };
        ui.colored_label(color, text);
        ui.end_row();
      });
  }

  fn render_hook_mode(&mut self, ui: &mut Ui) {
    self.render_hook_section(ui);
    ui.add_space(20.);

    ui.heading(t!("Dictionary"));
    ui.separator();

    let languages: Vec<String> = self
      .dict_metadata
      .vec_manifests
      .iter()
      .map(|item| item.language.clone())
      .collect();
    self.render_dictionary_grid(
      ui,
      "dictionary grid",
      &languages,
      self.dict_checksum,
      self.dict_metadata.manifest.checksum,
      self.dict_metadata_loading,
      self.dict_metadata.vec_manifests.is_empty(),
      true,
    );
  }

  fn render_patch_mode(&mut self, ui: &mut Ui) {
    self.render_patcher_section(ui);
    ui.add_space(20.);

    ui.heading(t!("Dictionary"));
    ui.separator();

    let languages: Vec<String> = self
      .dict_v4_metadata
      .vec_manifests
      .iter()
      .map(|item| item.language.clone())
      .collect();
    self.render_dictionary_grid(
      ui,
      "dictionary v4 grid",
      &languages,
      self.dict_v4_checksum,
      self.dict_v4_metadata.manifest.checksum,
      self.dict_v4_metadata_loading,
      self.dict_v4_metadata.vec_manifests.is_empty(),
      self.patch_applied,
    );
  }

  fn render_hybrid_mode(&mut self, ui: &mut Ui) {
    self.render_hook_section(ui);
    ui.add_space(20.);
    self.render_patcher_section(ui);
    ui.add_space(20.);

    ui.heading(t!("Dictionary"));
    ui.separator();

    let languages: Vec<String> = self
      .dict_v4_metadata
      .vec_manifests
      .iter()
      .map(|item| item.language.clone())
      .collect();
    let dict_applied =
      self.patch_applied && self.patch_error.is_none() && (!self.bin.valid || self.bin.dir.join(PATH_DICT).is_file());
    self.render_dictionary_grid(
      ui,
      "dictionary v4 hybrid grid",
      &languages,
      self.dict_v4_checksum,
      self.dict_v4_metadata.manifest.checksum,
      self.dict_v4_metadata_loading,
      self.dict_v4_metadata.vec_manifests.is_empty(),
      dict_applied,
    );
  }

  #[allow(clippy::too_many_arguments)]
  fn render_dictionary_grid(
    &mut self,
    ui: &mut Ui,
    grid_id: &str,
    languages: &[String],
    local_checksum: u32,
    remote_checksum: u32,
    metadata_loading: bool,
    manifests_empty: bool,
    applied: bool,
  ) {
    Grid::new(grid_id)
      .num_columns(4)
      .min_col_width(150.)
      .spacing([5., 5.])
      .striped(true)
      .show(ui, |ui| {
        ui.add_enabled_ui(self.loading == 0, |ui| {
          ComboBox::from_id_salt("languages")
            .selected_text(&self.selected_language)
            .width(140.)
            .show_ui(ui, |ui| {
              for language in languages {
                if ui
                  .selectable_value(&mut self.selected_language, language.clone(), language.clone())
                  .clicked()
                  && self.selected_language != "None"
                {
                  self.pending_saved_language = None;
                  self
                    .dict_metadata
                    .pick_language_by_name(self.selected_language.clone());
                  self
                    .dict_v4_metadata
                    .pick_language_by_name(&self.selected_language);
                  self.refresh_local_state();
                }
              }
            });
        });

        ui.label(local_checksum.to_string());
        render_remote_checksum(ui, remote_checksum);

        let (text, color) = if self.state != State::Idle || metadata_loading {
          (format!("○ {}", t!("loading data")), COLOR_LOADING)
        } else {
          match (
            remote_checksum == local_checksum && applied,
            self.selected_language == "None",
            manifests_empty,
          ) {
            (_, _, true) => (format!("✖ {}", t!("dictionary data was not loaded")), COLOR_ERROR),
            (true, false, false) => (format!("✅ {}", t!("up-to-date")), COLOR_UP_TO_DATE),
            (false, false, false) => (format!("⚠ {}", t!("update available")), COLOR_UPDATE_AVAILABLE),
            (_, true, false) => (format!("⚠ {}", t!("choose language")), COLOR_CHOOSE_LANGUAGE),
          }
        };
        ui.colored_label(color, text);
        ui.end_row();
      });
  }

  fn render_action_button(&mut self, ui: &mut Ui) {
    let action_needed = match self.mode {
      TranslationMode::Hook => {
        let switching = self.patch_files_present();
        let supported = self.hook_supported();
        let need_hook = supported && (switching || self.hook_metadata.manifest.checksum != self.hook_checksum);
        let need_dict = self.dict_metadata.manifest.checksum != 0
          && self.dict_metadata.manifest.checksum != self.dict_checksum
          && self.selected_language != "None";
        need_hook || (need_dict && (!switching || supported))
      }
      TranslationMode::Patch => {
        self.bin.checksum != 0
          && self.patcher_metadata.manifest.file_checksum != 0
          && self.dict_v4_metadata.manifest.checksum != 0
          && self.selected_language != "None"
          && (self.patcher_metadata.manifest.file_checksum != self.patcher_checksum
            || self.dict_v4_metadata.manifest.checksum != self.dict_v4_checksum
            || self.patch_error.is_some()
            || !self.patch_applied
            || self.hook_files_present())
      }
      TranslationMode::Hybrid => {
        self.bin.checksum != 0
          && self.hook_supported()
          && self.patcher_metadata.manifest.file_checksum != 0
          && self.dict_v4_metadata.manifest.checksum != 0
          && self.selected_language != "None"
          && (self.hook_metadata.manifest.checksum != self.hook_checksum
            || self.patcher_metadata.manifest.file_checksum != self.patcher_checksum
            || self.dict_v4_metadata.manifest.checksum != self.dict_v4_checksum
            || self.patch_error.is_some()
            || !self.patch_applied
            || !self.bin.dir.join(PATH_DICT).is_file())
      }
    };

    if self.loading > 0 || action_needed {
      ui.style_mut().text_styles.insert(
        TextStyle::Button,
        FontId::new(20., eframe::egui::FontFamily::Proportional),
      );
      ui.vertical_centered(|ui| {
        if self.loading > 0 {
          ui.add(Spinner::new().size(if self.progress.is_empty() { 40. } else { 28. }));
          for stage in self.progress.values() {
            ui.colored_label(COLOR_LOADING, stage);
          }
        } else {
          let button_text = if self.clean_installation() {
            t!("Install")
          } else {
            t!("Update")
          };
          let button = ui.add_sized([130., 40.], Button::new(button_text));
          if button.clicked() {
            self.update_data();
          }
        }
      });
    }
  }
}

fn render_remote_checksum(ui: &mut Ui, checksum: u32) {
  if checksum == 0 {
    ui.label("?");
  } else {
    ui.label(checksum.to_string());
  }
}
