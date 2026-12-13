pub mod install_mod_logic;

use crate::install_mod::install_mod_logic::archives::*;
use crate::file_table::{body_size, chip, icon, CONTROL_HEIGHT};
use crate::main_ui::{setup_custom_style, LibraryPalette};
use crate::utils::{collect_files, get_current_pak_characteristics};
use crate::utoc_utils::read_utoc;
use crate::ICON;
use eframe::egui;
use eframe::egui::{
    style::Selection, Align, Checkbox, Color32, ComboBox, Context, Label, RichText, Stroke,
    TextEdit,
};
use install_mod_logic::{install_mods_in_viewport, InstallOutcome, InstallResult};
use repak::utils::AesKey;
use repak::Compression::Oodle;
use repak::{Compression, PakReader};
use rfd::MessageButtons;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::atomic::Ordering::SeqCst;
use std::sync::atomic::{AtomicBool, AtomicI32};
use std::sync::{Arc, LazyLock};
use std::thread;
use std::time::Duration;
use tempfile::{tempdir, TempDir};
use tracing::{debug, error, info, instrument, warn};
use walkdir::WalkDir;

#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KawaiiPhysicsAdvancedOptions {
    #[serde(skip)]
    pub force_chain_rebuild: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_curves: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub damping: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stiffness: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gravity_scale: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub world_damping_location: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub world_damping_rotation: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub teleport_distance_threshold: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub teleport_rotation_threshold: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_warm_up: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warm_up_frames: Option<i32>,
    #[serde(skip_serializing_if = "is_false")]
    pub clear_curve_data: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub clear_external_forces: bool,
    #[serde(skip_serializing_if = "is_false")]
    pub disable_wind: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_world_space_gravity: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub use_project_gravity: Option<bool>,
}

impl Default for KawaiiPhysicsAdvancedOptions {
    /// Existing chains are rebuilt by default, matching 3.9.2 behaviour.
    fn default() -> Self {
        Self {
            force_chain_rebuild: true,
            use_curves: None,
            damping: None,
            stiffness: None,
            gravity_scale: None,
            world_damping_location: None,
            world_damping_rotation: None,
            teleport_distance_threshold: None,
            teleport_rotation_threshold: None,
            enable_warm_up: None,
            warm_up_frames: None,
            clear_curve_data: false,
            clear_external_forces: false,
            disable_wind: false,
            use_world_space_gravity: None,
            use_project_gravity: None,
        }
    }
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl KawaiiPhysicsAdvancedOptions {
    pub fn edit_options_json(&self) -> Option<String> {
        let value = serde_json::to_value(self).ok()?;
        value
            .as_object()
            .filter(|object| !object.is_empty())
            .and_then(|_| serde_json::to_string(&value).ok())
    }
}

fn tri_state_label(value: Option<bool>) -> &'static str {
    match value {
        None => "Keep original",
        Some(true) => "Enabled",
        Some(false) => "Disabled",
    }
}

fn optional_f32(ui: &mut egui::Ui, label: &str, value: &mut Option<f32>, initial: f32) {
    let mut enabled = value.is_some();
    if ui.checkbox(&mut enabled, label).changed() {
        *value = enabled.then_some(initial);
    }
    if let Some(value) = value.as_mut() {
        ui.add(egui::DragValue::new(value).speed(0.01));
    } else {
        ui.weak("Keep original");
    }
    ui.end_row();
}

fn optional_i32(ui: &mut egui::Ui, label: &str, value: &mut Option<i32>, initial: i32) {
    let mut enabled = value.is_some();
    if ui.checkbox(&mut enabled, label).changed() {
        *value = enabled.then_some(initial);
    }
    if let Some(value) = value.as_mut() {
        ui.add(egui::DragValue::new(value).range(0..=10_000));
    } else {
        ui.weak("Keep original");
    }
    ui.end_row();
}

fn tri_state(ui: &mut egui::Ui, id: &str, label: &str, value: &mut Option<bool>) {
    ui.label(label);
    ComboBox::from_id_salt(ui.make_persistent_id(id))
        .width(130.0)
        .selected_text(tri_state_label(*value))
        .show_ui(ui, |ui| {
            ui.selectable_value(value, None, "Keep original");
            ui.selectable_value(value, Some(true), "Enabled");
            ui.selectable_value(value, Some(false), "Disabled");
        });
    ui.end_row();
}

pub(crate) fn render_kawaii_advanced_options(
    ui: &mut egui::Ui,
    options: &mut KawaiiPhysicsAdvancedOptions,
) {
    ui.small("Overrides apply to every converted chain.");
    ui.checkbox(
        &mut options.force_chain_rebuild,
        "Rebuild existing chains (recommended)",
    )
    .on_hover_text("Rewrites Chains[0] so overrides and fixes apply. Turn off to keep existing chain data untouched.");
    if !options.force_chain_rebuild {
        ui.colored_label(
            egui::Color32::YELLOW,
            "Nodes that already have chain data will be skipped and left as-is.",
        );
    }

    ui.add_space(4.0);
    egui::Grid::new("kawaii_advanced_values")
        .num_columns(2)
        .spacing([12.0, 6.0])
        .show(ui, |ui| {
            tri_state(
                ui,
                "kawaii_use_curves",
                "Use curves",
                &mut options.use_curves,
            );
            optional_f32(ui, "Damping", &mut options.damping, 0.1);
            optional_f32(ui, "Stiffness", &mut options.stiffness, 0.05);
            optional_f32(ui, "Gravity scale", &mut options.gravity_scale, 1.0);
            optional_f32(
                ui,
                "World damping — location",
                &mut options.world_damping_location,
                0.8,
            );
            optional_f32(
                ui,
                "World damping — rotation",
                &mut options.world_damping_rotation,
                0.8,
            );
            optional_f32(
                ui,
                "Teleport distance",
                &mut options.teleport_distance_threshold,
                300.0,
            );
            optional_f32(
                ui,
                "Teleport rotation",
                &mut options.teleport_rotation_threshold,
                10.0,
            );
            tri_state(ui, "kawaii_warm_up", "Warm up", &mut options.enable_warm_up);
            optional_i32(ui, "Warm-up frames", &mut options.warm_up_frames, 0);
            tri_state(
                ui,
                "kawaii_world_gravity",
                "World-space gravity",
                &mut options.use_world_space_gravity,
            );
            tri_state(
                ui,
                "kawaii_project_gravity",
                "Project gravity",
                &mut options.use_project_gravity,
            );
        });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.checkbox(&mut options.clear_curve_data, "Clear curve data");
        ui.checkbox(&mut options.clear_external_forces, "Clear external forces");
        ui.checkbox(&mut options.disable_wind, "Disable wind");
    });

    if ui.button("Reset KawaiiPhysics options").clicked() {
        *options = KawaiiPhysicsAdvancedOptions::default();
    }
}

fn format_label(mod_entry: &InstallableMod) -> &'static str {
    if mod_entry.is_dir {
        "Folder"
    } else if mod_entry.iostore {
        "IoStore"
    } else {
        "Pak"
    }
}

/// (text, fill, stroke) colors for the format chip, matching the library's category chips.
fn format_chip_colors(mod_entry: &InstallableMod) -> (Color32, Color32, Color32) {
    let (text, fill, stroke) = if mod_entry.is_dir {
        ((213, 181, 255), (60, 42, 90), (111, 78, 164))
    } else if mod_entry.iostore {
        ((160, 203, 255), (31, 56, 88), (54, 105, 168))
    } else {
        ((255, 213, 137), (80, 55, 28), (142, 96, 44))
    };
    (
        Color32::from_rgb(text.0, text.1, text.2),
        Color32::from_rgb(fill.0, fill.1, fill.2),
        Color32::from_rgb(stroke.0, stroke.1, stroke.2),
    )
}

/// Titled card that groups related install options.
fn option_section(
    ui: &mut egui::Ui,
    palette: LibraryPalette,
    title: &str,
    add_contents: impl FnOnce(&mut egui::Ui),
) {
    ui.label(RichText::new(title.to_uppercase()).small().color(palette.muted));
    ui.add_space(2.0);
    egui::Frame::NONE
        .fill(palette.panel)
        .stroke(Stroke::new(1.0_f32, palette.outline))
        .corner_radius(6)
        .inner_margin(egui::Margin::same(12))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 8.0;
            add_contents(ui);
        });
    ui.add_space(14.0);
}

/// Checkbox with a short explanation underneath, so options don't need hover hunting.
fn described_checkbox(
    ui: &mut egui::Ui,
    palette: LibraryPalette,
    enabled: bool,
    value: &mut bool,
    label: &str,
    description: &str,
) -> egui::Response {
    let response = ui.add_enabled(enabled, Checkbox::new(value, label));
    let indent = ui.spacing().icon_width + ui.spacing().icon_spacing;
    ui.horizontal(|ui| {
        ui.add_space(indent);
        ui.add(Label::new(RichText::new(description).small().color(palette.muted)).wrap());
    });
    response
}

fn render_install_mod_options(ui: &mut egui::Ui, palette: LibraryPalette, mod_entry: &mut InstallableMod) {
    option_section(ui, palette, "Install as", |ui| {
        ui.add(
            TextEdit::singleline(&mut mod_entry.mod_name)
                .hint_text("Mod file name")
                .desired_width(f32::INFINITY),
        );
        ui.label(
            RichText::new("The file name used in your mods folder.")
                .small()
                .color(palette.muted),
        );
    });

    let porter_enabled = mod_entry.is_dir || mod_entry.repak;
    option_section(ui, palette, "Processing", |ui| {
        let repak_description = if mod_entry.is_dir {
            "Folders are always packed, so this is on."
        } else {
            "Unpack and rebuild the mod. Needed for the patches below."
        };
        described_checkbox(
            ui,
            palette,
            !mod_entry.is_dir,
            &mut mod_entry.repak,
            "To repak",
            repak_description,
        );
        described_checkbox(
            ui,
            palette,
            porter_enabled,
            &mut mod_entry.kawaii_porter,
            "Convert KawaiiPhysics",
            "Port the mod's KawaiiPhysics setup to the current game version.",
        );
        if porter_enabled && mod_entry.kawaii_porter {
            ui.indent("kawaii_advanced", |ui| {
                egui::CollapsingHeader::new("Advanced KawaiiPhysics")
                    .id_salt(("kawaii_advanced", &mod_entry.mod_path))
                    .show(ui, |ui| {
                        render_kawaii_advanced_options(ui, &mut mod_entry.kawaii_options);
                    });
            });
        }
        described_checkbox(
            ui,
            palette,
            porter_enabled,
            &mut mod_entry.default_hidden_material_patch,
            "Patch hidden mats",
            "Update which material slots the game hides by default on this skin.",
        );
        if mod_entry.iostore && !mod_entry.is_dir {
            let mut experimental = mod_entry.experimental_fixes
                && mod_entry.repak
                && mod_entry.default_hidden_material_patch;
            described_checkbox(
                ui,
                palette,
                true,
                &mut experimental,
                "Try experimental fixes",
                "Also turns on To repak and Patch hidden mats, then tries to repair mesh \
                 slots, broken material links and moved textures.",
            );
            mod_entry.set_experimental_fixes(experimental);
        }
    });

    option_section(ui, palette, "Pak settings", |ui| {
        if !porter_enabled {
            ui.label(
                RichText::new("Only used when the mod is repacked.")
                    .small()
                    .color(palette.muted),
            );
        }
        ui.add_enabled_ui(porter_enabled, |ui| {
            egui::Grid::new(("pak_settings", &mod_entry.mod_path))
                .num_columns(2)
                .spacing(egui::vec2(16.0, 8.0))
                .show(ui, |ui| {
                    ui.label(RichText::new("Mount point").color(palette.muted));
                    ui.add(
                        TextEdit::singleline(&mut mod_entry.mount_point)
                            .hint_text("../../../")
                            .desired_width(280.0),
                    );
                    ui.end_row();
                    ui.label(RichText::new("Path hash seed").color(palette.muted));
                    ui.add(
                        TextEdit::singleline(&mut mod_entry.path_hash_seed)
                            .hint_text("00000000")
                            .desired_width(280.0),
                    );
                    ui.end_row();
                    ui.label(RichText::new("Compression").color(palette.muted));
                    ComboBox::from_id_salt(("comp_level", &mod_entry.mod_path))
                        .width(280.0)
                        .selected_text(format!("{:?}", mod_entry.compression))
                        .show_ui(ui, |ui| {
                            for (value, label) in [
                                (Compression::Zlib, "Zlib"),
                                (Compression::Gzip, "Gzip"),
                                (Compression::Oodle, "Oodle"),
                                (Compression::Zstd, "Zstd"),
                                (Compression::LZ4, "LZ4"),
                            ] {
                                ui.selectable_value(&mut mod_entry.compression, value, label);
                            }
                        });
                    ui.end_row();
                });
        });
    });

    // The game no longer loads obfuscated/encrypted/stripped mods, so these options are
    // permanently disabled and forced off.
    mod_entry.obfuscated = false;
    mod_entry.encrypted = false;
    mod_entry.strip_audio = false;
    ui.label(
        RichText::new(
            "Obfuscate, Encrypt and Strip audio are unavailable: the game no longer loads \
             encrypted, obfuscated or stripped mods.",
        )
        .small()
        .color(palette.muted),
    );

    let unnamed = mod_entry
        .reader
        .as_ref()
        .map_or(0, |reader| reader.unresolved_path_hashes().len());
    if unnamed > 0 {
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.add(icon(egui::include_image!("../icons/warning.svg"), palette.accent));
            ui.label(
                RichText::new(format!(
                    "{unnamed} stripped entries could not be named from the game files; \
                     this pak will be installed as-is."
                ))
                .color(palette.accent),
            );
        });
    }
}

#[derive(Clone, Copy)]
enum BulkOption {
    Repak,
    KawaiiPhysics,
    HiddenMaterials,
    Experimental,
}

impl BulkOption {
    const ALL: [BulkOption; 4] = [
        Self::Repak,
        Self::KawaiiPhysics,
        Self::HiddenMaterials,
        Self::Experimental,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::Repak => "To repak",
            Self::KawaiiPhysics => "Convert KawaiiPhysics",
            Self::HiddenMaterials => "Patch hidden mats",
            Self::Experimental => "Try experimental fixes",
        }
    }

    fn applies_hint(self) -> &'static str {
        match self {
            Self::Repak => "Pak and IoStore mods. Folders are always packed.",
            Self::KawaiiPhysics | Self::HiddenMaterials => {
                "Folders, and mods with To repak turned on."
            }
            Self::Experimental => {
                "IoStore mods only. Also turns on To repak and Patch hidden mats."
            }
        }
    }

    /// Mirrors when the option is editable in the per-mod Processing card.
    fn applies_to(self, mod_entry: &InstallableMod) -> bool {
        match self {
            Self::Repak => !mod_entry.is_dir,
            Self::KawaiiPhysics | Self::HiddenMaterials => mod_entry.is_dir || mod_entry.repak,
            Self::Experimental => mod_entry.iostore && !mod_entry.is_dir,
        }
    }

    fn set(self, mod_entry: &mut InstallableMod, value: bool) {
        match self {
            Self::Repak => mod_entry.repak = value,
            Self::KawaiiPhysics => mod_entry.kawaii_porter = value,
            Self::HiddenMaterials => mod_entry.default_hidden_material_patch = value,
            Self::Experimental => mod_entry.set_experimental_fixes(value),
        }
    }
}

fn install_needs_to_legacy_console(mods: &[InstallableMod]) -> bool {
    mods.iter()
        .any(|mods| mods.enabled && mods.iostore && mods.repak)
}

#[derive(Debug, Clone)]
pub struct InstallableMod {
    pub mod_name: String,
    pub mod_type: String,
    pub repak: bool,
    pub kawaii_porter: bool,
    pub kawaii_options: KawaiiPhysicsAdvancedOptions,
    pub default_hidden_material_patch: bool,
    pub experimental_fixes: bool,
    pub is_dir: bool,
    pub path_hash_seed: String,
    pub mount_point: String,
    pub compression: Compression,
    pub reader: Option<PakReader>,
    pub mod_path: PathBuf,
    pub total_files: usize,
    pub iostore: bool,
    // the only reason we keep this is to filter out the archives during collection
    pub is_archived: bool,
    pub enabled: bool,
    pub obfuscated: bool,
    pub encrypted: bool,
    /// Write audio paks like stripped community mods: no full directory index, stored
    /// uncompressed. The game resolves files through the path hash index only.
    pub strip_audio: bool,
    /// Files that stop this mod from being stripped (anything but Wwise banks and media).
    pub strip_blockers: Vec<String>,
    // Keeps extracted archive files alive while the install dialog/worker still references them.
    #[allow(dead_code)]
    pub extracted_archive_dir: Option<Arc<TempDir>>,
    /// Only populated on the temporary, extracted copy of an opted-in IoStore mod.
    pub repair_inputs: Option<retoc::RepairInputs>,
    // pub audio_mod: bool,
}

impl InstallableMod {
    fn set_experimental_fixes(&mut self, enabled: bool) {
        self.experimental_fixes = enabled;
        if enabled {
            self.repak = true;
            self.default_hidden_material_patch = true;
        }
    }
}

impl Default for InstallableMod {
    fn default() -> Self {
        InstallableMod {
            obfuscated: false,
            encrypted: false,
            strip_audio: false,
            strip_blockers: Vec::new(),
            mod_name: "".to_string(),
            mod_type: "".to_string(),
            repak: false,
            kawaii_porter: true,
            kawaii_options: KawaiiPhysicsAdvancedOptions::default(),
            default_hidden_material_patch: true,
            experimental_fixes: false,
            is_dir: false,
            path_hash_seed: "".to_string(),
            mount_point: "".to_string(),
            compression: Default::default(),
            reader: None,
            mod_path: Default::default(),
            total_files: 0,
            iostore: false,
            is_archived: false,
            enabled: true,
            extracted_archive_dir: None,
            repair_inputs: None,
        }
    }
}

pub(crate) fn is_unsupported_companion_entry(mount_point: &str, entry: &str) -> bool {
    let mount_point = mount_point.replace('\\', "/");
    let entry = entry.replace('\\', "/");
    let full_path = if entry.starts_with("../../../") {
        entry
    } else {
        format!(
            "{}/{}",
            mount_point.trim_end_matches('/'),
            entry.trim_start_matches('/')
        )
    };

    ["../../../chunknames", "../../../patched_files"]
        .iter()
        .any(|unsupported| full_path.eq_ignore_ascii_case(unsupported))
        || full_path.contains("desktop.ini")
}

fn processable_asset_count<'a>(paths: impl IntoIterator<Item = &'a str>) -> usize {
    paths
        .into_iter()
        .filter(|path| path.to_ascii_lowercase().ends_with(".uasset"))
        .count()
        .max(1)
}

fn processable_iostore_asset_count<'a>(paths: impl IntoIterator<Item = &'a str>) -> usize {
    paths.into_iter().count().max(1)
}

pub(crate) fn install_progress_units(mods: &InstallableMod) -> usize {
    let asset_units = mods.total_files.max(1);

    if mods.iostore && mods.repak {
        asset_units.saturating_mul(2)
    } else {
        asset_units
    }
}

#[derive(Debug)]
enum InstallState {
    Ready,
    Running(thread::JoinHandle<Vec<InstallResult>>),
    Finished(Result<Vec<InstallResult>, ()>),
}

#[derive(Debug)]
pub struct ModInstallRequest {
    pub(crate) mods: Vec<InstallableMod>,
    repair_scan: crate::repair_scan::ScanDialog,
    mod_directory: PathBuf,
    state: InstallState,
    total_units: usize,
    progress: Arc<AtomicI32>,
    stop_thread: Arc<AtomicBool>,
    chunkdir: Option<PathBuf>,
    kawaii_physics_usmap: Option<PathBuf>,
    show_terminal_progress: bool,
    /// Mod whose options are shown in the detail pane.
    selected: usize,
}
impl ModInstallRequest {
    #[instrument(skip(mods), fields(mod_count = mods.len(), mod_directory = ?mod_directory))]
    pub fn new(
        mods: Vec<InstallableMod>,
        mod_directory: PathBuf,
        chunkdir: &Option<PathBuf>,
        kawaii_physics_usmap: &Option<PathBuf>,
    ) -> Self {
        info!("Created install request");
        let chunkdir = chunkdir.clone();
        let kawaii_physics_usmap = kawaii_physics_usmap.clone();
        Self {
            mods,
            mod_directory,
            state: InstallState::Ready,
            repair_scan: Default::default(),
            total_units: 0,
            progress: Arc::new(AtomicI32::new(0)),
            stop_thread: Arc::new(AtomicBool::new(false)),
            chunkdir,
            kawaii_physics_usmap,
            show_terminal_progress: false,
            selected: 0,
        }
    }

    /// Pre-fills the per-mod "Strip audio mod" option from the global setting. Mods with
    /// files other than audio banks are never stripped.
    pub fn with_strip_audio_default(mut self, enabled: bool) -> Self {
        for installable_mod in &mut self.mods {
            installable_mod.strip_blockers = Self::find_strip_blockers(installable_mod);
            // Stripping is disabled: the game no longer loads stripped paks.
            let _ = enabled;
            installable_mod.strip_audio = false;
        }
        self
    }

    fn find_strip_blockers(installable_mod: &InstallableMod) -> Vec<String> {
        if installable_mod.mod_type != "Audio" || installable_mod.iostore {
            return Vec::new();
        }
        let (mount_point, files) = match &installable_mod.reader {
            Some(reader) => (reader.mount_point().to_string(), reader.files()),
            None => {
                let mut paths = Vec::new();
                if collect_files(&mut paths, &installable_mod.mod_path).is_err() {
                    return Vec::new();
                }
                let files = paths
                    .iter()
                    .filter_map(|path| path.strip_prefix(&installable_mod.mod_path).ok())
                    .map(|path| path.to_string_lossy().replace('\\', "/"))
                    .collect();
                (installable_mod.mount_point.clone(), files)
            }
        };
        install_mod_logic::pak_files::strip_blockers(
            &mount_point,
            files.iter().map(String::as_str),
        )
    }
}

impl ModInstallRequest {
    fn mod_needs_kawaii_mapping(mods: &InstallableMod) -> bool {
        (mods.kawaii_porter || mods.default_hidden_material_patch) && (mods.is_dir || mods.repak)
    }

    fn missing_kawaii_mapping_error(&self) -> Option<&'static str> {
        let needs_mapping = self
            .mods
            .iter()
            .any(|mods| mods.enabled && Self::mod_needs_kawaii_mapping(mods));

        if needs_mapping && self.kawaii_physics_usmap.is_none() {
            Some("Select a mapping file before installing with UAssetAPI patches enabled.")
        } else {
            None
        }
    }

    pub(crate) fn is_installing(&self) -> bool {
        matches!(self.state, InstallState::Running(_))
    }

    pub(crate) fn request_stop(&self) {
        self.stop_thread.store(true, SeqCst);
    }

    pub(crate) fn poll_install(&mut self, ctx: &egui::Context) -> bool {
        let InstallState::Running(worker) = &self.state else {
            return false;
        };
        if !worker.is_finished() {
            ctx.request_repaint_after(Duration::from_millis(100));
            return false;
        }

        let InstallState::Running(worker) = std::mem::replace(&mut self.state, InstallState::Ready)
        else {
            unreachable!();
        };
        self.state = InstallState::Finished(worker.join().map_err(|_| {
            error!("Install worker stopped unexpectedly");
        }));
        true
    }

    fn start_install(&mut self, ctx: &egui::Context) {
        if let Some(message) = self.missing_kawaii_mapping_error() {
            rfd::MessageDialog::new()
                .set_buttons(MessageButtons::Ok)
                .set_title("Missing mapping file")
                .set_description(message)
                .set_level(rfd::MessageLevel::Error)
                .show();
            return;
        }

        let mut mods = self.mods.clone();
        self.show_terminal_progress = install_needs_to_legacy_console(&mods);
        if self.show_terminal_progress {
            crate::install_terminal::clear_terminal();
            #[cfg(windows)]
            if crate::has_attached_console() {
                crate::redirect_stdio();
            }
        }
        self.total_units = mods
            .iter()
            .filter(|mod_entry| mod_entry.enabled)
            .map(install_progress_units)
            .sum::<usize>()
            .max(1);
        let dir = self.mod_directory.clone();
        let progress = self.progress.clone();
        let stop_thread = self.stop_thread.clone();
        let chunkdir = self.chunkdir.clone();
        let kawaii_physics_usmap = self.kawaii_physics_usmap.clone();
        self.state = InstallState::Running(thread::spawn(move || {
            install_mods_in_viewport(
                &mut mods,
                &dir,
                progress,
                &stop_thread,
                &chunkdir,
                &kawaii_physics_usmap,
            )
        }));
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    #[instrument(skip(self, ctx, show_callback), fields(mod_count = self.mods.len(), mod_directory = ?self.mod_directory))]
    pub fn new_mod_dialog(&mut self, ctx: &egui::Context, show_callback: &mut bool, pink_theme: bool) {
        if self.show_terminal_progress {
            self.show_terminal_progress =
                crate::install_terminal::show_install_terminal(ctx, !self.is_installing());
        }

        let viewport_options = egui::ViewportBuilder::default()
            .with_title("Install mods")
            .with_icon(ICON.clone())
            .with_inner_size([1180.0, 760.0])
            .with_min_inner_size([900.0, 520.0])
            .with_always_on_top();

        Context::show_viewport_immediate(
            ctx,
            egui::ViewportId::from_hash_of("immediate_viewport"),
            viewport_options,
            |ctx, class| {
                assert!(
                    class == egui::ViewportClass::Immediate,
                    "This egui backend doesn't support multiple viewports"
                );

                if ctx.input(|i| i.viewport().close_requested()) {
                    if self.repair_scan.cancel_if_running() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    } else if self.is_installing() {
                        self.request_stop();
                        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    } else {
                        *show_callback = false;
                        return;
                    }
                }

                setup_custom_style(ctx, pink_theme);
                let palette = LibraryPalette::new(pink_theme);
                let panel_frame = |fill, margin: egui::Margin| {
                    egui::Frame::side_top_panel(&ctx.style())
                        .fill(fill)
                        .stroke(Stroke::new(1.0_f32, palette.outline))
                        .inner_margin(margin)
                };
                let bone_text = |ui: &mut egui::Ui| {
                    if !pink_theme {
                        ui.visuals_mut().override_text_color = Some(LibraryPalette::BONE);
                    }
                };

                if let Some(rows) = self.repair_scan.show(ctx, "Enable experimental fixes only for checked candidates") {
                    self.apply_scan(&rows);
                }
                egui::TopBottomPanel::bottom("install_mod_bottom_panel")
                    .frame(panel_frame(palette.panel, egui::Margin::symmetric(20, 12)))
                    .show(ctx, |ui| {
                        bone_text(ui);
                        self.footer_ui(ui, ctx, palette, show_callback);
                    });

                if matches!(self.state, InstallState::Finished(_)) {
                    egui::CentralPanel::default()
                        .frame(panel_frame(palette.surface, egui::Margin::same(24)))
                        .show(ctx, |ui| {
                            bone_text(ui);
                            match &self.state {
                                InstallState::Finished(Ok(results)) => install_results_ui(ui, results),
                                _ => {
                                    ui.heading("Install interrupted");
                                    ui.label("The install stopped unexpectedly. Check the mod folder before trying again.");
                                }
                            }
                        });
                    return;
                }

                let editable = !self.is_installing();
                egui::SidePanel::left("install_mod_list")
                    .default_width(420.0)
                    .width_range(320.0..=560.0)
                    .frame(panel_frame(palette.panel, egui::Margin::symmetric(20, 18)))
                    .show(ctx, |ui| {
                        bone_text(ui);
                        ui.add_enabled_ui(editable, |ui| self.mod_list_ui(ui, palette));
                    });
                egui::CentralPanel::default()
                    .frame(panel_frame(palette.surface, egui::Margin::symmetric(24, 18)))
                    .show(ctx, |ui| {
                        bone_text(ui);
                        ui.add_enabled_ui(editable, |ui| self.selected_mod_ui(ui, palette));
                    });
            },
        );
    }

    pub(crate) fn apply_scan(&mut self, rows: &[crate::repair_scan::Finding]) {
        let scanned: std::collections::HashMap<_, _> = rows.iter()
            .map(|row| (&row.path, row.checked))
            .collect();
        for entry in self.mods.iter_mut()
            .filter(|m| m.enabled && BulkOption::Experimental.applies_to(m))
        {
            if let Some(&checked) = scanned.get(&entry.mod_path) {
                entry.set_experimental_fixes(checked);
            }
        }
    }

    fn enabled_count(&self) -> usize {
        self.mods.iter().filter(|mod_entry| mod_entry.enabled).count()
    }

    fn footer_ui(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        palette: LibraryPalette,
        show_callback: &mut bool,
    ) {
        ui.spacing_mut().button_padding = egui::vec2(14.0, 6.0);
        ui.spacing_mut().icon_spacing = 8.0;
        let outlined = |text: &str| {
            egui::Button::new(text)
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::new(1.0_f32, palette.selected_outline))
                .corner_radius(5)
                .min_size(egui::vec2(0.0, CONTROL_HEIGHT))
        };
        ui.horizontal(|ui| {
            ui.set_min_height(CONTROL_HEIGHT);
            match &self.state {
                InstallState::Ready => {
                    let count = self.enabled_count();
                    match self.missing_kawaii_mapping_error() {
                        Some(message) => {
                            ui.add(icon(egui::include_image!("../icons/warning.svg"), palette.accent));
                            ui.label(RichText::new(message).color(palette.accent));
                        }
                        None => {
                            ui.label(
                                RichText::new(format!("{count} of {} selected", self.mods.len()))
                                    .color(palette.muted),
                            );
                        }
                    }
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        let label = format!("Install {count} mod{}", if count == 1 { "" } else { "s" });
                        let install = egui::Button::image_and_text(
                            icon(egui::include_image!("../icons/arrow-to-tray.svg"), LibraryPalette::INK),
                            RichText::new(label).strong().color(LibraryPalette::INK),
                        )
                        .fill(LibraryPalette::RIVAL_RED)
                        .stroke(Stroke::NONE)
                        .corner_radius(5)
                        .min_size(egui::vec2(0.0, CONTROL_HEIGHT));
                        let install = ui
                            .add_enabled(count > 0, install)
                            .on_disabled_hover_text("Select at least one mod to install.");
                        if ui.add(outlined("Cancel")).clicked() {
                            *show_callback = false;
                        } else if install.clicked() {
                            self.start_install(ctx);
                        }
                    });
                }
                InstallState::Running(_) => {
                    let stopping = self.stop_thread.load(SeqCst);
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        let stop_label = if stopping { "Stopping…" } else { "Stop after current mod" };
                        if ui.add_enabled(!stopping, outlined(stop_label)).clicked() {
                            self.request_stop();
                        }
                        let completed_units =
                            (self.progress.load(SeqCst).max(0) as usize).min(self.total_units);
                        let fraction = completed_units as f32 / self.total_units.max(1) as f32;
                        ui.add(
                            egui::ProgressBar::new(fraction)
                                .desired_width(ui.available_width())
                                .desired_height(CONTROL_HEIGHT - 8.0)
                                .fill(palette.accent)
                                .corner_radius(4)
                                .text(
                                    RichText::new(format!(
                                        "Installing {} mods… {:.0}%",
                                        self.enabled_count(),
                                        fraction * 100.0
                                    ))
                                    .color(LibraryPalette::BONE),
                                )
                                .animate(true),
                        );
                    });
                }
                InstallState::Finished(_) => {
                    ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(outlined("Close")).clicked() {
                            *show_callback = false;
                        }
                    });
                }
            }
        });
    }

    /// Turns one Processing option on or off for every checked mod it applies to.
    fn bulk_options_menu(&mut self, ui: &mut egui::Ui, palette: LibraryPalette) {
        ui.set_min_width(320.0);
        ui.label(
            RichText::new("Applies to checked mods only.")
                .small()
                .color(palette.muted),
        );
        egui::Grid::new("bulk_install_options")
            .num_columns(3)
            .spacing(egui::vec2(10.0, 6.0))
            .show(ui, |ui| {
                for option in BulkOption::ALL {
                    let count = self
                        .mods
                        .iter()
                        .filter(|mod_entry| mod_entry.enabled && option.applies_to(mod_entry))
                        .count();
                    ui.label(option.label())
                        .on_hover_text(option.applies_hint());
                    for (text, value) in [("On", true), ("Off", false)] {
                        if ui
                            .add_enabled(count > 0, egui::Button::new(format!("{text} ({count})")))
                            .clicked()
                        {
                            for mod_entry in self
                                .mods
                                .iter_mut()
                                .filter(|mod_entry| mod_entry.enabled && option.applies_to(mod_entry))
                            {
                                option.set(mod_entry, value);
                            }
                        }
                    }
                    ui.end_row();
                }
            });
    }

    fn mod_list_ui(&mut self, ui: &mut egui::Ui, palette: LibraryPalette) {
        ui.label(RichText::new("Install mods").size(body_size(ui) + 13.0).strong());
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 18.0;
            ui.label(RichText::new(format!("{} mods", self.mods.len())).color(palette.muted));
            ui.label(RichText::new(format!("{} selected", self.enabled_count())).color(palette.muted));
            ui.with_layout(egui::Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let all_enabled = self.mods.iter().all(|mod_entry| mod_entry.enabled);
                let (label, value) = if all_enabled {
                    ("Select none", false)
                } else {
                    ("Select all", true)
                };
                if ui
                    .add(egui::Button::new(RichText::new(label).color(palette.accent)).frame(false))
                    .clicked()
                {
                    for mod_entry in &mut self.mods {
                        mod_entry.enabled = value;
                    }
                }
            });
        });
        ui.add_enabled_ui(self.enabled_count() > 0, |ui| {
            if ui.add_enabled(self.mods.iter().any(|m| m.enabled && BulkOption::Experimental.applies_to(m)),
                egui::Button::new("Scan checked mods for fixes"))
                .on_hover_text("Review experimental repair candidates before installing. Only checked IoStore mods are scanned.")
                .clicked() {
                let paths = self.mods.iter().filter(|m| m.enabled && BulkOption::Experimental.applies_to(m))
                    .map(|m| m.mod_path.clone()).collect();
                if !self.kawaii_physics_usmap.as_ref().is_some_and(|p| p.is_file()) {
                    if let Ok(Some(mapping)) = crate::utils::latest_depot_usmap_path(None) {
                        self.kawaii_physics_usmap = Some(mapping);
                    }
                }
                self.repair_scan.start(paths, self.chunkdir.clone(), self.kawaii_physics_usmap.clone());
            }
            let button = egui::Button::new("Set options for checked mods…")
                .fill(Color32::TRANSPARENT)
                .stroke(Stroke::new(1.0_f32, palette.outline))
                .corner_radius(4);
            egui::menu::menu_custom_button(ui, button, |ui| self.bulk_options_menu(ui, palette))
                .response
            .on_disabled_hover_text("Check at least one mod first.");
        });
        ui.add_space(12.0);

        let content_width = (ui.available_width() - ui.spacing().scroll.allocated_width()).max(0.0);
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_width(content_width);
                for idx in 0..self.mods.len() {
                    let is_selected = self.selected == idx;
                    let mod_entry = &mut self.mods[idx];
                    let (chip_text, chip_fill, chip_stroke) = format_chip_colors(mod_entry);
                    let mut checkbox_rect = egui::Rect::NOTHING;
                    let card = egui::Frame::NONE
                        .fill(if is_selected { palette.selected } else { palette.surface })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if is_selected { palette.selected_outline } else { palette.outline },
                        ))
                        .corner_radius(4)
                        .inner_margin(egui::Margin::symmetric(8, 6))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                checkbox_rect = ui
                                    .add(Checkbox::without_text(&mut mod_entry.enabled))
                                    .on_hover_text("Install this mod")
                                    .rect;
                                ui.vertical(|ui| {
                                    let name = RichText::new(&mod_entry.mod_name)
                                        .strong()
                                        .size(body_size(ui) + 2.0);
                                    let name = if mod_entry.enabled {
                                        name
                                    } else {
                                        name.color(palette.muted)
                                    };
                                    ui.add(Label::new(name).truncate().selectable(false));
                                    ui.horizontal(|ui| {
                                        chip(ui, format_label(mod_entry), chip_text, chip_fill, chip_stroke);
                                        if !mod_entry.mod_type.is_empty() {
                                            ui.add(
                                                Label::new(
                                                    RichText::new(&mod_entry.mod_type)
                                                        .small()
                                                        .color(palette.muted),
                                                )
                                                .truncate()
                                                .selectable(false),
                                            );
                                        }
                                    });
                                });
                            });
                        });

                    let rect = card.response.rect;
                    let clickable = egui::Rect::from_min_max(
                        egui::pos2(checkbox_rect.right() + 4.0, rect.top()),
                        rect.max,
                    );
                    let response = ui
                        .interact(clickable, ui.id().with(("install_card", idx)), egui::Sense::click())
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(mod_entry.mod_path.display().to_string());
                    if response.clicked() {
                        self.selected = idx;
                    }
                    if is_selected {
                        let corner = rect.left_top();
                        ui.painter().add(egui::Shape::convex_polygon(
                            vec![corner, corner + egui::vec2(12.0, 0.0), corner + egui::vec2(0.0, 12.0)],
                            palette.accent,
                            Stroke::NONE,
                        ));
                    }
                    ui.add_space(4.0);
                }
            });
    }

    fn selected_mod_ui(&mut self, ui: &mut egui::Ui, palette: LibraryPalette) {
        let Some(mod_entry) = self.mods.get_mut(self.selected) else {
            ui.weak("No mods to install.");
            return;
        };
        let (chip_text, chip_fill, chip_stroke) = format_chip_colors(mod_entry);

        ui.with_layout(egui::Layout::left_to_right(Align::Min), |ui| {
            ui.allocate_ui_with_layout(
                egui::vec2((ui.available_width() - 200.0).max(160.0), 0.0),
                egui::Layout::top_down(Align::Min),
                |ui| {
                    ui.add(
                        Label::new(
                            RichText::new(&mod_entry.mod_name)
                                .size(body_size(ui) + 11.0)
                                .strong(),
                        )
                        .truncate(),
                    );
                    ui.horizontal(|ui| {
                        chip(ui, format_label(mod_entry), chip_text, chip_fill, chip_stroke);
                        if !mod_entry.mod_type.is_empty() {
                            ui.add(
                                Label::new(RichText::new(&mod_entry.mod_type).color(palette.muted))
                                    .truncate(),
                            );
                        }
                    });
                    // Trim from the left: the file name at the end is the useful part.
                    let full_path = mod_entry.mod_path.display().to_string();
                    let chars = full_path.chars().count();
                    let shown_path = if chars > 72 {
                        format!("…{}", full_path.chars().skip(chars - 71).collect::<String>())
                    } else {
                        full_path
                    };
                    ui.add(
                        Label::new(
                            RichText::new(shown_path)
                                .monospace()
                                .size(body_size(ui) - 1.0)
                                .color(palette.muted),
                        )
                        .truncate(),
                    )
                    .on_hover_text(mod_entry.mod_path.display().to_string());
                },
            );
            ui.allocate_ui_with_layout(
                egui::vec2(ui.available_width(), CONTROL_HEIGHT),
                egui::Layout::right_to_left(Align::Center),
                |ui| {
                    ui.scope(|ui| {
                        ui.visuals_mut().selection = Selection {
                            bg_fill: LibraryPalette::RIVAL_RED,
                            stroke: Stroke::new(1.0_f32, LibraryPalette::BONE),
                        };
                        crate::ios_widget::labeled_toggle_ui(
                            ui,
                            &mut mod_entry.enabled,
                            "Install this mod",
                            Some(LibraryPalette::BONE),
                        );
                    });
                    ui.label(RichText::new("Install").color(palette.muted));
                },
            );
        });
        ui.add_space(16.0);

        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                ui.set_max_width(720.0);
                let options_id = ("install_options", mod_entry.mod_path.clone());
                ui.push_id(options_id, |ui| {
                    render_install_mod_options(ui, palette, mod_entry);
                });
            });
    }
}

fn install_results_ui(ui: &mut egui::Ui, results: &[InstallResult]) {
    let mut counts = [0; 4];
    for result in results {
        let index = match result.outcome {
            InstallOutcome::Installed => 0,
            InstallOutcome::Failed(_) => 1,
            InstallOutcome::Skipped => 2,
            InstallOutcome::Cancelled => 3,
        };
        counts[index] += 1;
    }
    let summary = counts
        .into_iter()
        .zip(["installed", "failed", "skipped", "cancelled"])
        .filter(|(count, label)| *count > 0 || *label == "installed")
        .map(|(count, label)| format!("{count} {label}"))
        .collect::<Vec<_>>()
        .join(" · ");

    ui.heading("Install results");
    ui.label(egui::RichText::new(summary).strong());
    ui.separator();
    egui::ScrollArea::vertical().show(ui, |ui| {
        for result in results {
            let (status, reason) = match &result.outcome {
                InstallOutcome::Installed => ("Installed", None),
                InstallOutcome::Failed(reason) => ("Failed", Some(reason.as_str())),
                InstallOutcome::Skipped => ("Skipped", Some("This mod was unchecked.")),
                InstallOutcome::Cancelled => (
                    "Cancelled",
                    Some("The batch was stopped before this mod started."),
                ),
            };
            ui.horizontal_wrapped(|ui| {
                let mut status = egui::RichText::new(status).strong();
                if matches!(result.outcome, InstallOutcome::Failed(_)) {
                    status = status.color(ui.visuals().error_fg_color);
                }
                ui.label(status);
                ui.label(&result.mod_name);
            });
            if let Some(reason) = reason {
                ui.add(Label::new(reason).wrap().selectable(true));
            }
            ui.separator();
        }
    });
}

pub static AES_KEY: LazyLock<AesKey> = LazyLock::new(|| {
    AesKey::from_str("0C263D8C22DCB085894899C3A3796383E9BF9DE0CBFB08C9BF2DEF2E84F29D74")
        .expect("Unable to initialise AES_KEY")
});

#[instrument(fields(path))]
fn archive_payload_root(root: &std::path::Path) -> PathBuf {
    let Ok(entries) = std::fs::read_dir(root) else {
        return root.to_path_buf();
    };
    let mut dirs = Vec::new();
    let mut files = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            dirs.push(path);
        } else {
            files += 1;
        }
    }
    if files == 0 && dirs.len() == 1 {
        dirs.pop().unwrap()
    } else {
        root.to_path_buf()
    }
}

fn find_mods_from_archive(
    path: &std::path::Path,
    archive_dir: Arc<TempDir>,
) -> Vec<InstallableMod> {
    let mut new_mods = Vec::<InstallableMod>::new();
    debug!("Scanning extracted archive directory");
    for entry in WalkDir::new(path) {
        let entry = entry.expect("Failed to read directory entry");
        let path = entry.path();
        if path.is_file() {
            let builder = crate::pak_names::open_pak(path);

            if let Ok(builder) = builder {
                let mut len = 1;
                let mut modtype = String::from("Unknown");
                let mut iostore = false;

                let pak_path = path.with_extension("pak");
                let utoc_path = path.with_extension("utoc");
                let ucas_path = path.with_extension("ucas");

                if pak_path.exists() && utoc_path.exists() && ucas_path.exists() {
                    // this is a mod of type s2, create a new Installable mod from its characteristics
                    let utoc_path = path.with_extension("utoc");

                    let files = read_utoc(&utoc_path, &builder, &path);
                    let files = files
                        .iter()
                        .map(|x| x.file_path.clone())
                        .collect::<Vec<_>>();
                    len = processable_iostore_asset_count(files.iter().map(String::as_str));
                    modtype = get_current_pak_characteristics(files);
                    iostore = true;
                }
                // IF ONLY PAK IS FOUND WE NEED TO EXTRACT AND INSTALL THE PAK
                else if pak_path.exists() {
                    let files = builder.files();
                    len = processable_asset_count(files.iter().map(String::as_str));
                    modtype = get_current_pak_characteristics(files);
                }

                let installable_mod = InstallableMod {
                    mod_name: path.file_stem().unwrap().to_str().unwrap().to_string(),
                    mod_type: modtype.to_string(),
                    repak: !iostore,
                    is_dir: false,
                    reader: Some(builder),
                    mod_path: path.to_path_buf(),
                    mount_point: "../../../".to_string(),
                    path_hash_seed: "00000000".to_string(),
                    total_files: len,
                    iostore,
                    is_archived: false,
                    compression: Oodle,
                    extracted_archive_dir: Some(archive_dir.clone()),
                    ..Default::default()
                };

                debug!(mod_name = %installable_mod.mod_name, mod_type = %installable_mod.mod_type, "Discovered archived mod");
                new_mods.push(installable_mod);
            }
        }
    }

    new_mods
}

fn extracted_archive_raw_directory_mod(
    archive_path: &std::path::Path,
    root: PathBuf,
    archive_dir: Arc<TempDir>,
) -> Result<Option<InstallableMod>, repak::Error> {
    let mut files = vec![];
    collect_files(&mut files, &root)?;
    if !files.iter().any(|path| {
        path.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("uasset"))
    }) {
        return Ok(None);
    }

    let file_names = files
        .iter()
        .map(|s| s.to_str().unwrap().to_string())
        .collect::<Vec<_>>();
    let len = processable_asset_count(file_names.iter().map(String::as_str));
    let modtype = get_current_pak_characteristics(file_names);

    Ok(Some(InstallableMod {
        mod_name: archive_path
            .file_stem()
            .unwrap()
            .to_str()
            .unwrap()
            .to_string(),
        mod_type: modtype,
        is_dir: true,
        mod_path: root,
        mount_point: "../../../".to_string(),
        path_hash_seed: "00000000".to_string(),
        total_files: len,
        extracted_archive_dir: Some(archive_dir),
        ..Default::default()
    }))
}

#[instrument(skip(paths), fields(path_count = paths.len()))]
pub fn map_to_mods_internal(paths: &[PathBuf]) -> Vec<InstallableMod> {
    let mut extensible_vec: Vec<InstallableMod> = Vec::new();
    info!("Mapping paths into installable mods");
    let mut installable_mods = paths
        .iter()
        .map(|path| {
            let is_dir = path.clone().is_dir();
            let extension = path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.to_ascii_lowercase())
                .unwrap_or_default();
            let is_archive = matches!(extension.as_str(), "7z" | "zip" | "rar");

            let mut modtype = "Unknown".to_string();
            let mut pak = None;
            let mut len = 1;
            let mut iostore = false;
            let mut mod_path = path.clone();

            if !is_dir && !is_archive {
                debug!(?path, "Inspecting pak file");
                let pak_path = path.with_extension("pak");
                let utoc_path = path.with_extension("utoc");
                let ucas_path = path.with_extension("ucas");
                let reader_path = if extension == "utoc" || extension == "ucas" {
                    pak_path.clone()
                } else {
                    path.clone()
                };
                mod_path = reader_path.clone();

                let builder = crate::pak_names::open_pak(&reader_path);
                match builder {
                    Ok(builder) => {
                        pak = Some(builder.clone());
                        if pak_path.exists() && utoc_path.exists() && ucas_path.exists() {
                            let files = read_utoc(&utoc_path, &builder, &pak_path);
                            let files = files
                                .iter()
                                .map(|x| x.file_path.clone())
                                .collect::<Vec<_>>();
                            len = processable_iostore_asset_count(files.iter().map(String::as_str));
                            modtype = get_current_pak_characteristics(files);
                            iostore = true;
                        } else {
                            let files = builder.files();
                            len = processable_asset_count(files.iter().map(String::as_str));
                            modtype = get_current_pak_characteristics(files);
                        }
                    }
                    Err(e) => {
                        error!(?path, error = %e, "Error reading pak file");
                        return Err(e);
                    }
                }
            }

            if is_dir {
                debug!(?path, "Inspecting directory mod");
                let mut files = vec![];
                collect_files(&mut files, path)?;
                let files = files
                    .iter()
                    .map(|s| s.to_str().unwrap().to_string())
                    .collect::<Vec<_>>();
                len = processable_asset_count(files.iter().map(String::as_str));
                modtype = get_current_pak_characteristics(files);
            }

            if is_archive {
                info!(?path, "Extracting archive for inspection");
                modtype = "Season 2 Archives".to_string();
                let archive_dir = Arc::new(tempdir().unwrap());

                if extension == "zip" {
                    extract_zip(path, archive_dir.path()).expect("Unable to install mod")
                } else if extension == "rar" {
                    extract_rar(path, archive_dir.path()).expect("Unable to install mod")
                } else if extension == "7z" {
                    extract_7z(path, archive_dir.path()).expect("Unable to install mod")
                }

                let root = archive_payload_root(archive_dir.path());
                if let Some(mods) =
                    extracted_archive_raw_directory_mod(path, root.clone(), archive_dir.clone())?
                {
                    extensible_vec.push(mods);
                }

                // Now find pak files / s2 archives and turn them into installable mods
                let mut new_mods = find_mods_from_archive(&root, archive_dir);
                extensible_vec.append(&mut new_mods);
            }

            Ok(InstallableMod {
                mod_name: path.file_stem().unwrap().to_str().unwrap().to_string(),
                mod_type: modtype,
                repak: !is_dir && pak.is_some() && !iostore,
                is_dir,
                reader: pak,
                mod_path,
                mount_point: "../../../".to_string(),
                path_hash_seed: "00000000".to_string(),
                total_files: len,
                iostore,
                is_archived: is_archive,
                ..Default::default()
            })
        })
        .filter_map(|x: Result<InstallableMod, repak::Error>| x.ok())
        .filter(|x| !x.is_archived)
        .collect::<Vec<_>>();

    installable_mods.extend(extensible_vec);

    // debug!("Mapped installable mods: {:?}", installable_mods);
    installable_mods
}

pub fn map_paths_to_mods(paths: &[PathBuf]) -> Vec<InstallableMod> {
    map_to_mods_internal(paths)
}

pub fn map_dropped_file_to_mods(dropped_files: &[egui::DroppedFile]) -> Vec<InstallableMod> {
    let paths = dropped_files
        .iter()
        .map(|f| f.path.clone().unwrap())
        .collect::<Vec<_>>();

    map_to_mods_internal(&paths)
}

#[cfg(test)]
mod tests {
    use super::{
        egui, install_results_ui, is_unsupported_companion_entry, BulkOption, InstallOutcome,
        InstallResult,
        InstallableMod, KawaiiPhysicsAdvancedOptions, LibraryPalette, ModInstallRequest,
    };
    use std::path::PathBuf;

    #[test]
    fn mixed_install_results_show_successes_and_the_failure_reason() {
        let results = [
            InstallResult {
                mod_name: "First mod".into(),
                outcome: InstallOutcome::Installed,
            },
            InstallResult {
                mod_name: "Missing texture pack".into(),
                outcome: InstallOutcome::Failed("Could not copy texture.ucas".into()),
            },
            InstallResult {
                mod_name: "Last mod".into(),
                outcome: InstallOutcome::Installed,
            },
        ];
        let output = egui::Context::default().run(egui::RawInput::default(), |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| install_results_ui(ui, &results));
        });
        fn contains_text(shape: &egui::Shape, expected: &str) -> bool {
            match shape {
                egui::Shape::Text(text) => text.galley.text() == expected,
                egui::Shape::Vec(shapes) => {
                    shapes.iter().any(|shape| contains_text(shape, expected))
                }
                _ => false,
            }
        }
        for expected in [
            "2 installed · 1 failed",
            "First mod",
            "Missing texture pack",
            "Could not copy texture.ucas",
            "Last mod",
        ] {
            assert!(
                output
                    .shapes
                    .iter()
                    .any(|shape| contains_text(&shape.shape, expected)),
                "Missing results text: {expected}"
            );
        }
    }

    #[test]
    fn bulk_options_only_change_checked_mods_they_apply_to() {
        let iostore = InstallableMod {
            iostore: true,
            ..Default::default()
        };
        let folder = InstallableMod {
            is_dir: true,
            ..Default::default()
        };
        let unchecked = InstallableMod {
            iostore: true,
            enabled: false,
            ..Default::default()
        };
        let mut mods = [iostore, folder, unchecked];
        for mod_entry in mods
            .iter_mut()
            .filter(|mod_entry| mod_entry.enabled && BulkOption::Experimental.applies_to(mod_entry))
        {
            BulkOption::Experimental.set(mod_entry, true);
        }
        assert!(mods[0].experimental_fixes && mods[0].repak, "turns on its prerequisites");
        assert!(!mods[1].experimental_fixes, "folders can't use experimental fixes");
        assert!(!mods[2].experimental_fixes, "unchecked mods are left alone");
    }

    #[test]
    fn install_dialog_lists_mods_and_shows_the_selected_mods_options() {
        let mods = ["First mod", "Second mod"]
            .into_iter()
            .map(|name| InstallableMod {
                mod_name: name.into(),
                mod_path: PathBuf::from(format!("{name}.pak")),
                iostore: true,
                ..Default::default()
            })
            .collect();
        let mut request = ModInstallRequest::new(mods, PathBuf::new(), &None, &None);
        request.selected = 1;
        let palette = LibraryPalette::new(false);
        let output = egui::Context::default().run(egui::RawInput::default(), |ctx| {
            egui::SidePanel::left("list").show(ctx, |ui| request.mod_list_ui(ui, palette));
            egui::CentralPanel::default().show(ctx, |ui| request.selected_mod_ui(ui, palette));
        });
        let texts = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>();
        for expected in ["First mod", "Second mod", "2 selected", "IoStore", "PROCESSING"] {
            assert!(texts.iter().any(|text| text == expected), "missing {expected}");
        }
        // Card, detail title and the "Install as" field: only the selected mod gets the last two.
        assert_eq!(texts.iter().filter(|text| *text == "Second mod").count(), 3);
        assert_eq!(texts.iter().filter(|text| *text == "First mod").count(), 1);
    }

    #[test]
    fn kawaii_advanced_options_rebuild_by_default_and_use_bridge_names() {
        let defaults = KawaiiPhysicsAdvancedOptions::default();
        assert!(defaults.force_chain_rebuild);
        assert_eq!(defaults.edit_options_json(), None);

        let options = KawaiiPhysicsAdvancedOptions {
            force_chain_rebuild: true,
            damping: Some(0.25),
            clear_curve_data: true,
            use_world_space_gravity: Some(false),
            ..Default::default()
        };
        let json: serde_json::Value =
            serde_json::from_str(&options.edit_options_json().unwrap()).unwrap();
        assert_eq!(json["damping"], 0.25);
        assert_eq!(json["clearCurveData"], true);
        assert_eq!(json["useWorldSpaceGravity"], false);
        assert!(json.get("forceChainRebuild").is_none());
    }

    #[test]
    fn detects_unsupported_entries_at_the_mounted_path() {
        assert!(is_unsupported_companion_entry("../../../", "chunknames"));
        assert!(is_unsupported_companion_entry("../../../", "patched_files"));
        assert!(is_unsupported_companion_entry("", "../../../chunknames"));
        assert!(is_unsupported_companion_entry(
            "..\\..\\..\\",
            "PATCHED_FILES"
        ));
        assert!(!is_unsupported_companion_entry(
            "../../../Marvel/Content/",
            "chunknames"
        ));
    }
}
