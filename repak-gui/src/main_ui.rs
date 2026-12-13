extern crate core;

use crate::conflicts::{
    load_priority, ConflictIndex, ConflictScanner, IndexInput, ScanSource,
};
use crate::file_table::{
    body_size, chip, conflict_tooltip_ui, conflict_win_color, icon, search_field,
    AssetConflictInfo, FileTable, CONTROL_HEIGHT,
};
use crate::install_mod::install_mod_logic::iotoc::{to_legacy_uasset, to_legacy_uasset_fast};
use crate::install_mod::{
    self, map_dropped_file_to_mods, map_paths_to_mods, render_kawaii_advanced_options,
    InstallableMod, KawaiiPhysicsAdvancedOptions, ModInstallRequest,
};
use crate::ios_widget;
use crate::utils::{
    find_marvel_rivals, find_rivals_paks_ancestor, get_current_pak_characteristics,
    latest_depot_usmap_path, mods_need_kawaii_mapping,
};
use crate::utoc_utils::{is_iostore_obfuscated, read_utoc_package_names};
use crate::welcome::ShowWelcome;

use eframe::egui::{
    self, style::Selection, Align, Align2, Button, Color32, Id, Label, LayerId, Order, RichText,
    ScrollArea, Stroke, Style, TextEdit, TextStyle, Theme,
};
use install_mod::install_mod_logic::pak_files::{
    extract_pak_to_dir, pak_contains_unsupported_entries, rewrite_unsupported_companion_pak,
};
use install_mod::install_mod_logic::{
    encrypt_installed_iostore_mod, fix_installed_iostore_kawaii_physics,
    patch_installed_iostore_default_hidden_materials, register_kawaii_runtime_error_sender,
    show_mod_patch_error,
};
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use path_clean::PathClean;
use repak::PakReader;
use rfd::{FileDialog, MessageButtons};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::{debug, error, info, instrument, trace, warn};
use walkdir::WalkDir;

const VERSION: &'static str = env!("CARGO_PKG_VERSION");
const RED: Color32 = Color32::from_rgb(255, 31, 75);
const PINK: Color32 = Color32::from_rgb(255, 105, 180);

#[derive(Clone, Copy)]
pub(crate) struct LibraryPalette {
    pub(crate) surface: Color32,
    pub(crate) panel: Color32,
    pub(crate) selected: Color32,
    pub(crate) selected_outline: Color32,
    pub(crate) outline: Color32,
    /// Brand red for highlights: the selected row marker, active tab, lost conflicts.
    pub(crate) accent: Color32,
    pub(crate) muted: Color32,
}

impl LibraryPalette {
    pub(crate) const INK: Color32 = Color32::from_rgb(16, 16, 16);
    pub(crate) const BONE: Color32 = Color32::from_rgb(253, 242, 230);
    pub(crate) const RIVAL_RED: Color32 = Color32::from_rgb(222, 88, 79);

    pub(crate) fn new(pink: bool) -> Self {
        const FOLD_RED: Color32 = Color32::from_rgb(149, 47, 45);
        if pink {
            Self {
                surface: Self::BONE,
                panel: Color32::from_rgb(255, 250, 246),
                selected: Color32::from_rgb(252, 222, 227),
                selected_outline: FOLD_RED,
                outline: Color32::from_rgb(225, 202, 203),
                accent: FOLD_RED,
                muted: Color32::from_rgb(118, 99, 95),
            }
        } else {
            Self {
                surface: Self::INK,
                panel: Color32::from_rgb(24, 24, 24),
                selected: Color32::from_rgb(41, 38, 35),
                selected_outline: Color32::from_rgb(191, 180, 168),
                outline: Color32::from_rgb(66, 66, 63),
                accent: Self::RIVAL_RED,
                muted: Color32::from_rgb(158, 150, 142),
            }
        }
    }
}

const DEFAULT_HIDDEN_MATERIAL_BITMAPS: [u64; 3] = [0x0FFF0000, 0x0FFF0000, 0x0EFB0000];

const DEFAULT_HIDDEN_MATERIAL_CREATOR_SLOTS: usize = 32;
const MAX_DEFAULT_HIDDEN_MATERIAL_SLOTS: usize = 64;
const ENCRYPTION_REQUIRED_MESSAGE: &str = "Since Season 11, the game's anti-cheat checks every mod in your mods folder. Encrypted (obfuscated) mods fail this check and get reported. No action is being taken against them yet, but to avoid any risk of bans you should not keep encrypted mods installed.

Repairing extracts each mod and repacks it without encryption, so it passes the check and loads normally. Your originals are backed up when \"Make backups\" is on.

Modders: please re-upload your encrypted mods without encryption.";
const DECRYPTION_REQUIRED_ROW_MESSAGE: &str = "This mod is encrypted. It fails the game's Season 11 anti-cheat check and gets reported. Right-click it and choose \"Decrypt mod\" to repair it.";
const STRIPPED_PAK_MESSAGE: &str = "Since Season 11, the game's anti-cheat checks every mod in your mods folder. \
Stripped mods (packed without a file list) can't be read by the check, the same as encrypted mods, and get reported. \
No action is being taken against them yet, but to avoid any risk of bans you should not keep stripped mods installed.\n\n\
Repairing rebuilds each mod's file list from the game files, so it passes the check and loads normally. \
Your originals are backed up when \"Make backups\" is on.";
const STRIPPED_PAK_ROW_MESSAGE: &str = "This mod is stripped (no file list). It fails the game's Season 11 anti-cheat check. \
Right-click it and choose \"Restore file list\" to repair it.";
const LEGACY_PAK_MESSAGE: &str = "Wait for bypass xo";
// use eframe::egui::WidgetText::RichText;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DefaultHiddenMaterialMode {
    Auto,
    Default,
    Custom,
}

impl Default for DefaultHiddenMaterialMode {
    fn default() -> Self {
        Self::Auto
    }
}

impl DefaultHiddenMaterialMode {
    fn label(self) -> &'static str {
        match self {
            Self::Auto => "Auto",
            Self::Default => "Default",
            Self::Custom => "Custom",
        }
    }
}

#[derive(Deserialize, Serialize, Default)]
pub struct RepakModManager {
    #[serde(default)]
    pink_theme: bool,

    game_path: PathBuf,
    default_font_size: f32,
    #[serde(skip)]
    current_pak_file_idx: Option<usize>,
    #[serde(skip)]
    pak_files: Vec<ModEntry>,
    #[serde(skip)]
    table: Option<FileTable>,
    #[serde(skip)]
    selected_pak_details: Option<SelectedPakDetailsState>,
    #[serde(skip)]
    details_tab: DetailsTab,
    #[serde(skip)]
    conflict_scanner: ConflictScanner,
    #[serde(skip)]
    conflict_index: ConflictIndex,
    #[serde(skip)]
    only_conflicting_filter: bool,
    /// Identities of the mods picked with Ctrl/Shift-click, for batch fixes.
    #[serde(skip)]
    selected_mods: std::collections::BTreeSet<String>,
    #[serde(skip)]
    repair_scan: crate::repair_scan::ScanDialog,
    #[serde(skip)]
    selection_anchor: Option<usize>,
    #[serde(skip)]
    file_drop_viewport_open: bool,
    #[serde(skip)]
    install_mod_dialog: Option<ModInstallRequest>,
    #[serde(skip)]
    receiver: Option<Receiver<Event>>,
    #[serde(skip)]
    watcher_tx: Option<Sender<Event>>,
    #[serde(skip)]
    watcher: Option<RecommendedWatcher>,
    #[serde(skip)]
    metadata_receiver: Option<Receiver<MetadataMessage>>,
    #[serde(skip)]
    metadata_cancel: Option<Arc<AtomicBool>>,
    #[serde(skip)]
    metadata_generation: u64,
    #[serde(skip)]
    pending_refresh_at: Option<Instant>,
    #[serde(skip)]
    metadata_cache_dirty: bool,
    #[serde(skip)]
    update_receiver: Option<Receiver<crate::updater::UpdateMessage>>,
    #[serde(skip)]
    update_state: UpdateUiState,
    #[serde(skip)]
    fix_kawaii_progress: Arc<AtomicI32>,
    #[serde(skip)]
    fix_kawaii_worker: Option<thread::JoinHandle<Vec<(String, Result<(), String>)>>>,
    #[serde(skip)]
    show_fix_kawaii_terminal: bool,
    #[serde(skip)]
    update_check_started: bool,
    #[serde(skip)]
    kawaii_runtime_receiver: Option<Receiver<String>>,
    #[serde(skip)]
    kawaii_runtime_state: KawaiiRuntimeUiState,
    #[serde(skip)]
    encryption_state: EncryptionUiState,
    #[serde(skip)]
    encryption_prompt_evaluated: bool,
    #[serde(skip)]
    encryption_worker: Option<thread::JoinHandle<Result<(), String>>>,
    #[serde(skip)]
    unstrip_state: UnstripUiState,
    #[serde(skip)]
    unstrip_prompt_evaluated: bool,
    #[serde(skip)]
    unstrip_worker: Option<thread::JoinHandle<Result<(), String>>>,

    #[serde(skip)]
    welcome_screen: Option<ShowWelcome>,

    #[serde(skip)]
    hide_welcome: bool,
    #[serde(skip)]
    mod_files_search_query: String,
    #[serde(skip)]
    selected_tag_filters: Vec<String>,
    #[serde(skip)]
    selected_category_filters: Vec<String>,
    #[serde(skip)]
    new_tag_name: String,
    #[serde(skip)]
    default_hidden_material_mode: DefaultHiddenMaterialMode,
    #[serde(skip)]
    default_hidden_material_bitmap_input: String,
    #[serde(skip)]
    show_default_hidden_material_bitmap_creator: bool,
    #[serde(skip)]
    default_hidden_material_creator_lods: Vec<u64>,
    #[serde(skip)]
    default_hidden_material_creator_slots: usize,
    #[serde(skip)]
    kawaii_advanced_options: KawaiiPhysicsAdvancedOptions,
    version: Option<String>,

    game_chunk_path: Option<PathBuf>,
    #[serde(default)]
    kawaii_physics_usmap: Option<PathBuf>,
    #[serde(skip)]
    launch_game_paths: Option<Result<crate::launch_game::GameLaunchPaths, String>>,
    #[serde(default)]
    tag_catalog: Vec<String>,
    #[serde(default)]
    mod_tags: Vec<ModTagAssignment>,
    #[serde(default)]
    mod_metadata_cache: Vec<ModMetadataCacheEntry>,

    #[serde(default)]
    show_load_order_suffix: bool,

    #[serde(default = "default_true")]
    show_char_details: bool,

    #[serde(default = "default_true")]
    make_backups: bool,

    #[serde(default = "default_true")]
    check_updates_on_launch: bool,

    #[serde(default = "default_true")]
    strip_audio_mods: bool,
}

fn default_true() -> bool {
    true
}

#[derive(Clone, Deserialize, Serialize)]
struct ModTagAssignment {
    path: PathBuf,
    tags: Vec<String>,
}

#[derive(Clone)]
struct ModEntry {
    path: PathBuf,
    enabled: bool,
    is_iostore: bool,
    signature: ModFileSignature,
    category: String,
    characteristic: String,
    obfuscated: String,
    encrypted: bool,
    outside_characters: bool,
    /// Plain pak written without a full directory index (see `pak_names`).
    stripped: bool,
    metadata_pending: bool,
    file_count: Option<usize>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct ModFileSignature {
    size: u64,
    modified_secs: u64,
}

#[derive(Clone, Deserialize, Serialize)]
struct ModMetadataCacheEntry {
    identity: String,
    signature: ModFileSignature,
    category: String,
    characteristic: String,
    obfuscated: String,
    #[serde(default)]
    outside_characters: Option<bool>,
    #[serde(default)]
    stripped: Option<bool>,
    file_count: Option<usize>,
}

struct MetadataJob {
    generation: u64,
    path: PathBuf,
    identity: String,
    signature: ModFileSignature,
    obfuscated: String,
    is_iostore: bool,
}

struct MetadataResult {
    generation: u64,
    identity: String,
    signature: ModFileSignature,
    category: String,
    characteristic: String,
    obfuscated: String,
    outside_characters: bool,
    stripped: bool,
    file_count: Option<usize>,
}

enum MetadataMessage {
    Entry(MetadataResult),
    Done(u64),
}

#[derive(Clone, Default)]
enum UpdateUiState {
    #[default]
    Idle,
    Checking,
    Available(crate::updater::AvailableUpdate),
    Installing {
        update: crate::updater::AvailableUpdate,
        log: Vec<String>,
    },
    Failed {
        update: Option<crate::updater::AvailableUpdate>,
        error: String,
        log: Vec<String>,
    },
    Restarting(String),
}

#[derive(Clone, Default)]
enum KawaiiRuntimeUiState {
    #[default]
    Hidden,
    Choices {
        error: String,
    },
    LinuxCommands {
        error: String,
    },
}

#[derive(Clone, Default)]
enum EncryptionUiState {
    #[default]
    Hidden,
    Available(Vec<PathBuf>),
    Encrypting(Vec<PathBuf>),
    Failed {
        mods: Vec<PathBuf>,
        error: String,
    },
}

#[derive(Clone, Default)]
enum UnstripUiState {
    #[default]
    Hidden,
    Available(Vec<PathBuf>),
    Running(Vec<PathBuf>),
    Failed {
        mods: Vec<PathBuf>,
        error: String,
    },
}

struct SelectedPakDetails {
    path: PathBuf,
    mount_point: String,
    path_hash_seed: String,
    version: String,
}

enum SelectedPakDetailsState {
    Loaded(SelectedPakDetails),
    Failed { path: PathBuf, error: String },
}

/// In-place repairs that can run on one or many installed IoStore mods.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ModFix {
    KawaiiPhysics,
    HiddenMaterials,
    Experimental,
}

impl ModFix {
    const ALL: [ModFix; 3] = [Self::Experimental, Self::KawaiiPhysics, Self::HiddenMaterials];

    fn label(self) -> &'static str {
        match self {
            Self::KawaiiPhysics => "Fix KawaiiPhysics",
            Self::HiddenMaterials => "Patch Hidden Materials",
            Self::Experimental => "Try experimental fixes",
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::KawaiiPhysics => "Port the mod's KawaiiPhysics setup to the current game version.",
            Self::HiddenMaterials => {
                "Patch the default hidden materials using the mode chosen under Hidden mats."
            }
            Self::Experimental => {
                "Run Auto and try to repair mesh slots, broken material links and moved \
                 textures. Updates the mod in place and respects Make backups."
            }
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum DetailsTab {
    #[default]
    Files,
    Details,
}

pub fn setup_custom_style(ctx: &egui::Context, pink: bool) {
    let accent = if pink { PINK } else { RED };

    let mut visuals = if pink {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };

    visuals.hyperlink_color = accent;
    visuals.text_cursor.stroke.color = accent;

    visuals.selection = Selection {
        bg_fill: if pink {
            Color32::from_rgb(255, 190, 220)
        } else {
            Color32::from_rgb(120, 20, 35)
        },
        stroke: Stroke::new(1.0, accent),
    };

    // makes basically every normal egui button follow the theme
    visuals.widgets.inactive.weak_bg_fill = if pink {
        Color32::from_rgb(255, 225, 238)
    } else {
        Color32::from_rgb(45, 45, 45)
    };

    visuals.widgets.hovered.weak_bg_fill = if pink {
        Color32::from_rgb(255, 195, 220)
    } else {
        Color32::from_rgb(70, 35, 42)
    };

    visuals.widgets.active.weak_bg_fill = accent;

    ctx.set_visuals(visuals);
}

fn set_custom_font_size(ctx: &egui::Context, size: f32) {
    let mut style = (*ctx.style()).clone();
    for (text_style, font_id) in style.text_styles.iter_mut() {
        match text_style {
            TextStyle::Small => {
                font_id.size = size - 4.;
            }
            TextStyle::Body => {
                font_id.size = size - 3.;
            }
            TextStyle::Monospace => {
                font_id.size = size;
            }
            TextStyle::Button => {
                font_id.size = size - 1.;
            }
            TextStyle::Heading => {
                font_id.size = size + 4.;
            }
            TextStyle::Name(_) => {
                font_id.size = size;
            }
        }
    }
    ctx.set_style(style);
}
impl RepakModManager {
    #[instrument(skip(cc))]
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let game_install_path = find_marvel_rivals();

        let mut game_path = PathBuf::new();
        if let Some(path) = game_install_path {
            game_path = path.join("~mods").clean();
            fs::create_dir_all(&game_path).unwrap();
        }
        let mut x = Self {
            game_path,
            default_font_size: 18.0,
            check_updates_on_launch: true,
            strip_audio_mods: true,
            pak_files: vec![],
            current_pak_file_idx: None,
            table: None,
            version: Some(VERSION.to_string()),
            ..Default::default()
        };
        setup_custom_style(&cc.egui_ctx, x.pink_theme);

        x.set_game_pakchunk_path();
        set_custom_font_size(&cc.egui_ctx, x.default_font_size);
        x
    }

    fn set_game_pakchunk_path(&mut self) {
        self.game_chunk_path = find_rivals_paks_ancestor(&self.game_path);
        crate::pak_names::set_game_paks_dir(self.game_chunk_path.clone());
    }

    fn repair_unsupported_companion_paks_on_startup(&self) {
        if !self.game_path.exists() {
            return;
        }

        let affected = WalkDir::new(&self.game_path)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_file())
            .map(|entry| entry.into_path())
            .filter(|path| mod_file_state(path).is_some())
            .filter(|path| {
                path.with_extension("utoc").exists() && path.with_extension("ucas").exists()
            })
            .filter(|path| match pak_contains_unsupported_entries(path) {
                Ok(contains_entry) => contains_entry,
                Err(error) => {
                    warn!(file = %path.display(), error = %error, "Could not check companion pak for unsupported entries");
                    false
                }
            })
            .collect::<Vec<_>>();

        if affected.is_empty() {
            return;
        }

        let should_rewrite = matches!(
            rfd::MessageDialog::new()
                .set_buttons(MessageButtons::YesNo)
                .set_level(rfd::MessageLevel::Warning)
                .set_title("Unsupported companion pak entries")
                .set_description(format!(
                    "../../../chunknames and ../../../patched_files are now unsupported as of 3rd September 2026 and cause anti-cheat crashes. {} installed mod(s) contain one or both entries. Do you want to rewrite the affected .pak file(s) and fix them?\n\nThe IoStore .utoc and .ucas files will not be rebuilt.",
                    affected.len()
                ))
                .show(),
            rfd::MessageDialogResult::Yes
        );

        if !should_rewrite {
            return;
        }

        let mut failures = Vec::new();
        for path in affected {
            match rewrite_unsupported_companion_pak(&path) {
                Ok(true) => {
                    info!(file = %path.display(), "Rewrote companion pak without unsupported entries")
                }
                Ok(false) => {}
                Err(error) => {
                    error!(file = %path.display(), error = %error, "Failed to rewrite companion pak");
                    failures.push(format!("{}: {error}", path.display()));
                }
            }
        }

        if !failures.is_empty() {
            rfd::MessageDialog::new()
                .set_buttons(MessageButtons::Ok)
                .set_level(rfd::MessageLevel::Error)
                .set_title("Some paks could not be fixed")
                .set_description(failures.join("\n"))
                .show();
        }
    }

    fn collect_pak_files(&mut self) {
        info!("Refreshing mods with fast scan");
        if !self.game_path.exists() {
            self.pak_files.clear();
            self.current_pak_file_idx = None;
            self.table = None;
            self.selected_pak_details = None;
            return;
        }

        self.metadata_generation = self.metadata_generation.wrapping_add(1);
        let generation = self.metadata_generation;
        let selected_identity = self
            .current_pak_file_idx
            .and_then(|idx| self.pak_files.get(idx))
            .map(|entry| normalized_mod_identity_string(&entry.path));
        let cache_by_identity = self
            .mod_metadata_cache
            .iter()
            .map(|entry| (entry.identity.clone(), entry.clone()))
            .collect::<HashMap<_, _>>();
        let mut next_entries = Vec::new();
        let mut jobs = Vec::new();

        for entry in WalkDir::new(&self.game_path)
            .into_iter()
            .filter_map(Result::ok)
            .filter(|entry| entry.file_type().is_file())
        {
            let path = entry.path();
            let Some((enabled, is_mod_file)) = mod_file_state(path) else {
                continue;
            };
            if !is_mod_file {
                continue;
            }

            let Some(signature) = mod_file_signature(path) else {
                warn!(
                    file_name = %path.file_name().and_then(|name| name.to_str()).unwrap_or("<unknown>"),
                    "Skipping mod with unreadable metadata"
                );
                continue;
            };
            let identity = normalized_mod_identity_string(path);
            let utoc_path = path.with_extension("utoc");
            let is_iostore = utoc_path.exists() && path.with_extension("ucas").exists();
            let (encrypted, obfuscated) = if is_iostore {
                match is_iostore_obfuscated(&utoc_path) {
                    Ok(value) => (value, value.to_string()),
                    Err(e) => {
                        warn!(error = %e, "Failed to read IoStore encryption state");
                        (false, "Unknown".to_string())
                    }
                }
            } else {
                (false, "false".to_string())
            };

            let cached = cache_by_identity
                .get(&identity)
                .filter(|entry| {
                    entry.signature == signature
                        && entry.outside_characters.is_some()
                        && entry.stripped.is_some()
                });
            let (category, characteristic, outside_characters, stripped, metadata_pending, file_count) =
                match cached {
                    Some(entry) => (
                        entry.category.clone(),
                        entry.characteristic.clone(),
                        entry.outside_characters.unwrap_or(false),
                        entry.stripped.unwrap_or(false),
                        false,
                        entry.file_count,
                    ),
                    None => {
                        jobs.push(MetadataJob {
                            generation,
                            path: path.to_path_buf(),
                            identity: identity.clone(),
                            signature,
                            obfuscated: obfuscated.clone(),
                            is_iostore,
                        });
                        (
                            "Pending".to_string(),
                            "Pending".to_string(),
                            false,
                            false,
                            true,
                            None,
                        )
                    }
                };

            next_entries.push(ModEntry {
                path: path.to_path_buf(),
                enabled,
                is_iostore,
                signature,
                category,
                characteristic,
                obfuscated,
                encrypted,
                outside_characters,
                stripped,
                metadata_pending,
                file_count,
            });
        }

        self.pak_files = next_entries;
        self.current_pak_file_idx = selected_identity.and_then(|identity| {
            self.pak_files
                .iter()
                .position(|entry| normalized_mod_identity_string(&entry.path) == identity)
        });
        if self.current_pak_file_idx.is_none() {
            self.table = None;
            self.selected_pak_details = None;
        }

        self.start_metadata_worker(generation, jobs);
        self.prune_metadata_cache();
        self.start_conflict_scan();
        info!(
            mod_entries = self.pak_files.len(),
            "Loaded mod entries from fast scan"
        );
    }

    fn start_metadata_worker(&mut self, generation: u64, jobs: Vec<MetadataJob>) {
        if let Some(cancel) = &self.metadata_cancel {
            cancel.store(true, Ordering::Relaxed);
        }

        if jobs.is_empty() {
            self.metadata_receiver = None;
            self.metadata_cancel = None;
            return;
        }

        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.metadata_receiver = Some(rx);
        self.metadata_cancel = Some(cancel.clone());
        std::thread::spawn(move || {
            for job in jobs {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                match classify_mod_metadata(&job) {
                    Ok(result) => {
                        if tx.send(MetadataMessage::Entry(result)).is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        warn!(error = %e, "Failed to classify mod metadata");
                    }
                }
            }
            if !cancel.load(Ordering::Relaxed) {
                let _ = tx.send(MetadataMessage::Done(generation));
            }
        });
    }

    fn process_metadata_messages(&mut self, ctx: &egui::Context) {
        let mut finished_generation = None;
        let mut received_entry = false;
        let mut messages = Vec::new();

        if let Some(receiver) = &self.metadata_receiver {
            while let Ok(message) = receiver.try_recv() {
                messages.push(message);
            }
        }

        for message in messages {
            match message {
                MetadataMessage::Entry(result) => {
                    if result.generation != self.metadata_generation {
                        continue;
                    }
                    self.apply_metadata_result(result);
                    received_entry = true;
                }
                MetadataMessage::Done(generation) => {
                    if generation == self.metadata_generation {
                        finished_generation = Some(generation);
                    }
                }
            }
        }

        if received_entry {
            ctx.request_repaint();
        }

        if finished_generation.is_some() {
            self.metadata_receiver = None;
            self.metadata_cancel = None;
            if self.metadata_cache_dirty {
                if let Err(e) = self.save_state() {
                    warn!(error = %e, "Failed to save metadata cache");
                }
                self.metadata_cache_dirty = false;
            }
        }
    }

    fn apply_metadata_result(&mut self, result: MetadataResult) {
        if let Some(entry) = self
            .pak_files
            .iter_mut()
            .find(|entry| normalized_mod_identity_string(&entry.path) == result.identity)
        {
            if entry.signature != result.signature {
                return;
            }
            entry.category = result.category.clone();
            entry.characteristic = result.characteristic.clone();
            entry.obfuscated = result.obfuscated.clone();
            entry.outside_characters = result.outside_characters;
            entry.stripped = result.stripped;
            entry.metadata_pending = false;
            entry.file_count = result.file_count;
        }

        let cache_entry = ModMetadataCacheEntry {
            identity: result.identity.clone(),
            signature: result.signature,
            category: result.category,
            characteristic: result.characteristic,
            obfuscated: result.obfuscated,
            outside_characters: Some(result.outside_characters),
            stripped: Some(result.stripped),
            file_count: result.file_count,
        };

        if let Some(existing) = self
            .mod_metadata_cache
            .iter_mut()
            .find(|entry| entry.identity == result.identity)
        {
            *existing = cache_entry;
        } else {
            self.mod_metadata_cache.push(cache_entry);
        }
        self.metadata_cache_dirty = true;
    }

    fn prune_metadata_cache(&mut self) {
        let active = self
            .pak_files
            .iter()
            .map(|entry| normalized_mod_identity_string(&entry.path))
            .collect::<std::collections::HashSet<_>>();
        let before = self.mod_metadata_cache.len();
        self.mod_metadata_cache
            .retain(|entry| active.contains(&entry.identity));
        if self.mod_metadata_cache.len() != before {
            self.metadata_cache_dirty = true;
        }
    }

    fn start_conflict_scan(&mut self) {
        let sources = self
            .pak_files
            .iter()
            .map(|entry| ScanSource {
                identity: normalized_mod_identity_string(&entry.path),
                path: entry.path.clone(),
                is_iostore: entry.is_iostore,
                signature: (entry.signature.size, entry.signature.modified_secs),
            })
            .collect();
        self.conflict_scanner.rescan(sources, list_mod_assets);
        self.rebuild_conflict_index();
    }

    fn rebuild_conflict_index(&mut self) {
        let inputs = self
            .pak_files
            .iter()
            .map(|entry| IndexInput {
                enabled: entry.enabled,
                priority: load_priority(&entry.path),
                keys: self.conflict_scanner.assets_for(
                    &normalized_mod_identity_string(&entry.path),
                    (entry.signature.size, entry.signature.modified_secs),
                ),
            })
            .collect::<Vec<_>>();
        self.conflict_index = ConflictIndex::build(&inputs);
        self.refresh_table_conflicts();
    }

    fn refresh_table_conflicts(&mut self) {
        let Some(mod_idx) = self.current_pak_file_idx else {
            return;
        };
        let Some(table) = self.table.as_mut() else {
            return;
        };
        let name_of = |idx: usize| {
            self.pak_files
                .get(idx)
                .map(|entry| mod_display_name(&entry.path))
                .unwrap_or_default()
        };
        let conflicts = table
            .asset_keys()
            .into_iter()
            .filter_map(|key| {
                let conflict = self.conflict_index.asset_conflict(mod_idx, &key)?;
                let info = AssetConflictInfo {
                    wins: conflict.winner == mod_idx,
                    winner: name_of(conflict.winner),
                    others: conflict.others.iter().map(|idx| name_of(*idx)).collect(),
                };
                Some((key, info))
            })
            .collect();
        table.set_conflicts(conflicts);
    }

    fn open_pak_reader(pak_path: &Path) -> Result<PakReader, String> {
        crate::pak_names::open_pak(pak_path)
            .map_err(|e| format!("Failed to read {}: {e}", pak_path.display()))
    }

    fn select_mod(&mut self, idx: usize) {
        let Some(entry) = self.pak_files.get(idx) else {
            return;
        };
        let pak_path = entry.path.clone();
        self.current_pak_file_idx = Some(idx);
        match Self::open_pak_reader(&pak_path) {
            Ok(reader) => {
                self.selected_pak_details =
                    Some(SelectedPakDetailsState::Loaded(SelectedPakDetails {
                        path: pak_path.clone(),
                        mount_point: reader.mount_point().to_string(),
                        path_hash_seed: format!("{:?}", reader.path_hash_seed()),
                        version: format!("{:?}", reader.version()),
                    }));
                self.table = Some(FileTable::new(&reader, &pak_path));
                self.refresh_table_conflicts();
            }
            Err(error) => {
                self.selected_pak_details = Some(SelectedPakDetailsState::Failed {
                    path: pak_path,
                    error,
                });
                self.table = None;
            }
        }
    }

    #[instrument(skip(self), fields(game_path_exists = self.game_path.exists()))]
    fn restart_game_path_watcher(&mut self) {
        self.watcher = None;
        let Some(tx) = self.watcher_tx.clone() else {
            warn!("Watcher sender was not initialized; skipping watcher setup");
            return;
        };

        let mut watcher: RecommendedWatcher = match notify::recommended_watcher(move |res| {
            if let Ok(event) = res {
                let _ = tx.send(event);
            }
        }) {
            Ok(watcher) => watcher,
            Err(e) => {
                warn!(error = %e, "Failed to create filesystem watcher");
                return;
            }
        };

        if self.game_path.exists() {
            if let Err(e) = watcher.watch(&self.game_path, RecursiveMode::Recursive) {
                warn!(error = %e, "Failed to watch game path");
                return;
            }
            info!("Watching game path for changes");
        } else {
            warn!("Game path does not exist; watcher not started");
        }

        self.watcher = Some(watcher);
    }
    fn list_pak_contents(&mut self, ui: &mut egui::Ui, palette: LibraryPalette) {
        self.preview_files_being_dropped(ui.ctx(), ui.available_rect_before_wrap());
        if let Some(idx) = self
            .current_pak_file_idx
            .filter(|idx| *idx < self.pak_files.len())
        {
            self.show_mod_header(ui, idx, palette);
            ui.add_space(12.0);
            self.show_details_tabs(ui, palette);
            ui.add_space(10.0);
            match self.details_tab {
                DetailsTab::Files => match &mut self.table {
                    Some(table) => table.table_ui(ui, palette.accent),
                    None => {
                        ui.add_space(24.0);
                        ui.vertical_centered(|ui| {
                            ui.weak("This mod's files could not be read. See the Details tab.");
                        });
                    }
                },
                DetailsTab::Details => {
                    ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| self.show_pak_details(ui, palette));
                }
            }
            return;
        }

        let ctx = ui.ctx();

        // if files are being dropped
        if self.current_pak_file_idx.is_none() && ctx.input(|i| i.raw.hovered_files.is_empty()) {
            let rect = ui.available_rect_before_wrap();
            let painter =
                ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("file_drop_target")));

            let color = ui.style().visuals.faint_bg_color;
            painter.rect_filled(rect, 0.0, color);
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                "Select an installed mod or drop mod files here",
                TextStyle::Heading.resolve(&ctx.style()),
                ui.visuals().text_color(),
            );
        }
    }

    fn show_mod_header(&mut self, ui: &mut egui::Ui, idx: usize, palette: LibraryPalette) {
        let entry = &self.pak_files[idx];
        let pak_path = entry.path.clone();
        let is_iostore = entry.is_iostore;
        let raw_name = pak_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default()
            .to_string();
        let title = normalize_mod_display_name(&raw_name);
        let subtitle = if entry.metadata_pending {
            "Reading mod…".to_string()
        } else if entry.characteristic == "Character (Unknown)" {
            entry.category.clone()
        } else {
            entry.characteristic.replace(" - ", "  /  ")
        };

        ui.with_layout(egui::Layout::left_to_right(Align::Min), |ui| {
            let actions_width = 160.0;
            ui.allocate_ui_with_layout(
                egui::vec2((ui.available_width() - actions_width).max(120.0), 0.0),
                egui::Layout::top_down(Align::Min),
                |ui| {
                    ui.add(
                        Label::new(
                            RichText::new(&title)
                                .size(self.default_font_size + 8.0)
                                .strong(),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&title);
                    let body = body_size(ui);
                    ui.add(
                        Label::new(RichText::new(&subtitle).size(body).color(palette.muted))
                            .truncate(),
                    );
                    ui.add(
                        Label::new(
                            RichText::new(&raw_name)
                                .monospace()
                                .size(body)
                                .color(palette.muted),
                        )
                        .truncate(),
                    )
                    .on_hover_text(pak_path.display().to_string());
                },
            );
            // Buttons place their contents using the layout's alignment, so this must be centered.
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), CONTROL_HEIGHT),
                egui::Layout::right_to_left(Align::Center),
                |ui| {
                ui.spacing_mut().button_padding = egui::vec2(12.0, 6.0);
                ui.spacing_mut().icon_spacing = 8.0;
                let more = Button::image(icon(
                    egui::include_image!("../icons/more.svg"),
                    ui.visuals().text_color(),
                ))
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::new(1.0_f32, palette.outline))
                .corner_radius(5)
                .min_size(egui::vec2(34.0, 34.0));
                egui::menu::menu_custom_button(ui, more, |ui| {
                    self.show_mod_context_menu(ui, idx, &pak_path, is_iostore);
                })
                .response
                .on_hover_text("More actions");

                let extract = Button::image_and_text(
                    icon(
                        egui::include_image!("../icons/arrow-to-tray.svg"),
                        ui.visuals().text_color(),
                    ),
                    "Extract",
                )
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::new(1.0_f32, palette.outline))
                .corner_radius(5)
                .min_size(egui::vec2(0.0, 34.0));
                if ui
                    .add(extract)
                    .on_hover_text("Extract this mod to a folder")
                    .clicked()
                {
                    self.extract_mod(&pak_path, is_iostore);
                }
                },
            );
        });
    }

    fn show_details_tabs(&mut self, ui: &mut egui::Ui, palette: LibraryPalette) {
        let row = ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (tab, label) in [(DetailsTab::Files, "Files"), (DetailsTab::Details, "Details")] {
                let active = self.details_tab == tab;
                let text = RichText::new(label).size(self.default_font_size);
                let text = if active {
                    text.strong()
                } else {
                    text.color(palette.muted)
                };
                let response = ui.add(
                    Button::new(text)
                        .frame(false)
                        .min_size(egui::vec2(72.0, 34.0)),
                );
                if active {
                    let rect = response.rect;
                    ui.painter().rect_filled(
                        egui::Rect::from_min_max(
                            egui::pos2(rect.left(), rect.bottom() - 3.0),
                            rect.right_bottom(),
                        ),
                        0,
                        palette.accent,
                    );
                }
                if response.clicked() {
                    self.details_tab = tab;
                }
            }
        });
        let rect = row.response.rect;
        ui.painter().hline(
            rect.left()..=ui.max_rect().right(),
            rect.bottom(),
            Stroke::new(1.0_f32, palette.outline),
        );
    }

    fn show_pak_details(&mut self, ui: &mut egui::Ui, palette: LibraryPalette) {
        let Some(current_idx) = self.current_pak_file_idx else {
            return;
        };
        let Some(current_mod) = self.pak_files.get(current_idx) else {
            return;
        };

        let mut rows: Vec<(&str, String)> = vec![
            ("Mod type", current_mod.characteristic.clone()),
            ("Category", current_mod.category.clone()),
            (
                "Format",
                if current_mod.is_iostore {
                    "IoStore (.utoc / .ucas)".to_string()
                } else {
                    "Legacy pak".to_string()
                },
            ),
            ("State", if current_mod.enabled { "Enabled" } else { "Disabled" }.to_string()),
        ];
        if let Some(count) = current_mod.file_count {
            rows.push(("Files", count.to_string()));
        }
        match &self.selected_pak_details {
            Some(SelectedPakDetailsState::Loaded(details))
                if same_mod_identity(&details.path, &current_mod.path) =>
            {
                rows.push(("Mount point", details.mount_point.clone()));
                rows.push(("Path hash seed", details.path_hash_seed.clone()));
                rows.push(("Version", details.version.clone()));
            }
            Some(SelectedPakDetailsState::Failed { path, error })
                if same_mod_identity(path, &current_mod.path) =>
            {
                rows.push(("Pak reader", error.clone()));
            }
            _ => rows.push(("Pak reader", "Select the mod again to load details".to_string())),
        }
        rows.push(("Obfuscated", current_mod.obfuscated.clone()));
        rows.push(("Encrypted", current_mod.encrypted.to_string()));
        rows.push(("Location", current_mod.path.display().to_string()));

        egui::Grid::new("pak_details_grid")
            .num_columns(2)
            .spacing(egui::vec2(24.0, 10.0))
            .show(ui, |ui| {
                for (label, value) in rows {
                    ui.label(RichText::new(label).color(palette.muted));
                    ui.add(Label::new(value).wrap());
                    ui.end_row();
                }
            });

        ui.add_space(18.0);
        ui.label(RichText::new("Conflicts").strong().size(self.default_font_size));
        ui.add_space(4.0);
        match self.conflict_index.summary(current_idx) {
            None if self.conflict_scanner.is_scanning() => {
                ui.weak("Checking installed mods for shared assets…");
            }
            None => {
                ui.weak("No other enabled mod changes the same assets.");
            }
            Some(summary) => {
                let won = summary.shared_assets - summary.overridden_assets;
                ui.label(format!(
                    "{} asset(s) are also changed by other enabled mods. This mod wins {won} and loses {}.",
                    summary.shared_assets, summary.overridden_assets
                ));
                ui.add_space(4.0);
                for other in &summary.conflicting_mods {
                    if let Some(entry) = self.pak_files.get(*other) {
                        ui.label(format!("• {}", mod_display_name(&entry.path)))
                            .on_hover_text(entry.path.display().to_string());
                    }
                }
            }
        }
    }
    fn show_mod_counts(&self, ui: &mut egui::Ui) {
        let palette = LibraryPalette::new(self.pink_theme);
        let total = self.pak_files.len();
        let enabled = self.pak_files.iter().filter(|entry| entry.enabled).count();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            for text in [
                format!("{total} total"),
                format!("{enabled} enabled"),
                format!("{} disabled", total - enabled),
            ] {
                ui.label(RichText::new(text).color(palette.muted));
            }
        });
    }

    fn scan_mods(&mut self, paths: Vec<PathBuf>) {
        self.update_kawaii_usmap_if_needed(!self.kawaii_physics_usmap.as_ref().is_some_and(|p| p.is_file()));
        let requested: std::collections::HashSet<_> = paths.into_iter().collect();
        let paths = self.pak_files.iter()
            .filter(|entry| entry.is_iostore && requested.contains(&entry.path))
            .map(|entry| entry.path.clone())
            .collect();
        self.repair_scan.start(
            paths,
            self.game_chunk_path.clone(),
            self.kawaii_physics_usmap.clone(),
        );
    }

    fn select_scan_candidates(&mut self, rows: &[crate::repair_scan::Finding]) {
        self.selected_mods = rows.iter()
            .filter(|row| row.checked)
            .map(|row| normalized_mod_identity_string(&row.path))
            .collect();
        self.selection_anchor = self.pak_files.iter().position(|entry| {
            self.selected_mods.contains(&normalized_mod_identity_string(&entry.path))
        });
        if let Some(index) = self.selection_anchor {
            self.select_mod(index);
        }
    }

    fn selected_mod_paths(&self) -> Vec<PathBuf> {
        self.pak_files
            .iter()
            .filter(|entry| {
                self.selected_mods
                    .contains(&normalized_mod_identity_string(&entry.path))
            })
            .map(|entry| entry.path.clone())
            .collect()
    }

    fn click_mod_row(&mut self, idx: usize, visible_order: &[usize], modifiers: egui::Modifiers) {
        let identities = self
            .pak_files
            .iter()
            .map(|entry| normalized_mod_identity_string(&entry.path))
            .collect::<Vec<_>>();
        let focus = apply_row_click(
            &mut self.selected_mods,
            &mut self.selection_anchor,
            &identities,
            idx,
            visible_order,
            modifiers,
        );
        if focus {
            self.select_mod(idx);
        }
    }

    fn show_batch_bar(&mut self, ui: &mut egui::Ui, palette: LibraryPalette, paths: Vec<PathBuf>) {
        if ui.input(|input| input.key_pressed(egui::Key::Escape)) {
            self.selected_mods.clear();
            return;
        }
        egui::Frame::NONE
            .fill(palette.selected)
            .stroke(Stroke::new(1.0_f32, palette.selected_outline))
            .corner_radius(4)
            .inner_margin(egui::Margin::symmetric(10, 6))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("{} selected", paths.len())).strong());
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if ui
                            .add(Button::new(RichText::new("Clear").color(palette.muted)).frame(false))
                            .on_hover_text("Clear the selection (Esc)")
                            .clicked()
                        {
                            self.selected_mods.clear();
                        }
                        ui.spacing_mut().button_padding = egui::vec2(10.0, 3.0);
                        let run_fix = Button::new("Run fix…")
                            .fill(Color32::TRANSPARENT)
                            .stroke(Stroke::new(1.0_f32, palette.selected_outline))
                            .corner_radius(4);
                        egui::menu::menu_custom_button(ui, run_fix, |ui| {
                            self.show_batch_fix_menu(ui, paths)
                        });
                    });
                });
            });
    }

    fn show_batch_fix_menu(&mut self, ui: &mut egui::Ui, paths: Vec<PathBuf>) {
        let iostore = paths
            .iter()
            .filter(|path| {
                self.pak_files
                    .iter()
                    .any(|entry| entry.is_iostore && same_mod_identity(&entry.path, path))
            })
            .count();
        let skipped = paths.len() - iostore;
        ui.label(
            RichText::new(if skipped > 0 {
                format!("{iostore} IoStore mods ({skipped} other mods are skipped)")
            } else {
                format!("{iostore} IoStore mods")
            })
            .small(),
        );
        let running = self.fix_running();
        let has_paks = self.game_chunk_path.is_some();
        if ui.add_enabled(iostore > 0 && !running && has_paks,
            Button::new(format!("Scan selected ({iostore})"))).clicked() {
            ui.close_menu();
            self.scan_mods(paths.clone());
        }
        for fix in ModFix::ALL {
            let response = ui
                .add_enabled(
                    iostore > 0 && has_paks && !running,
                    Button::new(format!("{} ({iostore})", fix.label())),
                )
                .on_hover_text(format!(
                    "{}\nRuns on each mod in turn. If one fails the rest still run, and you get a summary at the end.",
                    fix.description()
                ));
            let response = if !has_paks {
                response.on_disabled_hover_text(
                    "These fixes need the game's Paks folder. Point the mod folder at \
                     <game>\\MarvelGame\\Marvel\\Content\\Paks\\~mods.",
                )
            } else if running {
                response.on_disabled_hover_text("Another fix is still running.")
            } else {
                response
            };
            if response.clicked() {
                ui.close_menu();
                self.start_mod_fixes(fix, paths.clone());
            }
        }
        ui.separator();
        if ui.button("Clear selection").clicked() {
            ui.close_menu();
            self.selected_mods.clear();
        }
    }

    fn has_library_filters(&self) -> bool {
        !self.mod_files_search_query.is_empty()
            || !self.selected_category_filters.is_empty()
            || !self.selected_tag_filters.is_empty()
            || self.only_conflicting_filter
    }

    fn show_library_filter_menu(&mut self, ui: &mut egui::Ui) {
        ui.set_min_width(200.0);
        ui.strong("Category");
        for category in self.category_options() {
            let mut selected = self.selected_category_filters.contains(&category);
            if ui.checkbox(&mut selected, &category).changed() {
                toggle_filter_value(&mut self.selected_category_filters, category, selected);
            }
        }
        if !self.tag_catalog.is_empty() {
            ui.separator();
            ui.strong("Tags");
            for tag in self.tag_catalog.clone() {
                let mut selected = self.selected_tag_filters.contains(&tag);
                if ui.checkbox(&mut selected, &tag).changed() {
                    toggle_filter_value(&mut self.selected_tag_filters, tag, selected);
                }
            }
        }
        ui.separator();
        ui.checkbox(&mut self.only_conflicting_filter, "Only mods with conflicts");
        ui.separator();
        if ui
            .add_enabled(self.has_library_filters(), Button::new("Reset filters"))
            .clicked()
        {
            self.mod_files_search_query.clear();
            self.selected_category_filters.clear();
            self.selected_tag_filters.clear();
            self.only_conflicting_filter = false;
            ui.close_menu();
        }
    }

    #[instrument(skip(self, ui))]
    fn show_pak_files_in_dir(&mut self, ui: &mut egui::Ui, list_height: f32) {
        let palette = LibraryPalette::new(self.pink_theme);

        ui.horizontal(|ui| {
            let search_width = (ui.available_width() - CONTROL_HEIGHT - ui.spacing().item_spacing.x)
                .max(80.0);
            search_field(ui, &mut self.mod_files_search_query, "Search mods", search_width);
            let filters_active = !self.selected_category_filters.is_empty()
                || !self.selected_tag_filters.is_empty()
                || self.only_conflicting_filter;
            let tint = if filters_active {
                palette.accent
            } else {
                ui.visuals().text_color()
            };
            let filter = Button::image(icon(egui::include_image!("../icons/sliders.svg"), tint))
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::new(
                    1.0_f32,
                    if filters_active { palette.accent } else { palette.outline },
                ))
                .corner_radius(5)
                .min_size(egui::vec2(CONTROL_HEIGHT, CONTROL_HEIGHT));
            egui::menu::menu_custom_button(ui, filter, |ui| self.show_library_filter_menu(ui))
                .response
                .on_hover_text("Filter by category, tag or conflicts");
        });

        let search_query = self.mod_files_search_query.trim().to_lowercase();
        let mut visible = Vec::new();
        for (i, entry) in self.pak_files.iter().enumerate() {
            if !self.selected_category_filters.is_empty()
                && !self.selected_category_filters.contains(&entry.category)
            {
                continue;
            }
            let tag_list = self.tags_for_mod(&entry.path);
            if !self.selected_tag_filters.is_empty()
                && !tag_list.iter().any(|tag| self.selected_tag_filters.contains(tag))
            {
                continue;
            }
            if self.only_conflicting_filter
                && (!entry.enabled || self.conflict_index.summary(i).is_none())
            {
                continue;
            }
            let raw_name = entry
                .path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or_default();
            let display_name = normalize_mod_display_name(raw_name);
            if !search_query.is_empty()
                && !display_name.to_lowercase().contains(&search_query)
                && !entry.path.to_string_lossy().to_lowercase().contains(&search_query)
                && !tag_list.iter().any(|tag| tag.to_lowercase().contains(&search_query))
            {
                continue;
            }
            visible.push((i, display_name, has_mod_suffix(raw_name), tag_list));
        }
        if self.has_library_filters() {
            ui.add_space(4.0);
            ui.label(RichText::new(format!("{} shown", visible.len())).small().color(palette.muted));
        }
        ui.add_space(10.0);
        let selected_paths = self.selected_mod_paths();
        if selected_paths.len() > 1 {
            self.show_batch_bar(ui, palette, selected_paths);
            ui.add_space(8.0);
        }
        let visible_order = visible.iter().map(|(i, ..)| *i).collect::<Vec<_>>();

        let content_width = (ui.available_width() - ui.spacing().scroll.allocated_width()).max(0.0);
        let wins_color = conflict_win_color(!self.pink_theme);
        ScrollArea::vertical()
            .auto_shrink([false, true])
            .max_height(list_height)
            .show(ui, |ui| {
                ui.set_width(content_width);
                for (i, display_name, has_suffix_indicator, tag_list) in visible {
                    let pak_path = self.pak_files[i].path.clone();
                    let raw_path = pak_path.to_string_lossy().into_owned();
                    let pak_category = self.pak_files[i].category.clone();
                    let pak_enabled = self.pak_files[i].enabled;
                    let is_iostore = self.pak_files[i].is_iostore;
                    // Stripped audio paks are plain paks on purpose and load fine.
                    let is_audio = self.pak_files[i].category == "Audio";
                    let (status, failure_message) = if is_iostore && self.pak_files[i].encrypted {
                        ("Encrypted", Some(DECRYPTION_REQUIRED_ROW_MESSAGE))
                    } else if !is_iostore && self.pak_files[i].stripped {
                        ("Stripped PAK", Some(STRIPPED_PAK_ROW_MESSAGE))
                    } else if !is_iostore && !is_audio {
                        ("Legacy PAK", Some(LEGACY_PAK_MESSAGE))
                    } else {
                        ("", None)
                    };
                    let conflict = pak_enabled
                        .then(|| self.conflict_index.summary(i))
                        .flatten()
                        .map(|summary| {
                            let mods = summary
                                .conflicting_mods
                                .iter()
                                .filter_map(|idx| self.pak_files.get(*idx))
                                .map(|entry| (mod_display_name(&entry.path), false))
                                .collect::<Vec<_>>();
                            let loses = summary.overridden_assets > 0;
                            let won = summary.shared_assets - summary.overridden_assets;
                            let headline = format!(
                                "{} asset{} shared with other mods",
                                summary.shared_assets,
                                if summary.shared_assets == 1 { "" } else { "s" }
                            );
                            let detail = format!(
                                "This mod's version is used for {won} and overridden for {}.",
                                summary.overridden_assets
                            );
                            (mods, loses, headline, detail)
                        });
                    let identity = normalized_mod_identity_string(&pak_path);
                    let in_batch = self.selected_mods.len() > 1 && self.selected_mods.contains(&identity);
                    let is_focused = self.current_pak_file_idx == Some(i);
                    let is_selected = is_focused || in_batch;
                    let row_fill = if is_selected {
                        palette.selected
                    } else {
                        palette.surface
                    };
                    let row_outline = if is_selected {
                        palette.selected_outline
                    } else {
                        palette.outline
                    };

                    let mut toggler_clicked = false;
                    let mut conflict_chip_rect = None;
                    let row = egui::Frame::NONE
                        .fill(row_fill)
                        .stroke(Stroke::new(1.0_f32, row_outline))
                        .corner_radius(4)
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            let switch_width = 2.0 * ui.spacing().interact_size.y;
                            let label_width = (ui.available_width()
                                - switch_width
                                - ui.spacing().item_spacing.x)
                                .max(0.0);
                            ui.horizontal(|ui| {
                                ui.vertical(|ui| {
                                    ui.set_width(label_width);
                                    let name_text = RichText::new(&display_name)
                                        .strong()
                                        .size(self.default_font_size);
                                    ui.add(Label::new(name_text).truncate().selectable(false))
                                        .on_hover_text(&display_name);

                                    ui.add_space(2.0);
                                    ui.horizontal_wrapped(|ui| {
                                        if has_suffix_indicator && self.show_load_order_suffix {
                                            self.metadata_chip(
                                                ui,
                                                "_9999999_P",
                                                Color32::from_rgb(180, 180, 180),
                                                Color32::from_rgb(58, 58, 58),
                                                Color32::from_rgb(82, 82, 82),
                                            );
                                        }
                                        let (category_text, category_fill, category_stroke) =
                                            category_colors(&pak_category);
                                        self.metadata_chip(
                                            ui,
                                            &pak_category,
                                            category_text,
                                            category_fill,
                                            category_stroke,
                                        );
                                        if let Some((mods, loses, _, _)) = &conflict {
                                            let (text, fill, stroke) = if *loses {
                                                rgb3((255, 174, 174), (78, 38, 38), (148, 70, 70))
                                            } else {
                                                rgb3((255, 207, 145), (77, 54, 26), (143, 99, 44))
                                            };
                                            let count = mods.len();
                                            let label = format!(
                                                "⚠ {count} conflict{}",
                                                if count == 1 { "" } else { "s" }
                                            );
                                            conflict_chip_rect =
                                                Some(chip(ui, &label, text, fill, stroke).rect);
                                        }
                                        if failure_message.is_some() {
                                            self.metadata_chip(
                                                ui,
                                                status,
                                                ui.visuals().text_color(),
                                                palette.panel,
                                                palette.outline,
                                            );
                                        }
                                        for tag in &tag_list {
                                            let (tag_text, tag_fill, tag_stroke) = tag_colors(tag);
                                            self.metadata_chip(
                                                ui,
                                                &format!("#{tag}"),
                                                tag_text,
                                                tag_fill,
                                                tag_stroke,
                                            );
                                        }
                                        if self.show_char_details
                                            && self.pak_files[i].characteristic
                                                != "Character (Unknown)"
                                        {
                                            let chars = &self.pak_files[i].characteristic;
                                            let (tag_text, tag_fill, tag_stroke) = tag_colors(chars);
                                            self.metadata_chip(
                                                ui,
                                                chars,
                                                tag_text,
                                                tag_fill,
                                                tag_stroke,
                                            );
                                        }
                                    });
                                });

                                ui.scope(|ui| {
                                    let mut enabled = pak_enabled;
                                    ui.visuals_mut().selection = Selection {
                                        bg_fill: LibraryPalette::RIVAL_RED,
                                        stroke: Stroke::new(1.0_f32, LibraryPalette::BONE),
                                    };
                                    let knob_fill =
                                        (!self.pink_theme || enabled).then_some(LibraryPalette::BONE);
                                    let toggler = ios_widget::labeled_toggle_ui(
                                        ui,
                                        &mut enabled,
                                        &format!("Enable {display_name}"),
                                        knob_fill,
                                    );
                                    if toggler.clicked() {
                                        toggler_clicked = true;
                                        let toggled_path = pak_path.clone();
                                        if let Some(new_path) =
                                            Self::toggle_mod_file(&toggled_path, enabled)
                                        {
                                            self.update_tag_path(&toggled_path, &new_path);
                                            if let Err(e) = self.save_state() {
                                                warn!(error = %e, "Failed to save tag path after toggle");
                                            }
                                            let pak_file = &mut self.pak_files[i];
                                            pak_file.path = new_path;
                                            pak_file.enabled = enabled;
                                            if self.current_pak_file_idx == Some(i) {
                                                self.select_mod(i);
                                            }
                                            self.rebuild_conflict_index();
                                        } else {
                                            self.pak_files[i].enabled = !enabled;
                                        }
                                    }
                                    toggler.rect
                                })
                                .inner
                            })
                            .inner
                        });

                    let row_rect = row.response.rect;
                    if is_focused {
                        let corner = row_rect.left_top();
                        ui.painter().add(egui::Shape::convex_polygon(
                            vec![
                                corner,
                                corner + egui::vec2(12.0, 0.0),
                                corner + egui::vec2(0.0, 12.0),
                            ],
                            palette.accent,
                            Stroke::NONE,
                        ));
                    }
                    let clickable_rect = egui::Rect::from_min_max(
                        row_rect.min,
                        egui::pos2(
                            row.inner.left() - ui.spacing().item_spacing.x,
                            row_rect.max.y,
                        ),
                    );

                    let hover_text = match failure_message {
                        Some(message) => format!("{message}\n\n{}", raw_path),
                        None => format!(
                            "View files and details\nCtrl+click or Shift+click to select several mods.\n{}",
                            raw_path
                        ),
                    };
                    // The row's hit area covers its chips, so it shows the conflict card itself
                    // while the pointer is over the conflict chip.
                    let pointer_on_chip = conflict_chip_rect
                        .zip(ui.ctx().pointer_hover_pos())
                        .is_some_and(|(rect, pos)| rect.contains(pos));
                    let row_response = ui
                        .interact(
                            clickable_rect,
                            ui.make_persistent_id(("mod_row", raw_path.as_str())),
                            egui::Sense::click(),
                        )
                        .on_hover_cursor(egui::CursorIcon::PointingHand);
                    let row_response = match (&conflict, pointer_on_chip) {
                        (Some((mods, loses, headline, detail)), true) => {
                            let color = if *loses { palette.accent } else { wins_color };
                            row_response.on_hover_ui(|ui| {
                                conflict_tooltip_ui(ui, headline, color, Some(detail), mods)
                            })
                        }
                        _ => row_response.on_hover_text(hover_text),
                    };

                    row_response.widget_info(|| {
                        egui::WidgetInfo::selected(
                            egui::WidgetType::SelectableLabel,
                            true,
                            is_selected,
                            &display_name,
                        )
                    });
                    if row_response.has_focus() {
                        ui.painter().rect_stroke(
                            clickable_rect.shrink(2.0),
                            3,
                            Stroke::new(2.0_f32, palette.selected_outline),
                            egui::StrokeKind::Inside,
                        );
                    }

                    if row_response.clicked() && !toggler_clicked {
                        let modifiers = ui.input(|input| input.modifiers);
                        self.click_mod_row(i, &visible_order, modifiers);
                    }

                    row_response.context_menu(|ui| {
                        if in_batch {
                            let paths = self.selected_mod_paths();
                            self.show_batch_fix_menu(ui, paths);
                        } else {
                            self.show_mod_context_menu(ui, i, &pak_path, is_iostore);
                        }
                    });
                    ui.add_space(4.0);
                }
            });
    }

    fn metadata_chip(
        &self,
        ui: &mut egui::Ui,
        text: &str,
        text_color: Color32,
        fill: Color32,
        stroke: Color32,
    ) {
        // Composite chips include frame padding even when their labels are truncated.
        if ui.available_size_before_wrap().x < 48.0 {
            ui.end_row();
        }
        egui::Frame::NONE
            .fill(fill)
            .stroke(Stroke::new(1.0_f32, stroke))
            .corner_radius(3)
            .inner_margin(egui::Margin::symmetric(5, 2))
            .show(ui, |ui| {
                ui.add(
                    Label::new(
                        RichText::new(text)
                            .size((self.default_font_size - 5.0).max(10.0))
                            .color(text_color),
                    )
                    .truncate(),
                )
                .on_hover_text(text);
            });
    }

    fn show_mod_context_menu(
        &mut self,
        ui: &mut egui::Ui,
        i: usize,
        pak_path: &Path,
        is_iostore: bool,
    ) {
        self.show_tag_context_menu(ui, pak_path);
        ui.separator();
        if is_iostore {
            let encryption_running = self
                .encryption_worker
                .as_ref()
                .is_some_and(|worker| !worker.is_finished());
            let encrypted = self
                .pak_files
                .get(i)
                .map(|entry| entry.encrypted)
                .unwrap_or(false);
            let response = ui.add_enabled(
                encrypted && self.game_chunk_path.is_some() && !encryption_running,
                Button::new("Decrypt mod"),
            );
            if !encrypted {
                response.clone().on_disabled_hover_text("This mod is not encrypted.");
            } else if self.game_chunk_path.is_none() {
                response.clone().on_disabled_hover_text(
                    "The Marvel Rivals game Paks directory is required to decrypt this mod.",
                );
            }
            if response.clicked() {
                ui.close_menu();
                self.start_encrypt_mods(vec![pak_path.to_path_buf()]);
            }
            ui.separator();
        }
        let stripped = self.pak_files.get(i).is_some_and(|entry| {
            !entry.is_iostore && !entry.metadata_pending && entry.stripped
        });
        if stripped {
            let unstrip_running = self
                .unstrip_worker
                .as_ref()
                .is_some_and(|worker| !worker.is_finished());
            let response = ui.add_enabled(
                self.game_chunk_path.is_some() && !unstrip_running,
                Button::new("Restore file list"),
            );
            if self.game_chunk_path.is_none() {
                response.clone().on_disabled_hover_text(
                    "The Marvel Rivals game Paks directory is required to rebuild the file list.",
                );
            }
            if response.clicked() {
                ui.close_menu();
                self.start_unstrip_mods(vec![pak_path.to_path_buf()]);
            }
            ui.separator();
        }
        ui.add_enabled(false, Button::new("Strip audio mod"))
            .on_disabled_hover_text("Disabled: the game no longer accepts stripped paks.");
        ui.separator();
        if ui.button("Extract pak to directory").clicked() {
            ui.close_menu();
            self.current_pak_file_idx = Some(i);
            self.extract_mod(pak_path, is_iostore);
        }
        if is_iostore && self.game_chunk_path.is_some() {
            if ui.button("To legacy asset").clicked() {
                let dir = rfd::FileDialog::new().pick_folder();
                if let Some(dir) = dir {
                    let Some(game_chunk_path) = self.game_chunk_path.clone() else {
                        warn!("Cannot convert to legacy without a detected game chunk path");
                        return;
                    };
                    #[cfg(all(windows, not(debug_assertions)))]
                    {
                        crate::ensure_console();
                        crate::redirect_stdio();
                    }

                    if let Err(e) = to_legacy_uasset(
                        pak_path.to_path_buf(),
                        dir,
                        game_chunk_path,
                        &AtomicI32::new(0),
                    ) {
                        error!(error = %e, "Failed to convert mod to legacy asset");
                    }
                    #[cfg(all(windows, not(debug_assertions)))]
                    crate::free_console();
                }
            }

            let fix_kawaii_running = self
                .fix_kawaii_worker
                .as_ref()
                .map(|worker| !worker.is_finished())
                .unwrap_or(false);
            egui::CollapsingHeader::new(format!(
                "Hidden mats: {}",
                self.default_hidden_material_mode.label()
            ))
            .id_salt(("default_hidden_material_mode", i))
            .show(ui, |ui| {
                ui.radio_value(
                    &mut self.default_hidden_material_mode,
                    DefaultHiddenMaterialMode::Auto,
                    "Auto",
                );
                ui.radio_value(
                    &mut self.default_hidden_material_mode,
                    DefaultHiddenMaterialMode::Default,
                    "Default",
                );
                ui.radio_value(
                    &mut self.default_hidden_material_mode,
                    DefaultHiddenMaterialMode::Custom,
                    "Custom",
                );
            });
            if self.default_hidden_material_mode == DefaultHiddenMaterialMode::Custom {
                ui.horizontal(|ui| {
                    ui.add(
                        TextEdit::singleline(&mut self.default_hidden_material_bitmap_input)
                            .hint_text("0x0FFF0000,0x0FFF0000,0x0EFB0000")
                            .desired_width(220.0),
                    );
                    if ui.button("Creator").clicked() {
                        self.open_default_hidden_material_bitmap_creator();
                    }
                });
            }

            ui.collapsing("Advanced KawaiiPhysics", |ui| {
                render_kawaii_advanced_options(ui, &mut self.kawaii_advanced_options);
            });

            let fix_paths = vec![pak_path.to_path_buf()];
            if ui.add_enabled(!fix_kawaii_running, Button::new("Scan for experimental fixes")).clicked() {
                ui.close_menu();
                self.scan_mods(fix_paths.clone());
            }
            if ui
                .add_enabled(!fix_kawaii_running, Button::new("Fix KawaiiPhysics"))
                .clicked()
            {
                ui.close_menu();
                self.start_mod_fixes(ModFix::KawaiiPhysics, fix_paths.clone());
            }
            if ui
                .add_enabled(!fix_kawaii_running, Button::new("Patch Hidden Materials"))
                .clicked()
            {
                ui.close_menu();
                self.start_mod_fixes(ModFix::HiddenMaterials, fix_paths.clone());
            }
            if ui
                .add_enabled(!fix_kawaii_running, Button::new("Try experimental fixes"))
                .on_hover_text(ModFix::Experimental.description())
                .clicked()
            {
                ui.close_menu();
                self.start_mod_fixes(ModFix::Experimental, fix_paths);
            }
        } else if is_iostore {
            // These tools read the game's own paks. Say why they're missing instead of
            // silently hiding them when the mod folder isn't inside the game install.
            ui.add_enabled(false, Button::new("Repair and conversion tools"))
                .on_disabled_hover_text(format!(
                    "To legacy asset, KawaiiPhysics and hidden material fixes need the game's \
                     Paks folder. It is found by looking for MarvelGame\\Marvel\\Content\\Paks \
                     above your mod folder, and your mod folder isn't inside it:\n{}\n\n\
                     Point the mod folder at <game>\\MarvelGame\\Marvel\\Content\\Paks\\~mods \
                     (the ~mods folder menu in the toolbar).",
                    self.game_path.display()
                ));
        }
        if ui.button("Delete mod").clicked() {
            if Self::delete_mod_files(pak_path).is_err() {
                return;
            }
            self.remove_all_tags_for_mod(pak_path);
            if let Err(e) = self.save_state() {
                warn!(error = %e, "Failed to save tag cleanup after delete");
            }
            self.current_pak_file_idx = None;
            self.table = None;
            self.selected_pak_details = None;
        }
    }

    fn extract_mod(&mut self, pak_path: &Path, is_iostore: bool) {
        info!(
            mod_name = %pak_path.file_stem().and_then(|stem| stem.to_str()).unwrap_or("<unknown>"),
            is_iostore,
            "Preparing extraction"
        );
        let Some(dir) = rfd::FileDialog::new().pick_folder() else {
            return;
        };
        let mod_name = pak_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("extracted_mod")
            .to_string();
        let to_create = dir.join(&mod_name);
        if let Err(e) = fs::create_dir_all(&to_create) {
            error!(mod_name = %mod_name, error = %e, "Failed to create extraction directory");
            return;
        }

        if pak_path.with_extension("utoc").exists() {
            let Some(game_chunk_path) = self.game_chunk_path.clone() else {
                warn!("Cannot convert IoStore mod to legacy without a detected game chunk path");
                return;
            };

            #[cfg(all(windows, not(debug_assertions)))]
            {
                crate::ensure_console();
                crate::redirect_stdio();
            }
            let result = to_legacy_uasset_fast(
                pak_path.to_path_buf(),
                dir,
                self.game_path.clone(),
                game_chunk_path,
            );
            #[cfg(all(windows, not(debug_assertions)))]
            crate::free_console();
            if let Err(e) = result {
                error!(error = %e, "Failed to fast-convert IoStore mod to legacy asset");
            }
        } else {
            let reader = match Self::open_pak_reader(pak_path) {
                Ok(reader) => reader,
                Err(e) => {
                    error!(mod_name = %mod_name, error = %e, "Failed to open mod for extraction");
                    return;
                }
            };
            let installable_mod = InstallableMod {
                mod_name: mod_name.clone(),
                mod_type: "".to_string(),
                reader: Option::from(reader),
                mod_path: pak_path.to_path_buf(),
                ..Default::default()
            };
            if let Err(e) = extract_pak_to_dir(&installable_mod, to_create) {
                error!(mod_name = %mod_name, error = %e, "Failed to extract mod");
            }
        }
    }

    fn show_tag_context_menu(&mut self, ui: &mut egui::Ui, mod_path: &Path) {
        ui.menu_button("Tags", |ui| {
            ui.horizontal(|ui| {
                ui.label("New:");
                ui.add(
                    TextEdit::singleline(&mut self.new_tag_name)
                        .hint_text("tag name")
                        .desired_width(120.0),
                );
            });
let accent = self.theme_accent();

let create_button = Button::new(RichText::new("Create").color(Color32::WHITE))
    .fill(accent)
    .stroke(Stroke::new(1.0, accent));
            if ui.add(create_button).clicked() {
                let tag = self.new_tag_name.trim().to_string();
                if !tag.is_empty() {
                    self.add_tag_to_mod(mod_path, &tag);
                    self.new_tag_name.clear();
                    if let Err(e) = self.save_state() {
                        warn!(error = %e, "Failed to save tag assignment");
                    }
                    ui.close_menu();
                }
            }

            let catalog = self.tag_catalog.clone();
            for tag in catalog {
                let (text_color, fill, stroke) = tag_colors(&tag);
                let tag_button = Button::new(RichText::new(format!("#{tag}")).color(text_color))
                    .fill(fill)
                    .stroke(Stroke::new(1.0_f32, stroke));
                if ui.add(tag_button).clicked() {
                    self.add_tag_to_mod(mod_path, &tag);
                    if let Err(e) = self.save_state() {
                        warn!(error = %e, "Failed to save tag assignment");
                    }
                    ui.close_menu();
                }
            }
        });

        let tags = self.tags_for_mod(mod_path);
        if !tags.is_empty() {
            ui.menu_button("Remove tag", |ui| {
                for tag in tags {
                    if ui.button(format!("Remove #{tag}")).clicked() {
                        self.remove_tag_from_mod(mod_path, &tag);
                        if let Err(e) = self.save_state() {
                            warn!(error = %e, "Failed to save tag removal");
                        }
                        ui.close_menu();
                    }
                }
            });
        }
    }

    fn open_default_hidden_material_bitmap_creator(&mut self) {
        self.default_hidden_material_mode = DefaultHiddenMaterialMode::Custom;

        let parsed = if self.default_hidden_material_bitmap_input.trim().is_empty() {
            None
        } else {
            parse_default_hidden_material_bitmap_list(&self.default_hidden_material_bitmap_input)
                .ok()
        };

        self.default_hidden_material_creator_lods =
            parsed.unwrap_or_else(|| DEFAULT_HIDDEN_MATERIAL_BITMAPS.to_vec());
        if self.default_hidden_material_creator_lods.is_empty() {
            self.default_hidden_material_creator_lods
                .extend(DEFAULT_HIDDEN_MATERIAL_BITMAPS);
        }

        self.default_hidden_material_creator_slots =
            suggested_hidden_material_slot_count(&self.default_hidden_material_creator_lods);
        self.show_default_hidden_material_bitmap_creator = true;
    }

    fn show_default_hidden_material_bitmap_creator(&mut self, ctx: &egui::Context) {
        if !self.show_default_hidden_material_bitmap_creator {
            return;
        }

        if self.default_hidden_material_creator_lods.is_empty() {
            self.default_hidden_material_creator_lods
                .extend(DEFAULT_HIDDEN_MATERIAL_BITMAPS);
        }
        if self.default_hidden_material_creator_slots == 0 {
            self.default_hidden_material_creator_slots =
                suggested_hidden_material_slot_count(&self.default_hidden_material_creator_lods);
        }

        let mut open = self.show_default_hidden_material_bitmap_creator;
        let mut apply = false;
        egui::Window::new("DefaultHiddenMaterials Bitmap Creator")
            .open(&mut open)
            .resizable(true)
            .default_width(640.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label("Slots");
                    ui.add(
                        egui::DragValue::new(&mut self.default_hidden_material_creator_slots)
                            .range(1..=MAX_DEFAULT_HIDDEN_MATERIAL_SLOTS),
                    );
                    if ui.button("Default").clicked() {
                        self.default_hidden_material_creator_lods =
                            DEFAULT_HIDDEN_MATERIAL_BITMAPS.to_vec();
                        self.default_hidden_material_creator_slots =
                            suggested_hidden_material_slot_count(
                                &self.default_hidden_material_creator_lods,
                            );
                    }
                    if ui.button("Clear").clicked() {
                        for mask in &mut self.default_hidden_material_creator_lods {
                            *mask = 0;
                        }
                    }
                    if ui.button("Add LOD").clicked() {
                        let mask = self
                            .default_hidden_material_creator_lods
                            .last()
                            .copied()
                            .unwrap_or(0);
                        self.default_hidden_material_creator_lods.push(mask);
                    }
                    if ui
                        .add_enabled(
                            self.default_hidden_material_creator_lods.len() > 1,
                            Button::new("Remove LOD"),
                        )
                        .clicked()
                    {
                        self.default_hidden_material_creator_lods.pop();
                    }
                });

                ui.label(
                    "Checked = true = hidden by default. Unchecked = false = visible by default.",
                );
                ui.separator();

                ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                    for (lod_idx, mask) in self
                        .default_hidden_material_creator_lods
                        .iter_mut()
                        .enumerate()
                    {
                        ui.horizontal(|ui| {
                            ui.strong(format!("LOD{lod_idx}"));
                            ui.monospace(format!("0x{mask:016X}"));
                        });

                        for base in (0..self.default_hidden_material_creator_slots).step_by(8) {
                            ui.horizontal(|ui| {
                                let end =
                                    (base + 8).min(self.default_hidden_material_creator_slots);
                                for slot in base..end {
                                    let bit = 1u64 << slot;
                                    let mut hidden = (*mask & bit) != 0;
                                    let response = ui.checkbox(&mut hidden, slot.to_string());
                                    if response.changed() {
                                        if hidden {
                                            *mask |= bit;
                                        } else {
                                            *mask &= !bit;
                                        }
                                    }
                                }
                            });
                        }
                        ui.add_space(8.0);
                    }
                });

                ui.separator();
                ui.horizontal(|ui| {
                    ui.label("Output");
                    let mut output = format_default_hidden_material_bitmaps(
                        &self.default_hidden_material_creator_lods,
                    );
                    ui.add(
                        TextEdit::singleline(&mut output)
                            .desired_width(360.0)
                            .interactive(false),
                    );
                    if ui.button("Apply").clicked() {
                        apply = true;
                    }
                });
            });

        if apply {
            self.default_hidden_material_bitmap_input =
                format_default_hidden_material_bitmaps(&self.default_hidden_material_creator_lods);
            self.default_hidden_material_mode = DefaultHiddenMaterialMode::Custom;
            open = false;
        }
        self.show_default_hidden_material_bitmap_creator = open;
    }

    fn category_options(&self) -> Vec<String> {
        let mut categories = self
            .pak_files
            .iter()
            .map(|entry| entry.category.clone())
            .filter(|category| category != "Pending")
            .collect::<Vec<_>>();
        categories.sort();
        categories.dedup();
        categories
    }

    fn tags_for_mod(&self, mod_path: &Path) -> Vec<String> {
        self.mod_tags
            .iter()
            .find(|assignment| same_mod_identity(&assignment.path, mod_path))
            .map(|assignment| assignment.tags.clone())
            .unwrap_or_default()
    }

    fn add_tag_to_mod(&mut self, mod_path: &Path, tag: &str) {
        let tag = tag.trim();
        if tag.is_empty() {
            return;
        }

        if !self.tag_catalog.iter().any(|existing| existing == tag) {
            self.tag_catalog.push(tag.to_string());
            self.tag_catalog.sort();
        }

        if let Some(assignment) = self
            .mod_tags
            .iter_mut()
            .find(|assignment| same_mod_identity(&assignment.path, mod_path))
        {
            if !assignment.tags.iter().any(|existing| existing == tag) {
                assignment.tags.push(tag.to_string());
                assignment.tags.sort();
            }
            return;
        }

        self.mod_tags.push(ModTagAssignment {
            path: mod_path.to_path_buf(),
            tags: vec![tag.to_string()],
        });
    }

    fn remove_tag_from_mod(&mut self, mod_path: &Path, tag: &str) {
        if let Some(assignment) = self
            .mod_tags
            .iter_mut()
            .find(|assignment| same_mod_identity(&assignment.path, mod_path))
        {
            assignment.tags.retain(|existing| existing != tag);
        }
        self.mod_tags
            .retain(|assignment| !assignment.tags.is_empty());
    }

    fn remove_all_tags_for_mod(&mut self, mod_path: &Path) {
        self.mod_tags
            .retain(|assignment| !same_mod_identity(&assignment.path, mod_path));
    }

    fn update_tag_path(&mut self, old_path: &Path, new_path: &Path) {
        if let Some(assignment) = self
            .mod_tags
            .iter_mut()
            .find(|assignment| same_mod_identity(&assignment.path, old_path))
        {
            assignment.path = new_path.to_path_buf();
        }
    }
    fn config_path() -> PathBuf {
        let mut path = dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("repak_manager");
        if !path.exists() {
            if let Err(e) = fs::create_dir_all(&path) {
                warn!(
                    error = %e,
                    "Failed to create config directory"
                );
            } else {
                debug!("Created config directory");
            }
        }

        path.push("repak_mod_manager.json");

        path
    }

    #[instrument(skip(ctx))]
    pub fn load(ctx: &eframe::CreationContext, path_reset: bool) -> std::io::Result<Self> {
        egui_extras::install_image_loaders(&ctx.egui_ctx);
        let (tx, rx) = channel();
        let (kawaii_tx, kawaii_rx) = channel();
        register_kawaii_runtime_error_sender(kawaii_tx);
        let path = Self::config_path();
        let mut persist_config = false;
        let mut shit = if path.exists() {
            info!("Loading config");
            let data = fs::read_to_string(path)?;
            let mut config: Self = serde_json::from_str(&data)?;

            if path_reset {
                info!("--path-reset requested; forcing Steam path detection");
                if let Some(path) = find_marvel_rivals() {
                    let mods_path = path.join("~mods").clean();
                    if let Err(e) = fs::create_dir_all(&mods_path) {
                        warn!(
                            error = %e,
                            "Failed to create detected mods directory"
                        );
                    } else {
                        info!(
                            detected_mods_path_exists = mods_path.exists(),
                            "Using detected Steam mods path"
                        );
                    }
                    config.game_path = mods_path;
                    persist_config = true;
                } else {
                    warn!(
                        "Steam install was not detected during --path-reset; keeping configured path"
                    );
                }
            }

            debug!("Setting custom style");
            setup_custom_style(&ctx.egui_ctx, config.pink_theme);
            debug!("Setting font size: {}", config.default_font_size);
            set_custom_font_size(&ctx.egui_ctx, config.default_font_size);

            config.set_game_pakchunk_path();
            let mut show_welcome = false;
            if let Some(ref version) = config.version {
                if version != VERSION {
                    show_welcome = true;
                }
            } else {
                show_welcome = true;
            }
            config.version = Option::from(VERSION.to_string());
            config.hide_welcome = !show_welcome;
            config.welcome_screen = Some(ShowWelcome {});
            config.receiver = Some(rx);
            config.watcher_tx = Some(tx.clone());
            config.kawaii_runtime_receiver = Some(kawaii_rx);

            Ok(config)
        } else {
            info!("First launch creating config");
            let mut x = Self::new(ctx);
            x.welcome_screen = Some(ShowWelcome {});
            x.hide_welcome = false;
            x.receiver = Some(rx);
            x.watcher_tx = Some(tx.clone());
            x.kawaii_runtime_receiver = Some(kawaii_rx);
            Ok(x)
        };

        if let Ok(ref mut shit) = shit {
            shit.repair_unsupported_companion_paks_on_startup();
            shit.restart_game_path_watcher();
            shit.collect_pak_files();
            if persist_config {
                if let Err(e) = shit.save_state() {
                    warn!(error = %e, "Failed to persist --path-reset path update to config");
                }
            }
        }

        shit
    }
    fn save_state(&self) -> std::io::Result<()> {
        let path = Self::config_path();
        let json = serde_json::to_string_pretty(self)?;
        info!("Saving config");
        fs::write(path, json)?;
        Ok(())
    }

    fn start_update_check(&mut self, show_checking_window: bool) {
        if self.update_check_started && !show_checking_window {
            return;
        }

        self.update_check_started = true;
        let (tx, rx) = channel();
        self.update_receiver = Some(rx);
        if show_checking_window {
            self.update_state = UpdateUiState::Checking;
        }

        thread::spawn(move || {
            let result = crate::updater::check_for_update(VERSION);
            let _ = tx.send(crate::updater::UpdateMessage::CheckFinished(result));
        });
    }

    fn start_update_install(&mut self, update: crate::updater::AvailableUpdate) {
        let (tx, rx) = channel();
        self.update_receiver = Some(rx);
        self.update_state = UpdateUiState::Installing {
            update: update.clone(),
            log: vec![format!("Starting update to v{}", update.latest_version)],
        };

        thread::spawn(move || {
            let result = crate::updater::download_and_prepare_update(update, tx.clone());
            let _ = tx.send(crate::updater::UpdateMessage::InstallFinished(result));
        });
    }

    fn start_self_contained_switch(&mut self) {
        let (tx, rx) = channel();
        self.update_receiver = Some(rx);
        self.update_state = UpdateUiState::Checking;

        thread::spawn(move || {
            let result = crate::updater::check_for_self_contained_repak_gui(VERSION).map(Some);
            let _ = tx.send(crate::updater::UpdateMessage::CheckFinished(result));
        });
    }

    fn process_update_messages(&mut self, ctx: &egui::Context) {
        let Some(receiver) = &self.update_receiver else {
            return;
        };

        let messages = receiver.try_iter().collect::<Vec<_>>();
        if messages.is_empty() {
            return;
        }

        for message in messages {
            match message {
                crate::updater::UpdateMessage::CheckFinished(result) => match result {
                    Ok(Some(update)) => {
                        info!(
                            current = %update.current_version,
                            latest = %update.latest_version,
                            asset = %update.asset_name,
                            "Update available"
                        );
                        self.update_state = UpdateUiState::Available(update);
                    }
                    Ok(None) => {
                        if matches!(self.update_state, UpdateUiState::Checking) {
                            self.update_state = UpdateUiState::Restarting(
                                "Repak is already up to date.".to_string(),
                            );
                        }
                    }
                    Err(error) => {
                        warn!(error = %error, "Update check failed");
                        if matches!(self.update_state, UpdateUiState::Checking) {
                            self.update_state = UpdateUiState::Failed {
                                update: None,
                                error,
                                log: Vec::new(),
                            };
                        }
                    }
                },
                crate::updater::UpdateMessage::InstallProgress(message) => {
                    if let UpdateUiState::Installing { log, .. } = &mut self.update_state {
                        log.push(message);
                    }
                }
                crate::updater::UpdateMessage::InstallFinished(result) => match result {
                    Ok(prepared) => {
                        if let Err(e) = self.save_state() {
                            warn!(error = %e, "Failed to save state before applying update");
                        }

                        match crate::updater::spawn_replace_and_restart(&prepared) {
                            Ok(()) => {
                                self.update_state = UpdateUiState::Restarting(
                                    "Update downloaded. Repak will close, replace itself, and restart."
                                        .to_string(),
                                );
                                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                            }
                            Err(error) => {
                                let update = if let UpdateUiState::Installing { update, .. } =
                                    &self.update_state
                                {
                                    Some(update.clone())
                                } else {
                                    None
                                };
                                self.update_state = UpdateUiState::Failed {
                                    update,
                                    error,
                                    log: Vec::new(),
                                };
                            }
                        }
                    }
                    Err(error) => {
                        let (update, log) =
                            if let UpdateUiState::Installing { update, log } = &self.update_state {
                                (Some(update.clone()), log.clone())
                            } else {
                                (None, Vec::new())
                            };
                        self.update_state = UpdateUiState::Failed { update, error, log };
                    }
                },
            }
        }

        ctx.request_repaint();
    }

    fn process_kawaii_runtime_messages(&mut self, ctx: &egui::Context) {
        let Some(receiver) = &self.kawaii_runtime_receiver else {
            return;
        };

        let messages = receiver.try_iter().collect::<Vec<_>>();
        if messages.is_empty() {
            return;
        }

        if let Some(error) = messages.last() {
            self.kawaii_runtime_state = KawaiiRuntimeUiState::Choices {
                error: error.clone(),
            };
            ctx.request_repaint();
        }
    }

    fn process_fix_kawaii_worker(&mut self, ctx: &egui::Context) {
        if self.show_fix_kawaii_terminal {
            let install_done = self.fix_kawaii_progress.load(Ordering::SeqCst) == -255;
            if !crate::install_terminal::show_install_terminal(ctx, install_done) {
                self.show_fix_kawaii_terminal = false;
            }
        }

        let worker_finished = self
            .fix_kawaii_worker
            .as_ref()
            .map(|worker| worker.is_finished())
            .unwrap_or(false);
        if !worker_finished {
            return;
        }

        let Some(worker) = self.fix_kawaii_worker.take() else {
            return;
        };

        match worker.join() {
            Ok(results) => {
                let failures = results
                    .iter()
                    .filter_map(|(name, result)| result.as_ref().err().map(|e| (name, e)))
                    .collect::<Vec<_>>();
                for (name, error) in &failures {
                    error!(mod_name = %name, error = %error, "Failed to patch installed IoStore mod");
                }
                let fixed = results.len() - failures.len();
                info!(fixed, failed = failures.len(), "Finished patching installed IoStore mods");
                if fixed > 0 {
                    self.collect_pak_files();
                }
                match (results.len(), failures.as_slice()) {
                    // One mod: keep the detailed single-mod error dialog.
                    (1, [(_, error)]) => show_mod_patch_error(error),
                    (1, _) | (0, _) => {}
                    (total, failures) => {
                        let mut description = format!("Fixed {fixed} of {total} mods.");
                        if !failures.is_empty() {
                            description.push_str("\n\nFailed:");
                            for (name, error) in failures {
                                description.push_str(&format!("\n• {name}: {error}"));
                            }
                        }
                        rfd::MessageDialog::new()
                            .set_buttons(MessageButtons::Ok)
                            .set_level(if failures.is_empty() {
                                rfd::MessageLevel::Info
                            } else {
                                rfd::MessageLevel::Warning
                            })
                            .set_title("Batch fix finished")
                            .set_description(description)
                            .show();
                    }
                }
            }
            Err(_) => {
                show_mod_patch_error("Mod patch worker panicked");
                error!("Mod patch worker panicked");
            }
        }
        self.fix_kawaii_progress.store(-255, Ordering::SeqCst);
        ctx.request_repaint();
    }

    fn fix_running(&self) -> bool {
        self.fix_kawaii_worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
    }

    /// Runs `fix` on each IoStore mod in `paths`, one after another. A failure is recorded
    /// and the batch continues; results are reported when the worker finishes.
    fn start_mod_fixes(&mut self, fix: ModFix, paths: Vec<PathBuf>) {
        if self.fix_running() {
            return;
        }
        let paths = paths
            .into_iter()
            .filter(|path| {
                self.pak_files
                    .iter()
                    .any(|entry| entry.is_iostore && same_mod_identity(&entry.path, path))
            })
            .collect::<Vec<_>>();
        if paths.is_empty() {
            return;
        }
        let Some(game_chunk_path) = self.game_chunk_path.clone() else {
            warn!(?fix, "Cannot fix mods without a detected game chunk path");
            return;
        };
        let bitmaps = match fix {
            ModFix::KawaiiPhysics => None,
            ModFix::HiddenMaterials | ModFix::Experimental => {
                let mode = if fix == ModFix::Experimental {
                    DefaultHiddenMaterialMode::Auto
                } else {
                    self.default_hidden_material_mode
                };
                match parse_default_hidden_material_bitmaps(
                    mode,
                    &self.default_hidden_material_bitmap_input,
                ) {
                    Ok(bitmaps) => bitmaps,
                    Err(error) => {
                        rfd::MessageDialog::new()
                            .set_buttons(MessageButtons::Ok)
                            .set_title("Invalid bitmap")
                            .set_description(error)
                            .show();
                        return;
                    }
                }
            }
        };
        self.update_kawaii_usmap_if_needed(true);
        let Some(kawaii_physics_usmap) = self.kawaii_physics_usmap.clone() else {
            rfd::MessageDialog::new()
                .set_buttons(MessageButtons::Ok)
                .set_title("Missing mapping file")
                .set_description(format!(
                    "Select a KawaiiPhysics unversioned mapping file before running {}.",
                    fix.label()
                ))
                .show();
            return;
        };
        let mods = paths
            .iter()
            .map(|path| self.fix_target_mod(path, fix))
            .collect::<Vec<_>>();

        crate::install_terminal::clear_terminal();
        self.show_fix_kawaii_terminal = true;
        self.fix_kawaii_progress = Arc::new(AtomicI32::new(0));
        #[cfg(windows)]
        if crate::has_attached_console() {
            crate::redirect_stdio();
        }

        let game_path = self.game_path.clone();
        let progress = self.fix_kawaii_progress.clone();
        let backup = self.make_backups;
        info!(?fix, mods = mods.len(), "Starting mod fix worker");
        self.fix_kawaii_worker = Some(thread::spawn(move || {
            let chunk = Some(game_chunk_path);
            let usmap = Some(kawaii_physics_usmap);
            let results = mods
                .iter()
                .map(|installable_mod| {
                    let result = match fix {
                        ModFix::KawaiiPhysics => fix_installed_iostore_kawaii_physics(
                            installable_mod,
                            &game_path,
                            progress.clone(),
                            &chunk,
                            &usmap,
                            backup,
                        ),
                        ModFix::HiddenMaterials | ModFix::Experimental => {
                            patch_installed_iostore_default_hidden_materials(
                                installable_mod,
                                &game_path,
                                progress.clone(),
                                &chunk,
                                &usmap,
                                bitmaps.as_deref(),
                                backup,
                            )
                        }
                    };
                    (installable_mod.mod_name.clone(), result.map_err(|e| e.to_string()))
                })
                .collect();
            progress.store(-255, Ordering::SeqCst);
            results
        }));
    }

    fn fix_target_mod(&self, pak_path: &Path, fix: ModFix) -> InstallableMod {
        InstallableMod {
            mod_name: pak_path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("fixed_mod")
                .to_string(),
            mod_type: "".to_string(),
            repak: false,
            kawaii_porter: fix == ModFix::KawaiiPhysics,
            kawaii_options: self.kawaii_advanced_options.clone(),
            default_hidden_material_patch: fix != ModFix::KawaiiPhysics,
            experimental_fixes: fix == ModFix::Experimental,
            repair_inputs: None,
            is_dir: false,
            reader: None,
            mod_path: pak_path.to_path_buf(),
            mount_point: "../../../".to_string(),
            path_hash_seed: "00000000".to_string(),
            compression: repak::Compression::Oodle,
            total_files: 1,
            iostore: true,
            is_archived: false,
            enabled: true,
            obfuscated: false,
            encrypted: false,
            strip_audio: false,
            strip_blockers: Vec::new(),
            extracted_archive_dir: None,
        }
    }

    fn installed_iostore_mod(&self, path: &Path) -> Option<InstallableMod> {
        let entry = self
            .pak_files
            .iter()
            .find(|entry| same_mod_identity(&entry.path, path))?;
        if !entry.is_iostore {
            return None;
        }

        Some(InstallableMod {
            mod_name: entry
                .path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .unwrap_or("decrypted_mod")
                .to_string(),
            mod_type: entry.characteristic.clone(),
            repak: false,
            kawaii_porter: false,
            kawaii_options: KawaiiPhysicsAdvancedOptions::default(),
            default_hidden_material_patch: false,
            experimental_fixes: false,
            repair_inputs: None,
            is_dir: false,
            path_hash_seed: "00000000".to_string(),
            mount_point: "../../../".to_string(),
            compression: repak::Compression::Oodle,
            reader: None,
            mod_path: entry.path.clone(),
            total_files: entry.file_count.unwrap_or(1).max(1),
            iostore: true,
            is_archived: false,
            enabled: entry.enabled,
            // Repack without encryption/obfuscation: the game no longer loads them.
            obfuscated: false,
            encrypted: false,
            strip_audio: false,
            strip_blockers: Vec::new(),
            extracted_archive_dir: None,
        })
    }

    fn start_encrypt_mods(&mut self, paths: Vec<PathBuf>) {
        if self
            .encryption_worker
            .as_ref()
            .is_some_and(|worker| !worker.is_finished())
        {
            return;
        }

        let Some(game_chunk_path) = self.game_chunk_path.clone() else {
            self.encryption_state = EncryptionUiState::Failed {
                mods: paths,
                error: "The Marvel Rivals game Paks directory could not be found.".to_string(),
            };
            return;
        };
        let mods = paths
            .iter()
            .filter_map(|path| self.installed_iostore_mod(path))
            .collect::<Vec<_>>();
        if mods.is_empty() {
            return;
        }

        let displayed_paths = mods
            .iter()
            .map(|installable| installable.mod_path.clone())
            .collect::<Vec<_>>();
        let mod_directory = self.game_path.clone();
        let progress = Arc::new(AtomicI32::new(0));
        self.encryption_state = EncryptionUiState::Encrypting(displayed_paths);
        self.encryption_prompt_evaluated = true;
        crate::install_terminal::clear_terminal();
        #[cfg(windows)]
        if crate::has_attached_console() {
            crate::redirect_stdio();
        }
        info!(
            mod_count = mods.len(),
            "Starting decryption repack with terminal progress"
        );

        let backup = self.make_backups;
        self.encryption_worker = Some(thread::spawn(move || {
            for installable in mods {
                encrypt_installed_iostore_mod(
                    &installable,
                    &mod_directory,
                    progress.clone(),
                    &Some(game_chunk_path.clone()),
                    backup,
                )
                .map_err(|error| format!("Failed to decrypt {}: {error}", installable.mod_name))?;
            }
            progress.store(-255, Ordering::SeqCst);
            Ok(())
        }));
    }

    fn process_encryption_worker(&mut self, ctx: &egui::Context) {
        let worker_finished = self
            .encryption_worker
            .as_ref()
            .is_some_and(|worker| worker.is_finished());

        if matches!(self.encryption_state, EncryptionUiState::Encrypting(_)) {
            crate::install_terminal::show_install_terminal(ctx, worker_finished);
        }

        if !worker_finished {
            return;
        }

        let Some(worker) = self.encryption_worker.take() else {
            return;
        };
        let attempted = match &self.encryption_state {
            EncryptionUiState::Encrypting(mods) => mods.clone(),
            _ => Vec::new(),
        };
        match worker.join() {
            Ok(Ok(())) => {
                info!(
                    mod_count = attempted.len(),
                    "Finished decrypting installed IoStore mods"
                );
                self.encryption_state = EncryptionUiState::Hidden;
            }
            Ok(Err(error)) => {
                error!(error = %error, "Failed to decrypt installed IoStore mods");
                self.encryption_state = EncryptionUiState::Failed {
                    mods: attempted,
                    error,
                };
            }
            Err(_) => {
                self.encryption_state = EncryptionUiState::Failed {
                    mods: attempted,
                    error: "The decryption worker panicked.".to_string(),
                };
            }
        }
        self.collect_pak_files();
        ctx.request_repaint();
    }

    fn maybe_show_encryption_prompt(&mut self) {
        if self.encryption_prompt_evaluated
            || self.metadata_receiver.is_some()
            || !matches!(self.update_state, UpdateUiState::Idle)
        {
            return;
        }
        self.encryption_prompt_evaluated = true;
        let affected = self
            .pak_files
            .iter()
            .filter(|entry| {
                entry.is_iostore && entry.encrypted
            })
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        if !affected.is_empty() {
            self.encryption_state = EncryptionUiState::Available(affected);
        }
    }

    fn show_encryption_window(&mut self, ctx: &egui::Context) {
        if !matches!(self.update_state, UpdateUiState::Idle) {
            return;
        }

        enum EncryptionAction {
            Start(Vec<PathBuf>),
            Dismiss,
        }

        let snapshot = self.encryption_state.clone();
        let mut action = None;
        match snapshot {
            EncryptionUiState::Hidden => return,
            EncryptionUiState::Available(mods) => {
                let window_size = update_window_size(ctx);
                egui::Window::new("Encrypted mods found")
                    .collapsible(false)
                    .resizable(false)
                    .fixed_size(window_size)
                    .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .frame(update_window_frame(ctx))
                    .show(ctx, |ui| {
                        let (left_width, right_width, scroll_height) = update_window_layout(ui);
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.set_width(left_width);
                                ui.heading("Encrypted mods detected");
                                ui.add_space(8.0);
                                ui.add(Label::new(ENCRYPTION_REQUIRED_MESSAGE).wrap());
                                ui.add_space(12.0);
                                if ui
                                    .add_sized(
                                        [left_width, 30.0],
                                        Button::new(
                                            RichText::new("Repair all (remove encryption)").color(Color32::WHITE),
                                        )
                                        .fill(self.theme_accent()),
                                    )
                                    .clicked()
                                {
                                    action = Some(EncryptionAction::Start(mods.clone()));
                                }
                                if ui
                                    .add_sized([left_width, 28.0], Button::new("Not now"))
                                    .clicked()
                                {
                                    action = Some(EncryptionAction::Dismiss);
                                }
                            });

                            ui.separator();
                            ui.vertical(|ui| {
                                ui.set_width(right_width);
                                ui.heading("Affected mods");
                                ui.add_space(8.0);
                                ScrollArea::vertical()
                                    .id_salt("encryption_candidates")
                                    .max_height(scroll_height)
                                    .show(ui, |ui| {
                                        for path in &mods {
                                            ui.horizontal(|ui| {
                                                ui.add(
                                                    Label::new(
                                                        path.file_stem()
                                                            .and_then(|stem| stem.to_str())
                                                            .unwrap_or("Unknown mod"),
                                                    )
                                                    .truncate(),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        if ui.button("Decrypt").clicked() {
                                                            action = Some(EncryptionAction::Start(
                                                                vec![path.clone()],
                                                            ));
                                                        }
                                                    },
                                                );
                                            });
                                            ui.separator();
                                        }
                                    });
                            });
                        });
                    });
            }
            EncryptionUiState::Encrypting(_) => {}
            EncryptionUiState::Failed { mods, error } => {
                egui::Window::new("Decryption failed")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .frame(update_window_frame(ctx))
                    .show(ctx, |ui| {
                        ui.add(
                            Label::new(
                                RichText::new(&error).color(prompt_error_color(ctx)),
                            )
                            .wrap(),
                        );
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if !mods.is_empty() && ui.button("Try again").clicked() {
                                action = Some(EncryptionAction::Start(mods.clone()));
                            }
                            if ui.button("Close").clicked() {
                                action = Some(EncryptionAction::Dismiss);
                            }
                        });
                    });
            }
        }

        match action {
            Some(EncryptionAction::Start(mods)) => self.start_encrypt_mods(mods),
            Some(EncryptionAction::Dismiss) => self.encryption_state = EncryptionUiState::Hidden,
            None => {}
        }
    }
    fn start_unstrip_mods(&mut self, paths: Vec<PathBuf>) {
        if paths.is_empty()
            || self
                .unstrip_worker
                .as_ref()
                .is_some_and(|worker| !worker.is_finished())
        {
            return;
        }
        if self.game_chunk_path.is_none() {
            self.unstrip_state = UnstripUiState::Failed {
                mods: paths,
                error: "The Marvel Rivals game Paks directory could not be found.".to_string(),
            };
            return;
        }
        info!(mod_count = paths.len(), "Restoring file lists of stripped mods");
        self.unstrip_state = UnstripUiState::Running(paths.clone());
        self.unstrip_prompt_evaluated = true;
        let backup = self.make_backups;
        self.unstrip_worker = Some(thread::spawn(move || {
            for path in paths {
                crate::install_mod::install_mod_logic::pak_files::unstrip_installed_pak(
                    &path, backup,
                )
                .map_err(|error| {
                    format!(
                        "Failed to restore the file list of {}: {error}",
                        path.file_stem()
                            .and_then(|stem| stem.to_str())
                            .unwrap_or("mod")
                    )
                })?;
            }
            Ok(())
        }));
    }

    fn process_unstrip_worker(&mut self, ctx: &egui::Context) {
        let Some(worker) = self.unstrip_worker.as_ref() else {
            return;
        };
        if !worker.is_finished() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            return;
        }
        let Some(worker) = self.unstrip_worker.take() else {
            return;
        };
        let attempted = match &self.unstrip_state {
            UnstripUiState::Running(mods) => mods.clone(),
            _ => Vec::new(),
        };
        self.unstrip_state = match worker.join() {
            Ok(Ok(())) => {
                info!(mod_count = attempted.len(), "Restored file lists of stripped mods");
                UnstripUiState::Hidden
            }
            Ok(Err(error)) => {
                error!(error = %error, "Failed to restore stripped mods");
                UnstripUiState::Failed {
                    mods: attempted,
                    error,
                }
            }
            Err(_) => UnstripUiState::Failed {
                mods: attempted,
                error: "The file list restore worker panicked.".to_string(),
            },
        };
        self.collect_pak_files();
        ctx.request_repaint();
    }

    fn maybe_show_unstrip_prompt(&mut self) {
        // Wait for the encryption prompt so the two never stack on top of each other.
        if self.unstrip_prompt_evaluated
            || self.metadata_receiver.is_some()
            || !matches!(self.update_state, UpdateUiState::Idle)
            || !matches!(self.encryption_state, EncryptionUiState::Hidden)
            || self.encryption_worker.is_some()
        {
            return;
        }
        self.unstrip_prompt_evaluated = true;
        let affected = self
            .pak_files
            .iter()
            .filter(|entry| !entry.is_iostore && !entry.metadata_pending && entry.stripped)
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        if !affected.is_empty() {
            self.unstrip_state = UnstripUiState::Available(affected);
        }
    }

    fn show_unstrip_window(&mut self, ctx: &egui::Context) {
        if !matches!(self.update_state, UpdateUiState::Idle) {
            return;
        }
        enum UnstripAction {
            Start(Vec<PathBuf>),
            Dismiss,
        }
        let snapshot = self.unstrip_state.clone();
        let mut action = None;
        match snapshot {
            UnstripUiState::Hidden => return,
            UnstripUiState::Available(mods) => {
                let window_size = update_window_size(ctx);
                egui::Window::new("Stripped mods found")
                    .collapsible(false)
                    .resizable(false)
                    .fixed_size(window_size)
                    .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .frame(update_window_frame(ctx))
                    .show(ctx, |ui| {
                        let (left_width, right_width, scroll_height) = update_window_layout(ui);
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.set_width(left_width);
                                ui.heading("Stripped mods detected");
                                ui.add_space(8.0);
                                ui.add(Label::new(STRIPPED_PAK_MESSAGE).wrap());
                                ui.add_space(12.0);
                                if ui
                                    .add_sized(
                                        [left_width, 30.0],
                                        Button::new(
                                            RichText::new("Repair all (restore file lists)")
                                                .color(Color32::WHITE),
                                        )
                                        .fill(self.theme_accent()),
                                    )
                                    .clicked()
                                {
                                    action = Some(UnstripAction::Start(mods.clone()));
                                }
                                if ui
                                    .add_sized([left_width, 28.0], Button::new("Not now"))
                                    .clicked()
                                {
                                    action = Some(UnstripAction::Dismiss);
                                }
                            });
                            ui.separator();
                            ui.vertical(|ui| {
                                ui.set_width(right_width);
                                ui.heading("Affected mods");
                                ui.add_space(8.0);
                                ScrollArea::vertical()
                                    .id_salt("unstrip_candidates")
                                    .max_height(scroll_height)
                                    .show(ui, |ui| {
                                        for path in &mods {
                                            ui.horizontal(|ui| {
                                                ui.add(
                                                    Label::new(
                                                        path.file_stem()
                                                            .and_then(|stem| stem.to_str())
                                                            .unwrap_or("Unknown mod"),
                                                    )
                                                    .truncate(),
                                                );
                                                ui.with_layout(
                                                    egui::Layout::right_to_left(Align::Center),
                                                    |ui| {
                                                        if ui.button("Repair").clicked() {
                                                            action = Some(UnstripAction::Start(
                                                                vec![path.clone()],
                                                            ));
                                                        }
                                                    },
                                                );
                                            });
                                            ui.separator();
                                        }
                                    });
                            });
                        });
                    });
            }
            UnstripUiState::Running(mods) => {
                egui::Window::new("Restoring file lists")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .frame(update_window_frame(ctx))
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(format!("Rebuilding file lists for {} mod(s)...", mods.len()));
                        });
                    });
            }
            UnstripUiState::Failed { mods, error } => {
                egui::Window::new("Restoring file lists failed")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .frame(update_window_frame(ctx))
                    .show(ctx, |ui| {
                        ui.add(
                            Label::new(RichText::new(&error).color(prompt_error_color(ctx)))
                                .wrap(),
                        );
                        ui.add_space(12.0);
                        ui.horizontal(|ui| {
                            if !mods.is_empty() && ui.button("Try again").clicked() {
                                action = Some(UnstripAction::Start(mods.clone()));
                            }
                            if ui.button("Close").clicked() {
                                action = Some(UnstripAction::Dismiss);
                            }
                        });
                    });
            }
        }
        match action {
            Some(UnstripAction::Start(mods)) => self.start_unstrip_mods(mods),
            Some(UnstripAction::Dismiss) => self.unstrip_state = UnstripUiState::Hidden,
            None => {}
        }
    }

    fn theme_accent(&self) -> Color32 {
        if self.pink_theme {
            PINK
        } else {
            RED
        }
    }
    fn show_kawaii_runtime_window(&mut self, ctx: &egui::Context) {
        enum KawaiiAction {
            InstallDotNet,
            ShowLinuxCommands,
            SwitchSelfContained,
            Back,
            Dismiss,
        }

        let snapshot = self.kawaii_runtime_state.clone();
        let mut action = None;

        match snapshot {
            KawaiiRuntimeUiState::Hidden => return,
            KawaiiRuntimeUiState::Choices { error } => {
                let window_size = egui::vec2(
                    (ctx.screen_rect().width() * 0.56).clamp(560.0, 760.0),
                    440.0,
                );
                egui::Window::new("KawaiiPhysics needs .NET")
                    .collapsible(false)
                    .movable(false)
                    .resizable(false)
                    .fixed_size(window_size)
                    .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .frame(kawaii_runtime_window_frame(ctx))
                    .show(ctx, |ui| {
                        ui.heading("KawaiiPhysics could not start");
                        ui.add_space(8.0);
                        ui.add(Label::new("The normal repak-gui build uses your local .NET runtime for KawaiiPhysics porting. You can install .NET, view Linux package commands, or switch this app to the self-contained build.").wrap());
                        ui.add_space(12.0);

                        ui.horizontal_wrapped(|ui| {
                            if ui
                                .add_sized(
                                    [220.0, 30.0],
                                    Button::new("Install .NET on Windows"),
                                )
                                .clicked()
                            {
                                action = Some(KawaiiAction::InstallDotNet);
                            }
                            if ui
                                .add_sized([200.0, 30.0], Button::new("Show Linux commands"))
                                .clicked()
                            {
                                action = Some(KawaiiAction::ShowLinuxCommands);
                            }
                            if ui
                                .add_sized(
                                    [240.0, 30.0],
                                    Button::new(
                                        RichText::new("Switch to self-contained repak-gui")
                                            .color(Color32::WHITE),
                                    )
                                    .fill(self.theme_accent()),
                                )
                                .clicked()
                            {
                                action = Some(KawaiiAction::SwitchSelfContained);
                            }
                        });

                        ui.add_space(12.0);
                        ui.separator();
                        ui.add_space(8.0);
                        ui.label(RichText::new("Original error").strong());
                        ScrollArea::vertical()
                            .id_salt("kawaii_runtime_error")
                            .max_height(130.0)
                            .show(ui, |ui| {
                                ui.monospace(error);
                            });

                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                action = Some(KawaiiAction::Dismiss);
                            }
                        });
                    });
            }
            KawaiiRuntimeUiState::LinuxCommands { error } => {
                let window_size = egui::vec2(
                    (ctx.screen_rect().width() * 0.58).clamp(580.0, 780.0),
                    500.0,
                );
                egui::Window::new("Linux .NET runtime commands")
                    .collapsible(false)
                    .movable(false)
                    .resizable(false)
                    .fixed_size(window_size)
                    .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .frame(kawaii_runtime_window_frame(ctx))
                    .show(ctx, |ui| {
                        ui.heading("Install a .NET runtime");
                        ui.add_space(8.0);
                        ui.add(Label::new("Pick the command for your distro, then try KawaiiPhysics porting again.").wrap());
                        ui.add_space(12.0);

                        ui.label(RichText::new("Arch").strong());
                        ui.monospace("sudo pacman -S dotnet-runtime dotnet-hostfxr");
                        ui.add_space(8.0);
                        ui.label(RichText::new("Ubuntu").strong());
                        ui.monospace("sudo apt update && sudo apt install dotnet-runtime-8.0");
                        ui.add_space(8.0);
                        ui.label(RichText::new("Fedora").strong());
                        ui.monospace("sudo dnf install dotnet-runtime-8.0");

                        ui.add_space(12.0);
                        ui.separator();
                        ui.add_space(8.0);
                        ui.label(RichText::new("Original error").strong());
                        ScrollArea::vertical()
                            .id_salt("kawaii_runtime_linux_error")
                            .max_height(90.0)
                            .show(ui, |ui| {
                                ui.monospace(error);
                            });

                        ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                            if ui.button("Close").clicked() {
                                action = Some(KawaiiAction::Dismiss);
                            }
                            if ui.button("Back").clicked() {
                                action = Some(KawaiiAction::Back);
                            }
                        });
                    });
            }
        }

        match action {
            Some(KawaiiAction::InstallDotNet) => {
                if let Err(e) =
                    open_url("https://dotnet.microsoft.com/download/dotnet/latest/runtime")
                {
                    warn!(error = %e, "Failed to open .NET runtime download page");
                }
            }
            Some(KawaiiAction::ShowLinuxCommands) => {
                if let KawaiiRuntimeUiState::Choices { error } = self.kawaii_runtime_state.clone() {
                    self.kawaii_runtime_state = KawaiiRuntimeUiState::LinuxCommands { error };
                }
            }
            Some(KawaiiAction::SwitchSelfContained) => {
                self.kawaii_runtime_state = KawaiiRuntimeUiState::Hidden;
                self.start_self_contained_switch();
            }
            Some(KawaiiAction::Back) => {
                if let KawaiiRuntimeUiState::LinuxCommands { error } =
                    self.kawaii_runtime_state.clone()
                {
                    self.kawaii_runtime_state = KawaiiRuntimeUiState::Choices { error };
                }
            }
            Some(KawaiiAction::Dismiss) => {
                self.kawaii_runtime_state = KawaiiRuntimeUiState::Hidden;
            }
            None => {}
        }
    }

    fn show_update_window(&mut self, ctx: &egui::Context) {
        enum UpdateAction {
            Start(crate::updater::AvailableUpdate),
            Skip,
            Dismiss,
            Retry(crate::updater::AvailableUpdate),
        }

        let snapshot = self.update_state.clone();
        let mut action = None;

        match snapshot {
            UpdateUiState::Idle => return,
            UpdateUiState::Checking => {
                egui::Window::new("Checking for updates")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .frame(update_window_frame(ctx))
                    .show(ctx, |ui| {
                        ui.label("Checking GitHub for the latest repak-rivals release...");
                    });
            }
            UpdateUiState::Available(update) => {
                let window_size = update_window_size(ctx);
                egui::Window::new("Repak update available")
                    .collapsible(false)
                    .resizable(false)
                    .fixed_size(window_size)
                    .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .frame(update_window_frame(ctx))
                    .show(ctx, |ui| {
                        let (left_width, right_width, scroll_height) = update_window_layout(ui);
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.set_width(left_width);
                                ui.heading("Update");
                                ui.add_space(8.0);
                                ui.label(format!("Current: v{}", update.current_version));
                                ui.label(format!("Latest: v{}", update.latest_version));
                                ui.add(Label::new(format!("Asset: {}", update.asset_name)).wrap());
                                ui.add_space(12.0);
                                ui.add(
                                    Label::new(
                                        "You can update now or skip and keep using this version.",
                                    )
                                    .wrap(),
                                );
                                ui.add_space(12.0);

                                if ui
                                    .add_sized(
                                        [left_width, 30.0],
                                        Button::new(
                                            RichText::new("Update and restart")
                                                .color(Color32::WHITE),
                                        )
                                        .fill(self.theme_accent()),
                                    )
                                    .clicked()
                                {
                                    action = Some(UpdateAction::Start(update.clone()));
                                }

                                if ui
                                    .add_sized([left_width, 28.0], Button::new("Skip for now"))
                                    .clicked()
                                {
                                    action = Some(UpdateAction::Skip);
                                }
                            });

                            ui.separator();

                            ui.vertical(|ui| {
                                ui.set_width(right_width);
                                ui.heading("CHANGELOG.md");
                                ui.add_space(8.0);
                                ScrollArea::vertical()
                                    .id_salt("update_changelog")
                                    .max_height(scroll_height)
                                    .show(ui, |ui| {
                                        render_changelog(ui, &update.changelog);
                                    });
                            });
                        });
                    });
            }
            UpdateUiState::Installing { update, log } => {
                let window_size = update_window_size(ctx);
                egui::Window::new("Updating Repak")
                    .collapsible(false)
                    .resizable(false)
                    .fixed_size(window_size)
                    .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .frame(update_window_frame(ctx))
                    .show(ctx, |ui| {
                        let (left_width, right_width, scroll_height) = update_window_layout(ui);
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.set_width(left_width);
                                ui.heading("Installing");
                                ui.add_space(8.0);
                                ui.label(format!("Target: v{}", update.latest_version));
                                ui.add(Label::new(format!("Asset: {}", update.asset_name)).wrap());
                                ui.add_space(12.0);
                                ui.spinner();
                                ui.add(Label::new("Downloading and staging the update...").wrap());
                            });

                            ui.separator();

                            ui.vertical(|ui| {
                                ui.set_width(right_width);
                                ui.heading("Progress");
                                ui.add_space(8.0);
                                ScrollArea::vertical()
                                    .id_salt("update_progress")
                                    .max_height(scroll_height)
                                    .show(ui, |ui| {
                                        for line in &log {
                                            ui.monospace(line);
                                        }
                                    });
                            });
                        });
                    });
            }
            UpdateUiState::Failed { update, error, log } => {
                let window_size = update_window_size(ctx);
                egui::Window::new("Update failed")
                    .collapsible(false)
                    .resizable(false)
                    .fixed_size(window_size)
                    .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .frame(update_window_frame(ctx))
                    .show(ctx, |ui| {
                        let (left_width, right_width, scroll_height) = update_window_layout(ui);
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                ui.set_width(left_width);
                                ui.heading("Problem");
                                ui.add_space(8.0);
                                ui.add(
                                    Label::new(
                                        RichText::new(&error)
                                            .color(prompt_error_color(ctx)),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(12.0);

                                if let Some(update) = update.clone() {
                                    if ui
                                        .add_sized([left_width, 28.0], Button::new("Try again"))
                                        .clicked()
                                    {
                                        action = Some(UpdateAction::Retry(update));
                                    }
                                }

                                if ui
                                    .add_sized([left_width, 28.0], Button::new("Close"))
                                    .clicked()
                                {
                                    action = Some(UpdateAction::Dismiss);
                                }
                            });

                            ui.separator();

                            ui.vertical(|ui| {
                                ui.set_width(right_width);
                                ui.heading("Progress");
                                ui.add_space(8.0);
                                ScrollArea::vertical()
                                    .id_salt("update_failed_progress")
                                    .max_height(scroll_height)
                                    .show(ui, |ui| {
                                        if log.is_empty() {
                                            ui.label("No progress was recorded.");
                                        } else {
                                            for line in &log {
                                                ui.monospace(line);
                                            }
                                        }
                                    });
                            });
                        });
                    });
            }
            UpdateUiState::Restarting(message) => {
                egui::Window::new("Repak updater")
                    .collapsible(false)
                    .resizable(false)
                    .anchor(Align2::CENTER_CENTER, egui::Vec2::ZERO)
                    .frame(update_window_frame(ctx))
                    .show(ctx, |ui| {
                        ui.label(message);
                        if ui.button("Close").clicked() {
                            action = Some(UpdateAction::Dismiss);
                        }
                    });
            }
        }

        match action {
            Some(UpdateAction::Start(update)) | Some(UpdateAction::Retry(update)) => {
                self.start_update_install(update);
            }
            Some(UpdateAction::Skip) | Some(UpdateAction::Dismiss) => {
                self.update_state = UpdateUiState::Idle;
            }
            None => {}
        }
    }

    fn update_kawaii_usmap_if_needed(&mut self, needs_mapping: bool) {
        if !needs_mapping {
            return;
        }

        match latest_depot_usmap_path(self.kawaii_physics_usmap.as_deref()) {
            Ok(Some(path)) => {
                self.kawaii_physics_usmap = Some(path);
                if let Err(e) = self.save_state() {
                    warn!(error = %e, "Failed to save updated mapping file path");
                }
            }
            Ok(None) => {}
            Err(e) => {
                warn!(error = %e, "Failed to update KawaiiPhysics mapping file");
            }
        }
    }

    /// Preview hovering files:
    fn preview_files_being_dropped(&self, ctx: &egui::Context, rect: egui::Rect) {
        use egui::{Align2, Color32, Id, LayerId, Order, TextStyle};

        if !ctx.input(|i| i.raw.hovered_files.is_empty()) {
            let painter =
                ctx.layer_painter(LayerId::new(Order::Foreground, Id::new("file_drop_target")));

            let msg = match self.game_path.is_dir() {
                true => "Drop mod files here",
                false => "Choose a game directory first!!!",
            };
            painter.rect_filled(rect, 0.0, Color32::from_rgba_unmultiplied(241, 24, 14, 40));
            painter.text(
                rect.center(),
                Align2::CENTER_CENTER,
                msg,
                TextStyle::Heading.resolve(&ctx.style()),
                Color32::WHITE,
            );
        }
    }

    #[instrument(skip(self, ctx))]
    fn check_drop(&mut self, ctx: &egui::Context) {
        if self.file_drop_viewport_open || !self.game_path.is_dir() {
            return;
        }
        ctx.input(|i| {
            if !i.raw.dropped_files.is_empty() {
                let dropped_files = i.raw.dropped_files.clone();
                // Check if all files are either directories or have the .pak extension
                let all_valid = dropped_files.iter().all(|file| {
                    let path = file.path.clone().unwrap();
                    path.is_dir()
                        || path
                            .extension()
                            .map(|ext| {
                                matches!(
                                    ext.to_str().map(|ext| ext.to_ascii_lowercase()).as_deref(),
                                    Some("pak" | "7z" | "zip" | "rar")
                                )
                            })
                            .unwrap_or(false)
                });

                if all_valid {
                    info!(
                        dropped_items = dropped_files.len(),
                        game_path_exists = self.game_path.exists(),
                        "Processing dropped items"
                    );
                    let mods = map_dropped_file_to_mods(&dropped_files);
                    if mods.is_empty() {
                        error!("No installable mods found in dropped items");
                        return;
                    }
                    self.update_kawaii_usmap_if_needed(mods_need_kawaii_mapping(&mods));
                    self.file_drop_viewport_open = true;
                    debug!(installable_mods = mods.len(), "Prepared installable mods from dropped items");
                    self.install_mod_dialog = Some(ModInstallRequest::new(
                        mods,
                        self.game_path.clone(),
                        &self.game_chunk_path,
                        &self.kawaii_physics_usmap,
                    )
                    .with_strip_audio_default(self.strip_audio_mods));

                    if let Some(dialog) = &self.install_mod_dialog {
                        trace!("Install dialog payload: {:#?}", dialog.mods);
                    }
                } else {
                    warn!("Dropped items contained unsupported files; only directories, .pak, .7z, .zip, and .rar are accepted");
                }
            }
        });
    }

    fn install_disabled_reason(&self) -> Option<&'static str> {
        if self.file_drop_viewport_open {
            Some("Close the current install window first.")
        } else if !self.game_path.is_dir() {
            Some("Choose a game directory first.")
        } else {
            None
        }
    }

    fn pick_install_files(&mut self) {
        let mod_files = FileDialog::new()
            .set_title("Pick mods")
            .pick_files()
            .unwrap_or_default();
        if mod_files.is_empty() {
            info!("Install mods cancelled before selecting files");
            return;
        }

        let mods = map_paths_to_mods(&mod_files);
        if mods.is_empty() {
            error!("Selected files did not contain installable mods");
            return;
        }

        self.update_kawaii_usmap_if_needed(mods_need_kawaii_mapping(&mods));
        info!(selected_mods = mods.len(), "Prepared mods from file picker");
        self.file_drop_viewport_open = true;
        self.install_mod_dialog = Some(
            ModInstallRequest::new(
                mods,
                self.game_path.clone(),
                &self.game_chunk_path,
                &self.kawaii_physics_usmap,
            )
            .with_strip_audio_default(self.strip_audio_mods),
        );
    }

    #[instrument(skip(self, ui))]
    fn show_menu_bar(&mut self, ui: &mut egui::Ui) -> Result<(), repak::Error> {
        // Not `egui::menu::bar`: that claims the full row width, and the toolbar shares it.
        ui.scope(|ui| {
            ui.visuals_mut().button_frame = false;
            ui.spacing_mut().button_padding = egui::vec2(8.0, 4.0);
            ui.spacing_mut().item_spacing.x = 10.0;
            ui.menu_button("File", |ui| {
                let disabled_reason = self.install_disabled_reason();
                let can_open_install = disabled_reason.is_none();
                let msg = disabled_reason.unwrap_or_default();

                if ui
                    .add_enabled(can_open_install, Button::new("Install mods"))
                    .on_disabled_hover_text(msg)
                    .clicked()
                {
                    ui.close_menu();
                    self.pick_install_files();
                }

                if ui
                    .add_enabled(can_open_install, Button::new("Pack folder"))
                    .on_disabled_hover_text(msg)
                    .clicked()
                {
                    ui.close_menu(); // Closes the menu
                    let mod_files = rfd::FileDialog::new()
                        .set_title("Pick mods")
                        .pick_folders()
                        .unwrap_or_default();

                    if mod_files.is_empty() {
                        info!("Pack folder cancelled before selecting directories");
                        return;
                    }

                    let mods = map_paths_to_mods(&mod_files);
                    if mods.is_empty() {
                        error!("Selected directories did not contain installable mods");
                        return;
                    }
                    info!(
                        selected_mods = mods.len(),
                        "Prepared mods from directory picker"
                    );
                    self.update_kawaii_usmap_if_needed(mods_need_kawaii_mapping(&mods));
                    self.file_drop_viewport_open = true;
                    self.install_mod_dialog = Some(ModInstallRequest::new(
                        mods,
                        self.game_path.clone(),
                        &self.game_chunk_path,
                        &self.kawaii_physics_usmap,
                    )
                    .with_strip_audio_default(self.strip_audio_mods));
                }
                ui.separator();
                let enabled = self.pak_files.iter().filter(|entry| entry.enabled).count();
                let disabled = self.pak_files.len() - enabled;
                if ui
                    .add_enabled(disabled > 0, Button::new(format!("Enable all mods ({disabled})")))
                    .on_disabled_hover_text("Every mod is already enabled.")
                    .clicked()
                {
                    ui.close_menu();
                    self.set_all_mods_enabled(true);
                }
                if ui
                    .add_enabled(enabled > 0, Button::new(format!("Disable all mods ({enabled})")))
                    .on_disabled_hover_text("Every mod is already disabled.")
                    .clicked()
                {
                    ui.close_menu();
                    self.set_all_mods_enabled(false);
                }
                ui.separator();
                if ui.button("Select Mapping file").clicked() {
                    ui.close_menu();
                    if let Some(path) = FileDialog::new()
                        .set_title("Select mapping file")
                        .add_filter("Unversioned mapping", &["usmap"])
                        .pick_file()
                    {
                        self.kawaii_physics_usmap = Some(path.clean());
                        if let Err(e) = self.save_state() {
                            warn!(error = %e, "Failed to save mapping file path");
                        }
                    }
                }
                if let Some(path) = &self.kawaii_physics_usmap {
                    ui.label(format!(
                        "{}",
                        path.file_stem().unwrap_or_default().display()
                    ));
                    if ui.button("Clear Mapping file").clicked() {
                        self.kawaii_physics_usmap = None;
                        if let Err(e) = self.save_state() {
                            warn!(error = %e, "Failed to clear mapping file path");
                        }
                    }
                }
                if ui.button("Decryption Check").clicked() {
                    self.encryption_prompt_evaluated = false;
                    self.maybe_show_encryption_prompt();
                    if !matches!(self.encryption_state, EncryptionUiState::Available(_)) {
                        rfd::MessageDialog::new()
                            .set_buttons(MessageButtons::Ok)
                            .set_title("Nothing to do")
                            .set_description("No encrypted mods found. You're good to go.")
                            .show();
                    }
                    self.show_encryption_window(ui.ctx());
                }

                if ui.button("Stripped Mod Check").clicked() {
                    self.unstrip_prompt_evaluated = false;
                    self.maybe_show_unstrip_prompt();
                    if !matches!(self.unstrip_state, UnstripUiState::Available(_)) {
                        rfd::MessageDialog::new()
                            .set_buttons(MessageButtons::Ok)
                            .set_title("Nothing to do")
                            .set_description("No stripped mods found. You're good to go.")
                            .show();
                    }
                }

                if ui.button("Quit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
            });

            ui.menu_button("Settings", |ui| {
                ui.label("Font Size: ");
                ui.add(egui::Slider::new(&mut self.default_font_size, 12.0..=32.0));
                set_custom_font_size(ui.ctx(), self.default_font_size);
                if ui.button("Check for updates").clicked() {
                    ui.close_menu();
                    self.start_update_check(true);
                }
                ui.horizontal(|ui| {
                    ui.label("Show Load Order Suffix");
                    ui.add(ios_widget::toggle(&mut self.show_load_order_suffix));
                });
                ui.horizontal(|ui| {
                    ui.label("Show Character Details");
                    ui.add(ios_widget::toggle(&mut self.show_char_details));
                });

                ui.horizontal(|ui| {
                    ui.label("Make backups");
                    ui.add(ios_widget::toggle(&mut self.make_backups));
                });

                ui.horizontal(|ui| {
                    ui.label("Check for updates on launch");
                    if ui
                        .add(ios_widget::toggle(&mut self.check_updates_on_launch))
                        .changed()
                    {
                        if let Err(e) = self.save_state() {
                            warn!(error = %e, "Failed to save update-check preference");
                        }
                    }
                });

                ui.horizontal(|ui| {
                    ui.label("Strip audio mods");
                    self.strip_audio_mods = false;
                    if ui
                        .add_enabled(false, ios_widget::toggle(&mut self.strip_audio_mods))
                        .on_hover_text(
                            "Pre-select \"Strip audio mod\" for audio mods: written without a \
                             file list and uncompressed. You can still change it per mod.",
                        )
                        .changed()
                    {
                        if let Err(e) = self.save_state() {
                            warn!(error = %e, "Failed to save strip-audio preference");
                        }
                    }
                });

                ui.horizontal(|ui| {
                    ui.label("Pink");
                    ui.add(ios_widget::toggle(&mut self.pink_theme));
                    setup_custom_style(ui.ctx(), self.pink_theme);
                });
            });

            if ui.button("Donate").clicked() {
                self.hide_welcome = false;
            }
        });

        Ok(())
    }

    #[instrument(skip(self, ui, palette))]
    fn show_library_toolbar(&mut self, ui: &mut egui::Ui, palette: LibraryPalette) {
        ui.horizontal(|ui| {
            ui.set_min_height(38.0);
            ui.add(
                egui::Image::new(egui::include_image!(
                    "../icons/RepakLogoNonCurveFadedRed-modified.png"
                ))
                .fit_to_exact_size(egui::vec2(30.0, 30.0)),
            );
            if let Err(e) = self.show_menu_bar(ui) {
                error!("Error: {}", e);
            }
            ui.add(egui::Separator::default().vertical().spacing(16.0));
            self.show_mod_folder_menu(ui, palette);
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                self.show_library_toolbar_actions(ui, palette);
            });
        });
    }

    fn show_mod_folder_menu(&mut self, ui: &mut egui::Ui, palette: LibraryPalette) {
        let text_color = ui.visuals().text_color();
        let folder_name = self
            .game_path
            .file_name()
            .and_then(|name| name.to_str())
            .filter(|name| !name.is_empty())
            .unwrap_or("Choose mod folder")
            .to_string();
        let button = Button::image_and_text(
            icon(egui::include_image!("../icons/folder.svg"), text_color),
            RichText::new(format!("{folder_name}  ›")).color(text_color),
        )
        .frame(false)
        .min_size(egui::vec2(0.0, 34.0));
        egui::menu::menu_custom_button(ui, button, |ui| {
            const WIDTH: f32 = 340.0;
            ui.set_width(WIDTH);
            let strong = ui.visuals().strong_text_color();
            let full_path = self.game_path.display().to_string();
            // Keep the end of the path visible; that's the part that tells folders apart.
            let chars = full_path.chars().count();
            let shown_path = if chars > 44 {
                format!("…{}", full_path.chars().skip(chars - 43).collect::<String>())
            } else {
                full_path.clone()
            };
            ui.label(RichText::new("MOD FOLDER").small().color(palette.muted));
            egui::Frame::NONE
                .fill(ui.visuals().extreme_bg_color)
                .stroke(Stroke::new(1.0_f32, palette.outline))
                .corner_radius(4)
                .inner_margin(egui::Margin::symmetric(8, 6))
                .show(ui, |ui| {
                    ui.set_width(WIDTH - 18.0);
                    ui.add(
                        Label::new(
                            RichText::new(shown_path)
                                .monospace()
                                .size(body_size(ui) - 1.0)
                                .color(strong),
                        )
                        .truncate(),
                    )
                    .on_hover_text(&full_path);
                });
            ui.add_space(4.0);
            let item = |source, text: &str, color| {
                Button::image_and_text(icon(source, color), RichText::new(text).color(color))
                    .frame(false)
                    .min_size(egui::vec2(WIDTH, 28.0))
            };
            if ui
                .add(item(egui::include_image!("../icons/folder.svg"), "Change folder…", strong))
                .clicked()
            {
                ui.close_menu();
                self.choose_mod_folder();
            }
            if ui
                .add_enabled(
                    self.game_path.exists(),
                    item(
                        egui::include_image!("../icons/chevron-right.svg"),
                        "Open in file manager",
                        strong,
                    ),
                )
                .clicked()
            {
                ui.close_menu();
                self.open_mod_folder();
            }
        })
        .response
        .on_hover_text(self.game_path.display().to_string());
    }

    fn choose_mod_folder(&mut self) {
        let Some(path) = FileDialog::new().pick_folder() else {
            return;
        };
        self.game_path = path.clean();
        if let Err(e) = fs::create_dir_all(&self.game_path) {
            warn!(error = %e, "Failed to create selected mod directory");
        }
        self.set_game_pakchunk_path();
        self.launch_game_paths = None;
        self.current_pak_file_idx = None;
        self.table = None;
        self.selected_pak_details = None;
        self.collect_pak_files();
        self.restart_game_path_watcher();
        if let Err(e) = self.save_state() {
            warn!(error = %e, "Failed to save selected mod path");
        }
    }

    fn open_mod_folder(&self) {
        info!(
            mod_folder_exists = self.game_path.exists(),
            "Opening mod folder"
        );
        #[cfg(target_os = "windows")]
        {
            if let Err(e) = crate::launch_game::shell_open_path(&self.game_path) {
                error!(error = %e, "Failed to open folder");
                rfd::MessageDialog::new()
                    .set_buttons(MessageButtons::Ok)
                    .set_title("Failed to open mod folder")
                    .set_description(e)
                    .show();
            } else {
                info!("Opened mod folder");
            }
        }

        #[cfg(target_os = "linux")]
        {
            let _ = std::process::Command::new("xdg-open")
                .arg(self.game_path.to_string_lossy().to_string())
                .spawn();
        }
    }

    /// Expects a right-to-left parent, so the actions are added from the right edge inwards.
    fn show_library_toolbar_actions(&mut self, ui: &mut egui::Ui, palette: LibraryPalette) {
        let spacing = ui.spacing_mut();
        spacing.button_padding = egui::vec2(12.0, 6.0);
        spacing.icon_spacing = 8.0;
        spacing.item_spacing.x = 8.0;
        let widgets = &mut ui.visuals_mut().widgets;
        widgets.inactive.expansion = 0.0;
        widgets.hovered.expansion = 0.0;
        widgets.active.expansion = 0.0;
        widgets.noninteractive.expansion = 0.0;

        let button = |image, label: RichText, color| {
            Button::image_and_text(icon(image, color), label.color(color))
                .corner_radius(5)
                .min_size(egui::vec2(0.0, 34.0))
        };
        let add = |ui: &mut egui::Ui, enabled, button, focus_color| {
            let response = ui
                .add_enabled(enabled, button)
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            if response.has_focus() {
                ui.painter().rect_stroke(
                    response.rect.shrink(3.0),
                    3,
                    Stroke::new(1.0_f32, focus_color),
                    egui::StrokeKind::Inside,
                );
            }
            response
        };

        let launch_check = self
            .launch_game_paths
            .get_or_insert_with(crate::launch_game::detect_game_launch_paths);
        let (launch_enabled, hover_text) = match launch_check {
            Ok(paths) => (
                true,
                format!(
                    "Launch Marvel Rivals via Steam ({})",
                    paths.paks_path.display()
                ),
            ),
            Err(e) => (false, e.clone()),
        };
        let (foreground, outline) = if self.pink_theme {
            (LibraryPalette::INK, Color32::from_rgb(118, 99, 95))
        } else {
            (LibraryPalette::BONE, palette.selected_outline)
        };
        let launch = button(
            egui::include_image!("../icons/play.svg"),
            RichText::new("Launch game"),
            foreground,
        )
        .fill(Color32::TRANSPARENT)
        .stroke(Stroke::new(1.0_f32, outline));
        let response = add(ui, launch_enabled, launch, foreground);
        let response = if launch_enabled {
            response.on_hover_text(hover_text)
        } else {
            response.on_disabled_hover_text(hover_text)
        };
        if response.clicked() {
            match crate::launch_game::launch_detected_game() {
                Ok(()) => info!("Launch game requested"),
                Err(e) => {
                    error!(error = %e, "Failed to launch game");
                    rfd::MessageDialog::new()
                        .set_buttons(MessageButtons::Ok)
                        .set_title("Failed to launch game")
                        .set_description(e)
                        .show();
                }
            }
        }

        let install_disabled_reason = self.install_disabled_reason();
        let install = button(
            egui::include_image!("../icons/arrow-to-tray.svg"),
            RichText::new("Install mods").strong(),
            LibraryPalette::INK,
        )
        .fill(LibraryPalette::RIVAL_RED)
        .stroke(Stroke::NONE);
        if add(ui, install_disabled_reason.is_none(), install, LibraryPalette::INK)
            .on_disabled_hover_text(install_disabled_reason.unwrap_or_default())
            .clicked()
        {
            self.pick_install_files();
        }
    }

    #[instrument(skip(pak_path), fields(has_utoc = pak_path.with_extension("utoc").exists(), has_ucas = pak_path.with_extension("ucas").exists()))]
    fn delete_mod_files(pak_path: &Path) -> std::io::Result<()> {
        let utoc_path = pak_path.with_extension("utoc");
        let ucas_path = pak_path.with_extension("ucas");
        let files_to_delete = [pak_path.to_path_buf(), utoc_path, ucas_path];

        info!("Deleting mod files");

        for file in files_to_delete {
            if !file.exists() {
                debug!(
                    file_ext = %file.extension().and_then(|ext| ext.to_str()).unwrap_or("<none>"),
                    "Skipping missing companion file"
                );
                continue;
            }

            fs::remove_file(&file)?;
            info!(
                file_ext = %file.extension().and_then(|ext| ext.to_str()).unwrap_or("<none>"),
                "Deleted companion file"
            );
        }

        Ok(())
    }

    /// Enables or disables every mod, reporting all failures in one dialog instead of one
    /// per mod like the single toggle does.
    fn set_all_mods_enabled(&mut self, enable: bool) {
        let (renamed, failures) = set_mod_files_enabled(&mut self.pak_files, enable);
        info!(enable, changed = renamed.len(), failed = failures.len(), "Bulk toggled mods");
        for (old_path, new_path) in &renamed {
            self.update_tag_path(old_path, new_path);
        }
        if let Err(e) = self.save_state() {
            warn!(error = %e, "Failed to save tag paths after bulk toggle");
        }
        if let Some(idx) = self.current_pak_file_idx {
            self.select_mod(idx);
        }
        self.rebuild_conflict_index();
        if !failures.is_empty() {
            rfd::MessageDialog::new()
                .set_buttons(MessageButtons::Ok)
                .set_level(rfd::MessageLevel::Warning)
                .set_title(if enable {
                    "Some mods could not be enabled"
                } else {
                    "Some mods could not be disabled"
                })
                .set_description(format!(
                    "Make sure the game is not running.\n\n{}",
                    failures.join("\n")
                ))
                .show();
        }
    }

    #[instrument(skip(current_path), fields(enable_mod, source_ext = %current_path.extension().and_then(|ext| ext.to_str()).unwrap_or("<none>")))]
    fn toggle_mod_file(current_path: &PathBuf, enable_mod: bool) -> Option<PathBuf> {
        let destination_path = if enable_mod {
            current_path.with_extension("pak")
        } else {
            current_path.with_extension("bak_repak")
        };

        info!(
            destination_ext = %destination_path.extension().and_then(|ext| ext.to_str()).unwrap_or("<none>"),
            "Toggling mod"
        );

        match std::fs::rename(current_path, &destination_path) {
            Ok(_) => {
                info!(
                    destination_ext = %destination_path.extension().and_then(|ext| ext.to_str()).unwrap_or("<none>"),
                    "Toggle complete"
                );
                Some(destination_path)
            }
            Err(e) => {
                warn!(error = ?e, "Toggle failed");
                rfd::MessageDialog::new()
                    .set_buttons(MessageButtons::Ok)
                    .set_title("Failed to toggle mod")
                    .set_description("Failed to rename pak file. Make sure game is not running.")
                    .show();
                None
            }
        }
    }
}
impl eframe::App for RepakModManager {
    #[instrument(skip(self, ctx, _frame))]
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if !self.update_check_started {
            if self.check_updates_on_launch {
                self.start_update_check(false);
            } else {
                self.update_check_started = true;
            }
        }
        self.process_update_messages(ctx);
        self.show_update_window(ctx);
        self.process_fix_kawaii_worker(ctx);
        if let Some(rows) = self.repair_scan.show(ctx, "Select in library") {
            self.select_scan_candidates(&rows);
        }
        self.process_encryption_worker(ctx);
        self.process_unstrip_worker(ctx);
        self.process_kawaii_runtime_messages(ctx);
        self.show_kawaii_runtime_window(ctx);
        self.show_default_hidden_material_bitmap_creator(ctx);

        if let Some(ref mut welcome) = self.welcome_screen {
            if !self.hide_welcome {
                welcome.welcome_screen(ctx, &mut self.hide_welcome);
            }
        }
        self.process_metadata_messages(ctx);
        self.maybe_show_encryption_prompt();
        self.show_encryption_window(ctx);
        self.maybe_show_unstrip_prompt();
        self.show_unstrip_window(ctx);

        if !self.file_drop_viewport_open && self.install_mod_dialog.is_some() {
            self.install_mod_dialog = None;
        }
        let install_finished = self
            .install_mod_dialog
            .as_mut()
            .is_some_and(|install| install.poll_install(ctx));
        let install_running = self
            .install_mod_dialog
            .as_ref()
            .is_some_and(ModInstallRequest::is_installing);

        if !install_running {
            if let Some(ref receiver) = &self.receiver {
                while let Ok(event) = receiver.try_recv() {
                    match event.kind {
                        EventKind::Any => {
                            warn!("Received watcher event without a concrete kind")
                        }
                        EventKind::Other | EventKind::Access(_) => {}
                        _ => {
                            self.pending_refresh_at =
                                Some(Instant::now() + Duration::from_millis(500));
                        }
                    }
                }
            }
        }
        if install_finished
            || (!install_running
                && self
                    .pending_refresh_at
                    .is_some_and(|deadline| Instant::now() >= deadline))
        {
            self.pending_refresh_at = None;
            self.collect_pak_files();
        }

        if self.conflict_scanner.poll() {
            self.rebuild_conflict_index();
        }
        if self.conflict_scanner.is_scanning() {
            ctx.request_repaint_after(Duration::from_millis(150));
        }

        let palette = LibraryPalette::new(self.pink_theme);
        let toolbar_panel = egui::Frame::side_top_panel(&ctx.style())
            .fill(palette.panel)
            .stroke(Stroke::new(1.0_f32, palette.outline))
            .inner_margin(egui::Margin::symmetric(14, 6));
        egui::TopBottomPanel::top("top_panel")
            .frame(toolbar_panel)
            .show(ctx, |ui| {
                if !self.pink_theme {
                    ui.visuals_mut().override_text_color = Some(LibraryPalette::BONE);
                }
                self.show_library_toolbar(ui, palette);
            });

        let library_panel = egui::Frame::side_top_panel(&ctx.style())
            .fill(palette.panel)
            .stroke(Stroke::new(1.0_f32, palette.outline))
            .inner_margin(egui::Margin {
                left: 20,
                right: 16,
                top: 18,
                bottom: 10,
            });
        egui::SidePanel::left("left_panel")
            .default_width(340.0)
            .width_range(300.0..=460.0)
            .frame(library_panel)
            .show(ctx, |ui| {
                if !self.pink_theme {
                    ui.visuals_mut().override_text_color = Some(LibraryPalette::BONE);
                }
                ui.label(
                    RichText::new("Installed mods")
                        .size(self.default_font_size + 10.0)
                        .strong(),
                );
                self.show_mod_counts(ui);
                if ui.add_enabled(!self.fix_running() && self.game_chunk_path.is_some()
                    && self.pak_files.iter().any(|entry| entry.is_iostore),
                    Button::new("Scan library for fixes"))
                    .on_hover_text("Scan all installed IoStore mods, including disabled mods. For a subset, use Run fix… → Scan selected.")
                    .on_disabled_hover_text("Requires installed IoStore mods and the game's Paks folder.")
                    .clicked() {
                    self.scan_mods(self.pak_files.iter().map(|entry| entry.path.clone()).collect());
                }
                ui.add_space(10.0);
                let list_height = ui.available_height();
                self.show_pak_files_in_dir(ui, list_height);
            });

        let contents_panel = egui::Frame::central_panel(&ctx.style())
            .fill(palette.surface)
            .inner_margin(egui::Margin {
                left: 24,
                right: 20,
                top: 18,
                bottom: 10,
            });
        egui::CentralPanel::default()
            .frame(contents_panel)
            .show(ctx, |ui| {
                if !self.pink_theme {
                    ui.visuals_mut().override_text_color = Some(LibraryPalette::BONE);
                }
                let text_color = ui.visuals().text_color();
                ui.visuals_mut().selection = Selection {
                    bg_fill: palette.selected,
                    stroke: Stroke::new(1.0_f32, text_color),
                };
                self.list_pak_contents(ui, palette);
            });

        if ctx.input(|i| i.viewport().close_requested()) {
            if let Some(install) = self
                .install_mod_dialog
                .as_ref()
                .filter(|install| install.is_installing())
            {
                install.request_stop();
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            } else if let Err(e) = self.save_state() {
                warn!(error = %e, "Failed to save config while closing");
            }
        }
        self.check_drop(ctx);
        if let Some(ref mut install_mod) = self.install_mod_dialog {
            if self.file_drop_viewport_open {
                install_mod.new_mod_dialog(ctx, &mut self.file_drop_viewport_open, self.pink_theme);
            }
        }
    }
}

fn render_changelog(ui: &mut egui::Ui, changelog: &str) {
    for line in changelog.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix("## ") {
            ui.add_space(8.0);
            ui.heading(heading);
        } else if let Some(heading) = trimmed.strip_prefix("### ") {
            ui.add_space(6.0);
            ui.label(
                RichText::new(heading)
                    .strong()
                    .color(Color32::from_rgb(255, 190, 125)),
            );
        } else if let Some(item) = trimmed.strip_prefix("- ") {
            ui.horizontal_wrapped(|ui| {
                ui.label("•");
                ui.add(Label::new(item).wrap());
            });
        } else if trimmed.is_empty() {
            ui.add_space(4.0);
        } else {
            ui.add(Label::new(trimmed).wrap());
        }
    }
}

fn update_window_size(ctx: &egui::Context) -> egui::Vec2 {
    let screen = ctx.screen_rect();
    egui::vec2(
        (screen.width() * 0.72).clamp(680.0, 980.0),
        (screen.height() * 0.68).clamp(420.0, 620.0),
    )
}

/// The pink theme uses light visuals; prompts follow whichever theme is active.
fn is_pink_theme(ctx: &egui::Context) -> bool {
    !ctx.style().visuals.dark_mode
}

/// Error text color that stays readable on both the dark and pink prompt backgrounds.
fn prompt_error_color(ctx: &egui::Context) -> Color32 {
    if is_pink_theme(ctx) {
        Color32::from_rgb(190, 20, 60)
    } else {
        Color32::from_rgb(255, 145, 160)
    }
}

fn update_window_frame(ctx: &egui::Context) -> egui::Frame {
    if is_pink_theme(ctx) {
        return egui::Frame::window(&ctx.style())
            .fill(Color32::from_rgb(255, 240, 247))
            .stroke(Stroke::new(1.0_f32, PINK));
    }
    egui::Frame::window(&ctx.style())
        .fill(Color32::from_rgb(24, 24, 28))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(82, 34, 44)))
}

fn kawaii_runtime_window_frame(ctx: &egui::Context) -> egui::Frame {
    if is_pink_theme(ctx) {
        return egui::Frame::window(&ctx.style())
            .fill(Color32::from_rgb(255, 232, 242))
            .stroke(Stroke::new(1.0_f32, PINK));
    }
    egui::Frame::window(&ctx.style())
        .fill(Color32::from_rgba_unmultiplied(28, 28, 32, 255))
        .stroke(Stroke::new(1.0_f32, Color32::from_rgb(124, 44, 58)))
}

fn update_window_layout(ui: &egui::Ui) -> (f32, f32, f32) {
    let available_width = ui.available_width();
    let left_width = (available_width * 0.32).clamp(220.0, 280.0);
    let right_width = (available_width - left_width - 24.0).max(320.0);
    let scroll_height = (ui.available_height() - 48.0).clamp(240.0, 520.0);
    (left_width, right_width, scroll_height)
}

fn open_url(url: &str) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    let result = std::process::Command::new("cmd")
        .args(["/C", "start", "", url])
        .spawn();

    #[cfg(target_os = "linux")]
    let result = std::process::Command::new("xdg-open").arg(url).spawn();

    #[cfg(target_os = "macos")]
    let result = std::process::Command::new("open").arg(url).spawn();

    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    let result = Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "opening URLs is not supported on this platform",
    ));

    result
        .map(|_| ())
        .map_err(|e| format!("Failed to open {url}: {e}"))
}

fn normalize_mod_display_name(name: &str) -> String {
    name.replace("_9999999_P", "").replace("_999999_P", "")
}

fn classify_mod_metadata(job: &MetadataJob) -> Result<MetadataResult, String> {
    let (files, stripped) = files_for_metadata(&job.path, job.is_iostore)?;
    let file_count = Some(files.len());
    let outside_characters = job.is_iostore && touches_outside_characters_prefix(&files);
    Ok(MetadataResult {
        generation: job.generation,
        identity: job.identity.clone(),
        signature: job.signature,
        category: detect_mod_category(&files),
        characteristic: get_current_pak_characteristics(files),
        obfuscated: job.obfuscated.clone(),
        outside_characters,
        stripped,
        file_count,
    })
}

fn touches_outside_characters_prefix(files: &[String]) -> bool {
    files.iter().any(|file| {
        let normalized = file.trim().replace('\\', "/").to_ascii_lowercase();
        let normalized = normalized
            .strip_prefix("../../../marvel/content/marvel/")
            .or_else(|| normalized.strip_prefix("marvel/content/marvel/"))
            .map(|path| format!("/game/marvel/{path}"))
            .unwrap_or(normalized);
        normalized != "/game/marvel/characters"
            && !normalized.starts_with("/game/marvel/characters/")
    })
}

/// Returns the mod's file names and whether it is a stripped (no full directory index) pak.
fn files_for_metadata(pak_path: &Path, is_iostore: bool) -> Result<(Vec<String>, bool), String> {
    if is_iostore {
        return read_utoc_package_names(&pak_path.with_extension("utoc"))
            .map(|files| (files, false));
    }

    let pak =
        crate::pak_names::open_pak(pak_path).map_err(|e| format!("Failed to read mod: {e}"))?;
    Ok((pak.files(), !pak.has_full_directory_index()))
}

/// Updates the multi-selection for a click on row `clicked` (an index into `identities`).
/// Ctrl toggles one mod, Shift selects the visible range from the anchor, and a plain
/// click selects just that mod. Returns whether the clicked mod should get focus.
fn apply_row_click(
    selected: &mut std::collections::BTreeSet<String>,
    anchor: &mut Option<usize>,
    identities: &[String],
    clicked: usize,
    visible_order: &[usize],
    modifiers: egui::Modifiers,
) -> bool {
    let position = |idx| visible_order.iter().position(|visible| *visible == idx);
    if modifiers.shift {
        if let Some((from, to)) = anchor.and_then(position).zip(position(clicked)) {
            let (start, end) = (from.min(to), from.max(to));
            if !modifiers.command {
                selected.clear();
            }
            selected.extend(
                visible_order[start..=end]
                    .iter()
                    .map(|idx| identities[*idx].clone()),
            );
            return true;
        }
    }
    let identity = identities[clicked].clone();
    *anchor = Some(clicked);
    if modifiers.command {
        if selected.remove(&identity) {
            return false;
        }
        selected.insert(identity);
        return true;
    }
    selected.clear();
    selected.insert(identity);
    true
}

/// Renames every mod not already in the wanted state. Returns the (old, new) paths that
/// changed and a message per mod that couldn't be renamed.
fn set_mod_files_enabled(
    entries: &mut [ModEntry],
    enable: bool,
) -> (Vec<(PathBuf, PathBuf)>, Vec<String>) {
    let mut renamed = Vec::new();
    let mut failures = Vec::new();
    for entry in entries.iter_mut().filter(|entry| entry.enabled != enable) {
        let destination = entry
            .path
            .with_extension(if enable { "pak" } else { "bak_repak" });
        match fs::rename(&entry.path, &destination) {
            Ok(()) => {
                renamed.push((entry.path.clone(), destination.clone()));
                entry.path = destination;
                entry.enabled = enable;
            }
            Err(e) => {
                warn!(error = %e, file = %entry.path.display(), "Bulk toggle failed");
                failures.push(format!("{}: {e}", mod_display_name(&entry.path)));
            }
        }
    }
    (renamed, failures)
}

fn list_mod_assets(pak_path: &Path, is_iostore: bool) -> Result<Vec<String>, String> {
    files_for_metadata(pak_path, is_iostore).map(|(files, _)| files)
}

fn mod_display_name(path: &Path) -> String {
    normalize_mod_display_name(
        path.file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or_default(),
    )
}

fn mod_file_state(path: &Path) -> Option<(bool, bool)> {
    match path.extension().and_then(|extension| extension.to_str()) {
        Some("pak") => Some((true, true)),
        Some("pak_disabled") | Some("bak_repak") => Some((false, true)),
        _ => None,
    }
}

fn mod_file_signature(path: &Path) -> Option<ModFileSignature> {
    let mut size = 0u64;
    let mut modified_secs = 0u64;
    let companions = [
        path.to_path_buf(),
        path.with_extension("utoc"),
        path.with_extension("ucas"),
    ];

    for companion in companions {
        if !companion.exists() {
            continue;
        }
        let metadata = fs::metadata(&companion).ok()?;
        size = size.saturating_add(metadata.len());
        let modified = metadata
            .modified()
            .ok()
            .and_then(system_time_to_secs)
            .unwrap_or_default();
        modified_secs = modified_secs.max(modified);
    }

    Some(ModFileSignature {
        size,
        modified_secs,
    })
}

fn system_time_to_secs(time: SystemTime) -> Option<u64> {
    time.duration_since(UNIX_EPOCH)
        .ok()
        .map(|duration| duration.as_secs())
}

fn has_mod_suffix(name: &str) -> bool {
    name.ends_with("_9999999_P") || name.ends_with("_999999_P")
}

fn detect_mod_category(files: &[String]) -> String {
    if files.iter().any(|file| {
        let name = Path::new(file)
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        name.starts_with("sk_") || name.starts_with("sm_")
    }) {
        return "Mesh".to_string();
    }

    if files.iter().any(|file| file.contains("WwiseAudio")) {
        return "Audio".to_string();
    }

    if files.iter().any(|file| {
        file.strip_prefix("Marvel/Content/Marvel/")
            .or_else(|| file.strip_prefix("/Game/Marvel/"))
            .unwrap_or(file)
            .starts_with("UI/")
    }) {
        return "UI".to_string();
    }

    if files.iter().any(|file| {
        file.strip_prefix("Marvel/Content/Marvel/")
            .or_else(|| file.strip_prefix("/Game/Marvel/"))
            .unwrap_or(file)
            .starts_with("Movies/")
    }) {
        return "Movies".to_string();
    }

    if files.iter().any(|file| {
        file.strip_prefix("Marvel/Content/Marvel/")
            .or_else(|| file.strip_prefix("/Game/Marvel/"))
            .unwrap_or(file)
            .starts_with("Characters/")
    }) {
        return "Texture".to_string();
    }

    "Other".to_string()
}

fn toggle_filter_value(filters: &mut Vec<String>, value: String, selected: bool) {
    if selected {
        if !filters.contains(&value) {
            filters.push(value);
            filters.sort();
        }
    } else {
        filters.retain(|existing| existing != &value);
    }
}

fn category_colors(category: &str) -> (Color32, Color32, Color32) {
    match category {
        "Mesh" => rgb3((255, 213, 137), (80, 55, 28), (142, 96, 44)),
        "Texture" => rgb3((147, 231, 207), (24, 67, 61), (45, 126, 113)),
        "Audio" => rgb3((213, 181, 255), (60, 42, 90), (111, 78, 164)),
        "UI" => rgb3((160, 203, 255), (31, 56, 88), (54, 105, 168)),
        "Movies" => rgb3((255, 171, 198), (82, 37, 52), (151, 68, 94)),
        _ => rgb3((210, 210, 210), (54, 54, 54), (86, 86, 86)),
    }
}

fn tag_colors(tag: &str) -> (Color32, Color32, Color32) {
    const PALETTE: [(Color32, Color32, Color32); 20] = [
        rgb3((149, 214, 255), (25, 57, 78), (51, 113, 154)),
        rgb3((170, 236, 182), (31, 67, 40), (59, 127, 75)),
        rgb3((255, 207, 145), (77, 54, 26), (143, 99, 44)),
        rgb3((230, 180, 255), (65, 42, 79), (122, 78, 150)),
        rgb3((255, 174, 174), (78, 38, 38), (148, 70, 70)),
        rgb3((147, 231, 207), (24, 67, 61), (45, 126, 113)),
        rgb3((255, 181, 221), (78, 38, 61), (148, 70, 116)),
        rgb3((225, 226, 149), (66, 67, 31), (125, 127, 58)),
        rgb3((191, 219, 254), (30, 58, 138), (59, 130, 246)),
        rgb3((196, 181, 253), (76, 29, 149), (139, 92, 246)),
        rgb3((253, 186, 116), (124, 45, 18), (249, 115, 22)),
        rgb3((252, 165, 165), (127, 29, 29), (239, 68, 68)),
        rgb3((134, 239, 172), (20, 83, 45), (34, 197, 94)),
        rgb3((103, 232, 249), (22, 78, 99), (6, 182, 212)),
        rgb3((216, 180, 254), (88, 28, 135), (168, 85, 247)),
        rgb3((253, 224, 71), (113, 63, 18), (234, 179, 8)),
        rgb3((244, 114, 182), (131, 24, 67), (219, 39, 119)),
        rgb3((163, 230, 53), (63, 98, 18), (132, 204, 22)),
        rgb3((125, 211, 252), (12, 74, 110), (14, 165, 233)),
        rgb3((251, 191, 36), (120, 53, 15), (245, 158, 11)),
    ];

    let hash = fnv1a(tag.as_bytes());
    PALETTE[hash as usize % PALETTE.len()]
}

const fn rgb3(
    bg: (u8, u8, u8),
    text: (u8, u8, u8),
    stroke: (u8, u8, u8),
) -> (Color32, Color32, Color32) {
    (
        Color32::from_rgb(bg.0, bg.1, bg.2),
        Color32::from_rgb(text.0, text.1, text.2),
        Color32::from_rgb(stroke.0, stroke.1, stroke.2),
    )
}

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf29ce484222325u64;

    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }

    hash
}

fn same_mod_identity(left: &Path, right: &Path) -> bool {
    normalized_mod_identity(left) == normalized_mod_identity(right)
}

fn parse_default_hidden_material_bitmaps(
    mode: DefaultHiddenMaterialMode,
    value: &str,
) -> Result<Option<Vec<u64>>, String> {
    match mode {
        DefaultHiddenMaterialMode::Auto => return Ok(None),
        DefaultHiddenMaterialMode::Default => {
            return Ok(Some(DEFAULT_HIDDEN_MATERIAL_BITMAPS.to_vec()))
        }
        DefaultHiddenMaterialMode::Custom => {}
    }

    Ok(Some(parse_default_hidden_material_bitmap_list(value)?))
}

fn parse_default_hidden_material_bitmap_list(value: &str) -> Result<Vec<u64>, String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("Custom bitmap list is empty".to_string());
    }

    let mut bitmaps = Vec::new();
    for raw_part in value.split([',', ';', '|']) {
        let part = raw_part.trim();
        if part.is_empty() {
            continue;
        }

        let bitmap = if let Some(hex) = part.strip_prefix("0x").or_else(|| part.strip_prefix("0X"))
        {
            u64::from_str_radix(hex, 16).map_err(|e| format!("Invalid hex bitmap {part:?}: {e}"))?
        } else {
            part.parse::<u64>()
                .map_err(|e| format!("Invalid bitmap {part:?}: {e}"))?
        };
        bitmaps.push(bitmap);
    }

    if bitmaps.is_empty() {
        Err("Bitmap list is empty".to_string())
    } else {
        Ok(bitmaps)
    }
}

fn format_default_hidden_material_bitmaps(bitmaps: &[u64]) -> String {
    bitmaps
        .iter()
        .map(|bitmap| format!("0x{bitmap:X}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn suggested_hidden_material_slot_count(bitmaps: &[u64]) -> usize {
    bitmaps
        .iter()
        .map(|bitmap| highest_set_bit(*bitmap).map(|bit| bit + 1).unwrap_or(1))
        .max()
        .unwrap_or(DEFAULT_HIDDEN_MATERIAL_CREATOR_SLOTS)
        .max(DEFAULT_HIDDEN_MATERIAL_CREATOR_SLOTS)
        .min(MAX_DEFAULT_HIDDEN_MATERIAL_SLOTS)
}

fn highest_set_bit(value: u64) -> Option<usize> {
    if value == 0 {
        None
    } else {
        Some((u64::BITS - 1 - value.leading_zeros()) as usize)
    }
}

fn normalized_mod_identity(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new(""));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    let stem = file_name
        .strip_suffix(".bak_repak")
        .or_else(|| file_name.strip_suffix(".pak_disabled"))
        .or_else(|| file_name.strip_suffix(".pak"))
        .unwrap_or(file_name);

    parent.join(stem)
}

fn normalized_mod_identity_string(path: &Path) -> String {
    normalized_mod_identity(path)
        .to_string_lossy()
        .to_ascii_lowercase()
}

#[cfg(test)]
mod tests {
    use super::{
        touches_outside_characters_prefix, LibraryPalette, ModEntry, ModFileSignature,
        ModTagAssignment, RepakModManager,
    };
    use eframe::egui;
    use std::path::PathBuf;

    #[test]
    fn toolbar_actions_share_a_row_with_a_visible_disabled_launch_outline() {
        let folder = tempfile::tempdir().unwrap();
        let mut app = RepakModManager {
            game_path: folder.path().to_path_buf(),
            launch_game_paths: Some(Err("Steam is unavailable".to_owned())),
            ..Default::default()
        };
        let ctx = egui::Context::default();
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1_100.0, 650.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::TopBottomPanel::top("toolbar_test").show(ctx, |ui| {
                    app.show_library_toolbar(ui, LibraryPalette::new(false));
                });
            },
        );
        let border_at = |label| {
            let label_center = output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == label => {
                        Some(text.pos + text.galley.size() * 0.5)
                    }
                    _ => None,
                })
                .expect("toolbar action label should be visible");
            output
                .shapes
                .iter()
                .find_map(|shape| match &shape.shape {
                    egui::Shape::Rect(border)
                        if (30.0..42.0).contains(&border.rect.height())
                            && border.rect.width() < 220.0
                            && border.rect.contains(label_center) =>
                    {
                        Some(border)
                    }
                    _ => None,
                })
                .expect("toolbar action frame should be visible")
        };

        let install = border_at("Install mods");
        let launch = border_at("Launch game");
        assert_eq!(install.fill, LibraryPalette::RIVAL_RED);
        assert_eq!(launch.fill, egui::Color32::TRANSPARENT);
        assert!(launch.stroke.width > 0.0);
        assert!((install.rect.height() - launch.rect.height()).abs() <= 1.0);
        assert!((install.rect.center().y - launch.rect.center().y).abs() <= 1.0);
        assert!(install.rect.right() < launch.rect.left());
        assert!(launch.rect.right() >= 1_070.0);
    }

    #[test]
    fn mod_library_keeps_the_toggle_inside_the_rail_with_long_metadata() {
        let path = PathBuf::from(format!("{}.pak", "Long asset name ".repeat(8)));
        let mut app = RepakModManager {
            default_font_size: 18.0,
            show_char_details: true,
            mod_files_search_query: "longtag".to_owned(),
            pak_files: vec![ModEntry {
                path: path.clone(),
                enabled: true,
                is_iostore: false,
                signature: ModFileSignature {
                    size: 0,
                    modified_secs: 0,
                },
                category: "Character".to_owned(),
                characteristic: "Very long character name ".repeat(8),
                obfuscated: String::new(),
                encrypted: false,
                outside_characters: false,
                stripped: false,
                metadata_pending: false,
                file_count: None,
            }],
            mod_tags: vec![ModTagAssignment {
                path,
                tags: vec!["longtag".repeat(12)],
            }],
            ..Default::default()
        };
        app.pak_files.push(ModEntry {
            path: PathBuf::from("Other.bak_repak"),
            enabled: false,
            ..app.pak_files[0].clone()
        });
        let ctx = egui::Context::default();
        let mut sidebar_right = 0.0;
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1_100.0, 650.0),
                )),
                ..Default::default()
            },
            |ctx| {
                sidebar_right = egui::SidePanel::left("library_test")
                    .default_width(320.0)
                    .width_range(300.0..=340.0)
                    .frame(egui::Frame::NONE.inner_margin(egui::Margin::symmetric(14, 10)))
                    .show(ctx, |ui| {
                        app.show_mod_counts(ui);
                        app.show_pak_files_in_dir(ui, 500.0);
                    })
                    .response
                    .rect
                    .right();
            },
        );
        assert!(sidebar_right <= 321.0, "library occupied {sidebar_right}px");
        for label in ["2 total", "1 enabled", "1 disabled", "1 shown"] {
            assert!(output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Text(text)
                    if text.galley.text() == label
                        && text.pos.x + text.galley.size().x <= sidebar_right)
            }), "Missing or clipped count: {label}");
        }
        assert!(
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Circle(circle)
                    if circle.fill == LibraryPalette::BONE
                        && circle.center.x + circle.radius <= shape.clip_rect.right())
            }),
            "enabled toggle thumb should be fully visible"
        );
        assert!(
            output.shapes.iter().any(|shape| {
                matches!(&shape.shape, egui::Shape::Rect(rect)
                    if rect.fill == LibraryPalette::RIVAL_RED
                        && rect.rect.right() <= shape.clip_rect.right())
            }),
            "enabled toggle track should be red and fully visible"
        );
    }

    #[test]
    fn row_clicks_select_single_toggled_and_ranged_mods() {
        use eframe::egui::Modifiers;
        let ids = ["a", "b", "c", "d"].map(String::from).to_vec();
        // Row "c" (index 2) is filtered out of the visible list.
        let visible = [0, 1, 3];
        let mut selected = std::collections::BTreeSet::new();
        let mut anchor = None;
        let names = |selected: &std::collections::BTreeSet<String>| {
            selected.iter().cloned().collect::<Vec<_>>().join(",")
        };

        assert!(super::apply_row_click(&mut selected, &mut anchor, &ids, 0, &visible, Modifiers::NONE));
        assert_eq!(names(&selected), "a");
        super::apply_row_click(&mut selected, &mut anchor, &ids, 3, &visible, Modifiers::SHIFT);
        assert_eq!(names(&selected), "a,b,d", "range skips hidden rows");
        super::apply_row_click(&mut selected, &mut anchor, &ids, 1, &visible, Modifiers::COMMAND);
        assert_eq!(names(&selected), "a,d");
        assert!(!super::apply_row_click(&mut selected, &mut anchor, &ids, 3, &visible, Modifiers::COMMAND));
        assert_eq!(names(&selected), "a");
        super::apply_row_click(&mut selected, &mut anchor, &ids, 1, &visible, Modifiers::NONE);
        assert_eq!(names(&selected), "b");
    }

    #[test]
    #[ignore = "requires RETOC_SCAN_DIR, RETOC_BENCH_GAME, RETOC_BENCH_USMAP and new RETOC_SCAN_OUT"]
    fn scan_selected_iostore_workflow() {
        use super::*;
        use crate::utoc_utils::read_utoc_package_names;
        let env = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
        let output = env("RETOC_SCAN_OUT");
        fs::create_dir(&output).unwrap();
        let mut app = RepakModManager {
            game_path: env("RETOC_SCAN_DIR"),
            game_chunk_path: Some(env("RETOC_BENCH_GAME")),
            kawaii_physics_usmap: Some(env("RETOC_BENCH_USMAP")),
            ..Default::default()
        };
        app.collect_pak_files();
        let visible: Vec<_> = (0..app.pak_files.len()).filter(|&i| app.pak_files[i].is_iostore).collect();
        assert!(visible.len() > 1);
        app.click_mod_row(visible[0], &visible, egui::Modifiers::NONE);
        app.click_mod_row(*visible.last().unwrap(), &visible, egui::Modifiers::SHIFT);
        let paths = app.selected_mod_paths();
        assert_eq!(paths.len(), visible.len());
        let rows = crate::repair_scan::scan(paths.clone(), app.game_chunk_path.clone(),
            app.kawaii_physics_usmap.clone(), &Default::default(), &Default::default()).unwrap();
        fs::write(output.join("scan.json"), serde_json::to_vec_pretty(&rows).unwrap()).unwrap();
        assert_eq!(rows.len(), paths.len());
        app.select_scan_candidates(&rows);
        let selected = app.selected_mod_paths();
        let mut queue = ModInstallRequest::new(map_paths_to_mods(&paths), output.clone(),
            &app.game_chunk_path, &app.kawaii_physics_usmap);
        queue.apply_scan(&rows);
        assert_eq!(queue.mods.len(), paths.len());
        for item in &queue.mods {
            assert_eq!(item.experimental_fixes, selected.contains(&item.mod_path));
            if item.experimental_fixes {
                assert!(item.repak && item.default_hidden_material_patch);
            }
        }
        println!("Scanned {} mods, selected {}", rows.len(), selected.len());
        if std::env::var_os("RETOC_SCAN_REBUILD").is_none() { return; }
        let mut failures = vec![];
        for path in selected {
            let mut item = app.fix_target_mod(&path, ModFix::Experimental);
            let original = read_utoc_package_names(&path.with_extension("utoc")).unwrap();
            let dir = output.join(&item.mod_name);
            fs::create_dir(&dir).unwrap();
            for ext in ["pak", "utoc", "ucas"] {
                let src = path.with_extension(ext);
                fs::copy(&src, dir.join(src.file_name().unwrap())).unwrap();
            }
            item.mod_path = dir.join(path.file_name().unwrap());
            if let Err(e) = patch_installed_iostore_default_hidden_materials(
                &item, &dir, Default::default(), &app.game_chunk_path,
                &app.kawaii_physics_usmap, None, true,
            ) {
                failures.push(format!("{}: {e}", item.mod_name));
                continue;
            }
            let rebuilt = read_utoc_package_names(&item.mod_path.with_extension("utoc")).unwrap();
            assert!(original.iter().all(|name| rebuilt.contains(name)));
            for ext in ["pak", "utoc", "ucas"] {
                let backup = dir.join(format!("{}.{ext}.rebak", item.mod_name));
                assert_eq!(fs::read(backup).unwrap(), fs::read(path.with_extension(ext)).unwrap());
            }
            println!("Verified {}: {} -> {} packages", item.mod_name, original.len(), rebuilt.len());
        }
        assert!(failures.is_empty(), "{failures:?}");
    }

    #[test]
    fn bulk_toggle_renames_only_mods_in_the_other_state() {
        let folder = tempfile::tempdir().unwrap();
        let entry = |name: &str, enabled| {
            let path = folder.path().join(name);
            std::fs::write(&path, b"").unwrap();
            ModEntry {
                path,
                enabled,
                is_iostore: true,
                signature: ModFileSignature {
                    size: 0,
                    modified_secs: 0,
                },
                category: String::new(),
                characteristic: String::new(),
                obfuscated: String::new(),
                encrypted: false,
                outside_characters: false,
                stripped: false,
                metadata_pending: false,
                file_count: None,
            }
        };
        let mut entries = vec![entry("On_P.pak", true), entry("Off_P.bak_repak", false)];

        let (renamed, failures) = super::set_mod_files_enabled(&mut entries, false);
        assert!(failures.is_empty());
        assert_eq!(renamed.len(), 1);
        assert!(folder.path().join("On_P.bak_repak").exists());
        assert!(entries.iter().all(|entry| !entry.enabled));

        let (renamed, _) = super::set_mod_files_enabled(&mut entries, true);
        assert_eq!(renamed.len(), 2);
        assert!(folder.path().join("On_P.pak").exists());
        assert!(folder.path().join("Off_P.pak").exists());
        // A missing file is reported instead of aborting the rest.
        std::fs::remove_file(folder.path().join("On_P.pak")).unwrap();
        let (_, failures) = super::set_mod_files_enabled(&mut entries, false);
        assert_eq!(failures.len(), 1);
        assert!(folder.path().join("Off_P.bak_repak").exists());
    }

    #[test]
    fn detects_packages_outside_the_characters_prefix() {
        assert!(!touches_outside_characters_prefix(&[
            "/Game/Marvel/Characters/1059/Hero.uasset".to_string(),
            "../../../Marvel/Content/Marvel/Characters/1059/Hero.uexp".to_string(),
        ]));
        assert!(touches_outside_characters_prefix(&[
            "/Game/Marvel/Characters/1059/Hero.uasset".to_string(),
            "/Game/Marvel/VFX/Hero.uasset".to_string(),
        ]));
    }
}
