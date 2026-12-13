pub mod install_mod_logic;

use crate::install_mod::install_mod_logic::archives::*;
use crate::main_ui::setup_custom_style;
use crate::utils::{collect_files, get_current_pak_characteristics};
use crate::utoc_utils::read_utoc;
use crate::ICON;
use eframe::egui;
use eframe::egui::{Align, Checkbox, ComboBox, Context, Label, TextEdit};
use egui_extras::{Column, TableBuilder};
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

fn install_mod_row_height(mod_entry: &InstallableMod) -> f32 {
    if !mod_entry.options_expanded {
        28.0
    } else if (mod_entry.is_dir || mod_entry.repak)
        && mod_entry.kawaii_porter
        && mod_entry.kawaii_advanced_expanded
    {
        970.0
    } else {
        370.0
    }
}

fn render_install_mod_options(ui: &mut egui::Ui, mod_entry: &mut InstallableMod) {
    let options_label = if mod_entry.options_expanded {
        "▼ Options"
    } else {
        "▶ Options"
    };
    if ui
        .add(egui::Button::new(options_label).frame(false))
        .clicked()
    {
        mod_entry.options_expanded = !mod_entry.options_expanded;
        return;
    }
    if !mod_entry.options_expanded {
        return;
    }

    ui.indent("install_mod_options", |ui| {
        ui.spacing_mut().item_spacing.y = 6.0;
        let repack_controls_enabled = !mod_entry.is_dir;
        ui.add_enabled(
            repack_controls_enabled,
            Checkbox::new(&mut mod_entry.repak, "To repak"),
        );
        let porter_enabled = mod_entry.is_dir || mod_entry.repak;
        ui.add_enabled(
            porter_enabled,
            Checkbox::new(&mut mod_entry.kawaii_porter, "Convert KawaiiPhysics"),
        );

        if porter_enabled && mod_entry.kawaii_porter {
            let advanced_label = if mod_entry.kawaii_advanced_expanded {
                "▼ Advanced KawaiiPhysics"
            } else {
                "▶ Advanced KawaiiPhysics"
            };
            let advanced_changed = ui
                .add(egui::Button::new(advanced_label).frame(false))
                .clicked();
            if advanced_changed {
                mod_entry.kawaii_advanced_expanded = !mod_entry.kawaii_advanced_expanded;
            } else if mod_entry.kawaii_advanced_expanded {
                ui.indent("kawaii_advanced_options", |ui| {
                    render_kawaii_advanced_options(ui, &mut mod_entry.kawaii_options);
                });
            }
        }

        ui.add_enabled(
            porter_enabled,
            Checkbox::new(
                &mut mod_entry.default_hidden_material_patch,
                "Patch hidden mats",
            ),
        );
        if mod_entry.iostore && !mod_entry.is_dir {
            let mut experimental = mod_entry.experimental_fixes
                && mod_entry.repak
                && mod_entry.default_hidden_material_patch;
            ui.checkbox(&mut experimental, "Try experimental fixes")
                .on_hover_text(
                    "Enable To repak and Patch hidden mats for this mod, then try to repair \
                     mesh slots, broken material links and moved textures.",
                );
            mod_entry.set_experimental_fixes(experimental);
        }
        // The game no longer loads obfuscated/encrypted/stripped mods, so these
        // options are permanently disabled and forced off.
        mod_entry.obfuscated = false;
        mod_entry.encrypted = false;
        mod_entry.strip_audio = false;
        const DISABLED_HINT: &str =
            "Disabled: the game no longer loads encrypted, obfuscated or stripped mods.";
        ui.add_enabled(false, Checkbox::new(&mut mod_entry.obfuscated, "Obfuscate"))
            .on_disabled_hover_text(DISABLED_HINT);
        ui.add_enabled(false, Checkbox::new(&mut mod_entry.encrypted, "Encrypt"))
            .on_disabled_hover_text(DISABLED_HINT);
        ui.add_enabled(
            false,
            Checkbox::new(&mut mod_entry.strip_audio, "Strip audio mod"),
        )
        .on_disabled_hover_text(DISABLED_HINT);
        let unnamed = mod_entry
            .reader
            .as_ref()
            .map_or(0, |reader| reader.unresolved_path_hashes().len());
        if unnamed > 0 {
            ui.colored_label(
                egui::Color32::YELLOW,
                format!(
                    "{unnamed} stripped entries could not be named from the game files; \
                     this pak will be installed as-is."
                ),
            );
        }

        ui.add_enabled(
            porter_enabled,
            TextEdit::singleline(&mut mod_entry.mount_point)
                .hint_text("Enter mount point...")
                .desired_width(300.0),
        );
        ui.add_enabled(
            porter_enabled,
            TextEdit::singleline(&mut mod_entry.path_hash_seed)
                .hint_text("Enter path hash seed...")
                .desired_width(300.0),
        );
        ui.add_enabled_ui(porter_enabled, |ui| {
            ComboBox::new("comp_level", "Compression")
                .width(180.0)
                .selected_text(format!("{:?}", mod_entry.compression))
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut mod_entry.compression, Compression::Zlib, "Zlib");
                    ui.selectable_value(&mut mod_entry.compression, Compression::Gzip, "Gzip");
                    ui.selectable_value(&mut mod_entry.compression, Compression::Oodle, "Oodle");
                    ui.selectable_value(&mut mod_entry.compression, Compression::Zstd, "Zstd");
                    ui.selectable_value(&mut mod_entry.compression, Compression::LZ4, "LZ4");
                });
        });
    });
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
    pub options_expanded: bool,
    pub kawaii_advanced_expanded: bool,
    pub default_hidden_material_patch: bool,
    pub experimental_fixes: bool,
    pub is_dir: bool,
    pub editing: bool,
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
            options_expanded: false,
            kawaii_advanced_expanded: false,
            default_hidden_material_patch: true,
            experimental_fixes: false,
            is_dir: false,
            editing: false,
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
    mod_directory: PathBuf,
    state: InstallState,
    total_units: usize,
    progress: Arc<AtomicI32>,
    stop_thread: Arc<AtomicBool>,
    chunkdir: Option<PathBuf>,
    kawaii_physics_usmap: Option<PathBuf>,
    show_terminal_progress: bool,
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
            total_units: 0,
            progress: Arc::new(AtomicI32::new(0)),
            stop_thread: Arc::new(AtomicBool::new(false)),
            chunkdir,
            kawaii_physics_usmap,
            show_terminal_progress: false,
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
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size([1000.0, 500.0])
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
                    if self.is_installing() {
                        self.request_stop();
                        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                    } else {
                        *show_callback = false;
                        return;
                    }
                }

                setup_custom_style(ctx, pink_theme);
                egui::TopBottomPanel::bottom("install_mod_bottom_panel")
                    .min_height(50.0)
                    .show(ctx, |ui| {
                        ui.horizontal(|ui| match &self.state {
                            InstallState::Ready => {
                                let can_install =
                                    self.mods.iter().any(|mod_entry| mod_entry.enabled);
                                let install_button = egui::Button::new("Install mods")
                                    .fill(ui.visuals().selection.bg_fill);
                                let install = ui.add_enabled(can_install, install_button);
                                if ui.button("Cancel").clicked() {
                                    *show_callback = false;
                                } else if install.clicked() {
                                    self.start_install(ctx);
                                }
                            }
                            InstallState::Running(_) => {
                                let stopping = self.stop_thread.load(SeqCst);
                                if ui
                                    .add_enabled(
                                        !stopping,
                                        egui::Button::new("Stop after current mod"),
                                    )
                                    .clicked()
                                {
                                    self.request_stop();
                                }
                                if self.stop_thread.load(SeqCst) {
                                    ui.label("Stopping after the current mod…");
                                }
                            }
                            InstallState::Finished(_) => {
                                if ui.button("Close").clicked() {
                                    *show_callback = false;
                                }
                            }
                        });

                        if self.is_installing() {
                            let completed_units =
                                (self.progress.load(SeqCst).max(0) as usize).min(self.total_units);
                            let fraction = completed_units as f32 / self.total_units as f32;
                            ui.add(
                                egui::ProgressBar::new(fraction)
                                    .text("Installing mods…")
                                    .animate(true),
                            );
                        }
                    });

                egui::CentralPanel::default().show(ctx, |ui| match &self.state {
                    InstallState::Finished(Ok(results)) => {
                        install_results_ui(ui, results);
                    }
                    InstallState::Finished(Err(())) => {
                        ui.heading("Install interrupted");
                        ui.label("The install stopped unexpectedly. Check the mod folder before trying again.");
                    }
                    _ => {
                        ui.label("Mods to install");
                        ui.separator();
                        let editable = !self.is_installing();
                        ui.add_enabled_ui(editable, |ui| self.table_ui(ui));
                    }
                });
            },
        );
    }

    fn table_ui(&mut self, ui: &mut egui::Ui) {
        let available_height = ui.available_height();

        let table = TableBuilder::new(ui)
            .striped(true)
            .resizable(true)
            .auto_shrink([false, false])
            .cell_layout(egui::Layout::top_down(egui::Align::LEFT))
            .column(Column::exact(70.0))
            .column(Column::exact(44.0))
            .column(Column::remainder().at_least(220.0).clip(true)) // mod name
            .column(Column::initial(110.0).at_least(90.0)) // Character
            .column(Column::initial(90.0).at_least(75.0)) // type
            .column(Column::initial(460.0).at_least(420.0)) // options
            .min_scrolled_height(0.0)
            .max_scroll_height(available_height);

        table
            .header(20., |mut header| {
                header.col(|ui| {
                    ui.label("Enabled");
                });

                header.col(|ui| {
                    ui.label("Row");
                });

                header.col(|ui| {
                    ui.label("Name");
                });

                header.col(|ui| {
                    ui.label("Category");
                });

                header.col(|ui| {
                    ui.label("Mod type");
                });
                header.col(|ui| {
                    ui.label("Options");
                });
            })
            .body(|mut body| {
                for (rowidx, mods) in self.mods.iter_mut().enumerate() {
                    let row_height = install_mod_row_height(mods);
                    body.row(row_height, |mut row| {
                        row.col(|ui| {
                            ui.add(Checkbox::new(&mut mods.enabled, ""));
                        });

                        row.col(|ui| {
                            ui.add(Label::new(format!("{})", rowidx + 1)).halign(Align::RIGHT));
                        });
                        // name field
                        row.col(|ui| {
                            ui.horizontal(|ui| {
                                if mods.editing {
                                    ui.set_width(ui.available_width() * 0.8); // padding for edit
                                    let text_edit = ui.add(
                                        egui::TextEdit::singleline(&mut mods.mod_name)
                                            .clip_text(true),
                                    );
                                    if text_edit.lost_focus()
                                        || ui.input(|i| i.key_pressed(egui::Key::Enter))
                                    {
                                        mods.editing = false;
                                    }
                                } else {
                                    ui.add(
                                        Label::new(&mods.mod_name).halign(Align::LEFT).truncate(),
                                    );
                                }
                                // align button right
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if ui.button(if mods.editing { "✔" } else { "✏" }).clicked()
                                        {
                                            mods.editing = !mods.editing;
                                        }
                                    },
                                );
                            });
                        });
                        row.col(|ui| {
                            ui.label(&mods.mod_type);
                        });
                        row.col(|ui| {
                            let label = if mods.is_dir {
                                "Directory"
                            } else if mods.iostore {
                                "Iostore"
                            } else {
                                "Pakfile"
                            };
                            ui.label(label);
                        });
                        row.col(|ui| {
                            let options_id = mods.mod_path.clone();
                            ui.push_id(options_id, |ui| {
                                render_install_mod_options(ui, mods);
                            });
                        });
                    })
                }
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
                    editing: false,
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
        egui, install_mod_row_height, install_results_ui, is_unsupported_companion_entry,
        InstallOutcome, InstallResult, InstallableMod, KawaiiPhysicsAdvancedOptions,
    };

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
    fn expanded_install_options_reserve_their_table_height() {
        let mut mod_entry = InstallableMod::default();
        let collapsed = install_mod_row_height(&mod_entry);
        mod_entry.options_expanded = true;
        mod_entry.is_dir = true;
        let options = install_mod_row_height(&mod_entry);
        mod_entry.kawaii_advanced_expanded = true;
        let advanced = install_mod_row_height(&mod_entry);

        assert!(options > collapsed);
        assert!(advanced > options);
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
