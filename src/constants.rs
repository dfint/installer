use eframe::egui::Color32;

pub const VERSION: &'static str = env!("CARGO_PKG_VERSION");

pub const GITHUB_ICON: eframe::egui::widgets::ImageSource<'static> =
  eframe::egui::include_image!("../assets/github.png");
pub const TRANSIFEX_ICON: eframe::egui::widgets::ImageSource<'static> =
  eframe::egui::include_image!("../assets/transifex.png");
pub const APP_ICON: &'static [u8; 1980] = include_bytes!("../assets/df.png");
pub const ORIGINAL_FONT: &'static [u8; 1568] = include_bytes!("../assets/original_font.png");
pub const ORIGINAL_FONT_CHECKSUM: u32 = 359_782_074;

pub const PATH_CACHE_FILE: &'static str = "./dfint-installer.cache";
pub const PATH_SETTINGS_FILE: &'static str = "./dfint-installer.conf";
pub const PATH_ERROR_FILE: &'static str = "./dfint-error.log";

pub const BASE_URL: [&'static str; 2] = ["https://dfint.github.io", "https://dfint.gitverse.site/data-mirror"];

pub const URL_HOOK_MANIFEST: &'static str = "/update-data/metadata/hook_v4.json";
pub const URL_HOOK_LATEST_MANIFEST: &'static str = "/update-data/metadata/hook_latest.json";
pub const URL_DFHOOKS_LATEST_MANIFEST: &'static str = "/update-data/metadata/dfhooks_latest.json";
pub const URL_HOOK_CONFIG: &'static str = "/update-data/store/config.toml";
pub const URL_DICT_MANIFEST: &'static str = "/update-data/metadata/dict_v3.json";
pub const URL_PATCHER_MANIFEST: &'static str = "/update-data/metadata/patcher.json";
pub const URL_DICT_V4_MANIFEST: &'static str = "/update-data/metadata/dict_v4.json";
pub const URL_BUGS: &'static str = "https://github.com/dfint/installer/issues";
pub const URL_TRANSIFEX: &'static str =
  "https://explore.transifex.com/dwarf-fortress-translation/dwarf-fortress-steam/";

pub const PATH_DATA: &'static str = "dfint-data";
pub const PATH_CONFIG: &'static str = "dfint-data/config.toml";
pub const PATH_OFFSETS: &'static str = "dfint-data/offsets.toml";
pub const PATH_DICT: &'static str = "dfint-data/dictionary.csv";
pub const PATH_DICT_UNTRANSLATED_TMP: &str = "dfint-data/dictionary.csv.untranslated";
pub const PATH_HARDCODED_DICT: &'static str = "dfint-data/hardcoded.csv";
pub const PATH_OBJECTS_DICT: &'static str = "dfint-data/objects.csv";
pub const PATH_LUA_DICT: &'static str = "dfint-data/lua.csv";
pub const PATH_TEXT_SET_DICT: &'static str = "dfint-data/text_set.csv";
pub const PATH_FONT: &'static str = "data/art/curses_640x300.png";
pub const PATH_ENCODING: &'static str = "dfint-data/encoding.toml";
#[cfg(windows)]
pub const PATH_PATCHER_CLI: &'static str = "dfint-data/df_translation_cli.exe";
#[cfg(not(windows))]
pub const PATH_PATCHER_CLI: &'static str = "dfint-data/df_translation_cli";
#[cfg(windows)]
pub const PATH_PATCHER_LIB: &'static str = "dfint-data/df_translation_library.dll";
#[cfg(not(windows))]
pub const PATH_PATCHER_LIB: &'static str = "dfint-data/libdf_translation_library.so";
pub const PATH_PATCH_PENDING: &str = "dfint-data/patch.pending";
pub const PATH_LANGUAGE_STRIPPED: &str = "dfint-data/language.stripped";
pub const PATH_PATCHER_LOG: &'static str = "dfint-data/df-translation-library.log";

pub const COLOR_UP_TO_DATE: Color32 = Color32::from_rgb(67, 160, 71);
pub const COLOR_UPDATE_AVAILABLE: Color32 = Color32::from_rgb(230, 184, 0);
pub const COLOR_CHOOSE_LANGUAGE: Color32 = Color32::from_rgb(230, 184, 0);
pub const COLOR_LOADING: Color32 = Color32::from_rgb(66, 133, 244);
pub const COLOR_ERROR: Color32 = Color32::from_rgb(211, 47, 47);
