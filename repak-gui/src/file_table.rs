use crate::conflicts::{asset_key, asset_type};
use crate::utoc_utils::read_utoc;
use eframe::egui;
use eframe::egui::OutputCommand::CopyText;
use eframe::egui::{Color32, RichText, Stroke};
use egui_extras::{Column, TableBuilder};
use repak::PakReader;
use rfd::FileDialog;
use sha2::Digest;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use tracing::{info, instrument};

const ROW_HEIGHT: f32 = 30.0;
const ARROW_SLOT: f32 = 18.0;
const ASSET_TYPE_WIDTH: f32 = 150.0;
const CONFLICTS_WIDTH: f32 = 230.0;

pub(crate) fn icon<'a>(source: egui::ImageSource<'a>, color: Color32) -> egui::Image<'a> {
    egui::Image::new(source)
        .fit_to_exact_size(egui::vec2(16.0, 16.0))
        .tint(color)
}

/// Amber used for conflicts this mod wins; red (the accent) marks conflicts it loses.
pub(crate) fn conflict_win_color(dark_mode: bool) -> Color32 {
    if dark_mode {
        Color32::from_rgb(232, 186, 92)
    } else {
        Color32::from_rgb(150, 92, 8)
    }
}

pub struct FileTable {
    file_contents: Vec<FileEntry>,
    views: Vec<EntryView>,
    selection: Option<usize>,
    showing_utoc: bool,
    search_query: String,
    root: Vec<String>,
    folders: Vec<Folder>,
    collapsed: HashSet<usize>,
    conflicts: HashMap<String, AssetConflictInfo>,
}

struct Folder {
    /// Path relative to the shared root; empty for files that sit directly in it.
    rel: String,
    entries: Vec<usize>,
}

#[derive(Clone, Copy)]
enum TableRow {
    Folder(usize),
    File { entry: usize, nested: bool, last: bool },
}

#[derive(Clone, Debug)]
pub(crate) struct FileEntry {
    /// This is the path of the internal file mounting path
    pub(crate) file_path: String,
    pub(crate) pak_path: PathBuf,
    // entry: Entry,
    pub(crate) pak_reader: PakReader,
    pub(crate) compressed: String,
    pub(crate) uncompressed: String,
    pub(crate) offset: String,
    pub(crate) bulkdata: Option<usize>,
    pub(crate) package_data: Option<usize>,
}

struct EntryView {
    name: String,
    key: String,
    asset_type: &'static str,
}

/// How one asset of the shown mod collides with other enabled mods.
#[derive(Clone)]
pub(crate) struct AssetConflictInfo {
    pub(crate) wins: bool,
    pub(crate) winner: String,
    /// Other mods containing the asset, highest load priority first.
    pub(crate) others: Vec<String>,
}

impl FileTable {
    pub fn new(pak_reader: &PakReader, pak_path: &Path) -> Self {
        // If the utoc exists, use the utoc
        let utoc_path = pak_path.with_extension("utoc");
        let showing_utoc = utoc_path.exists();

        let file_contents = if showing_utoc {
            read_utoc(&utoc_path, pak_reader, pak_path)
        } else {
            pak_reader
                .files()
                .iter()
                .map(|entry| {
                    let entry_pak = pak_reader.get_file_entry(entry).unwrap();
                    FileEntry {
                        file_path: entry.clone(),
                        pak_path: PathBuf::from(pak_path),
                        pak_reader: pak_reader.clone(),
                        compressed: entry_pak.compressed.to_string(),
                        uncompressed: entry_pak.uncompressed.to_string(),
                        offset: format!("{:#x}", entry_pak.offset),
                        bulkdata: None,
                        package_data: None,
                    }
                })
                .collect::<Vec<_>>()
        };

        Self::from_entries(file_contents, showing_utoc)
    }

    fn from_entries(file_contents: Vec<FileEntry>, showing_utoc: bool) -> Self {
        let (root, folders) = build_tree(&file_contents);
        let views = file_contents
            .iter()
            .map(|entry| EntryView {
                name: entry
                    .file_path
                    .rsplit(['/', '\\'])
                    .next()
                    .unwrap_or(&entry.file_path)
                    .to_string(),
                key: asset_key(&entry.file_path),
                asset_type: asset_type(&entry.file_path),
            })
            .collect();
        Self {
            file_contents,
            views,
            selection: None,
            showing_utoc,
            search_query: String::new(),
            root,
            folders,
            collapsed: HashSet::new(),
            conflicts: HashMap::new(),
        }
    }

    pub fn asset_keys(&self) -> Vec<String> {
        let mut keys = self
            .views
            .iter()
            .map(|view| view.key.clone())
            .collect::<Vec<_>>();
        keys.sort_unstable();
        keys.dedup();
        keys
    }

    pub fn set_conflicts(&mut self, conflicts: HashMap<String, AssetConflictInfo>) {
        self.conflicts = conflicts;
    }

    fn visible_rows(&self, query: &str) -> Vec<TableRow> {
        let mut rows = Vec::new();
        for (folder_idx, folder) in self.folders.iter().enumerate() {
            let entries = folder
                .entries
                .iter()
                .copied()
                .filter(|idx| {
                    query.is_empty()
                        || self.file_contents[*idx]
                            .file_path
                            .to_lowercase()
                            .contains(query)
                })
                .collect::<Vec<_>>();
            if entries.is_empty() {
                continue;
            }
            let nested = !folder.rel.is_empty();
            if nested {
                rows.push(TableRow::Folder(folder_idx));
                if query.is_empty() && self.collapsed.contains(&folder_idx) {
                    continue;
                }
            }
            let count = entries.len();
            rows.extend(
                entries
                    .into_iter()
                    .enumerate()
                    .map(|(pos, entry)| TableRow::File {
                        entry,
                        nested,
                        last: pos + 1 == count,
                    }),
            );
        }
        rows
    }

    fn show_toolbar(&mut self, ui: &mut egui::Ui) {
        let weak = ui.visuals().weak_text_color();
        let text = ui.visuals().text_color();
        let search_width = (ui.available_width() * 0.36).clamp(160.0, 300.0);
        ui.horizontal(|ui| {
            ui.set_min_height(34.0);
            ui.add(icon(egui::include_image!("../icons/folder.svg"), weak));
            let crumb_width = (ui.available_width() - search_width - 48.0).max(80.0);
            let root_path = format!("/{}", self.root.join("/"));
            ui.allocate_ui_with_layout(
                egui::vec2(crumb_width, 24.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    if self.root.is_empty() {
                        ui.label(RichText::new("/").color(text));
                    }
                    for (idx, crumb) in self.root.iter().enumerate() {
                        if idx > 0 {
                            ui.label(RichText::new("/").color(weak));
                        }
                        ui.add(
                            egui::Label::new(RichText::new(crumb).color(text))
                                .selectable(false)
                                .truncate(),
                        );
                    }
                    let copy = egui::Button::image(icon(
                        egui::include_image!("../icons/copy.svg"),
                        weak,
                    ))
                    .frame(false);
                    if ui
                        .add(copy)
                        .on_hover_text(format!("Copy folder path\n{root_path}"))
                        .clicked()
                    {
                        ui.ctx().copy_text(root_path.clone());
                    }
                },
            );
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                search_field(ui, &mut self.search_query, "Find file", search_width);
            });
        });
    }

    pub fn table_ui(&mut self, ui: &mut egui::Ui, accent: Color32) {
        self.show_toolbar(ui);
        ui.add_space(6.0);

        let query = self.search_query.trim().to_lowercase();
        let rows = self.visible_rows(&query);
        if rows.is_empty() {
            ui.add_space(24.0);
            ui.vertical_centered(|ui| {
                ui.weak(if query.is_empty() {
                    "This mod has no files"
                } else {
                    "No files match your search"
                });
            });
            return;
        }

        let text_size = body_size(ui);
        let line_color = ui.visuals().widgets.noninteractive.bg_stroke.color;
        let weak = ui.visuals().weak_text_color();
        let wins_color = conflict_win_color(ui.visuals().dark_mode);
        let mut toggle_folder = None;
        let mut clicked_file = None;
        let available_height = ui.available_height();
        let showing_utoc = self.showing_utoc;

        TableBuilder::new(ui)
            .striped(false)
            .sense(egui::Sense::click())
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(Column::remainder().at_least(160.0).clip(true))
            .column(Column::exact(ASSET_TYPE_WIDTH).clip(true))
            .column(Column::exact(CONFLICTS_WIDTH).clip(true))
            .min_scrolled_height(0.0)
            .max_scroll_height(available_height)
            .header(30.0, |mut header| {
                for title in ["Name", "Asset type", "Conflicts"] {
                    header.col(|ui| {
                        ui.add(egui::Label::new(RichText::new(title).color(weak)).selectable(false));
                    });
                }
            })
            .body(|body| {
                body.rows(ROW_HEIGHT, rows.len(), |mut row| match rows[row.index()] {
                    TableRow::Folder(folder_idx) => {
                        let folder = &self.folders[folder_idx];
                        let open = !query.is_empty() || !self.collapsed.contains(&folder_idx);
                        row.col(|ui| {
                            let rect = ui.max_rect();
                            let arrow_rect = egui::Rect::from_center_size(
                                egui::pos2(rect.left() + ARROW_SLOT / 2.0, rect.center().y),
                                egui::Vec2::splat(16.0),
                            );
                            icon(egui::include_image!("../icons/chevron-right.svg"), weak)
                                .rotate(
                                    if open { std::f32::consts::FRAC_PI_2 } else { 0.0 },
                                    egui::Vec2::splat(0.5),
                                )
                                .paint_at(ui, arrow_rect);
                            ui.add_space(ARROW_SLOT + 6.0);
                            ui.add(icon(egui::include_image!("../icons/folder.svg"), weak));
                            ui.add(
                                egui::Label::new(RichText::new(&folder.rel).strong())
                                    .selectable(false)
                                    .truncate(),
                            );
                        });
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("{} files", folder.entries.len()))
                                        .color(weak),
                                )
                                .selectable(false),
                            );
                        });
                        row.col(|ui| {
                            let conflicts = folder
                                .entries
                                .iter()
                                .filter(|idx| self.conflicts.contains_key(&self.views[**idx].key))
                                .count();
                            if conflicts > 0 {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("{conflicts} with conflicts"))
                                            .color(weak),
                                    )
                                    .selectable(false),
                                );
                            }
                        });
                        if row.response().clicked() {
                            toggle_folder = Some(folder_idx);
                        }
                    }
                    TableRow::File {
                        entry: entry_idx,
                        nested,
                        last,
                    } => {
                        let view = &self.views[entry_idx];
                        row.set_selected(self.selection == Some(entry_idx));
                        row.col(|ui| {
                            if nested {
                                let rect = ui.max_rect();
                                let x = rect.left() + ARROW_SLOT / 2.0;
                                let bottom = if last { rect.center().y } else { rect.bottom() };
                                let stroke = Stroke::new(1.0_f32, line_color);
                                ui.painter()
                                    .line_segment([egui::pos2(x, rect.top()), egui::pos2(x, bottom)], stroke);
                                ui.painter().line_segment(
                                    [
                                        egui::pos2(x, rect.center().y),
                                        egui::pos2(x + 14.0, rect.center().y),
                                    ],
                                    stroke,
                                );
                                ui.add_space(ARROW_SLOT + 18.0);
                            }
                            ui.add(icon(egui::include_image!("../icons/file.svg"), weak));
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&view.name).monospace().size(text_size),
                                )
                                .selectable(false)
                                .truncate(),
                            )
                            .on_hover_text(entry_hover_text(
                                &self.file_contents[entry_idx],
                                showing_utoc,
                            ));
                        });
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(RichText::new(view.asset_type).color(weak))
                                    .selectable(false)
                                    .truncate(),
                            );
                        });
                        row.col(|ui| match self.conflicts.get(&view.key) {
                            Some(info) => conflict_cell(ui, info, accent, wins_color),
                            None => {
                                ui.add(
                                    egui::Label::new(RichText::new("—").color(weak))
                                        .selectable(false),
                                )
                                .on_hover_text("No other enabled mod changes this asset");
                            }
                        });

                        let entry = &self.file_contents[entry_idx];
                        let response = row.response();
                        if response.clicked() {
                            clicked_file = Some(entry_idx);
                        }
                        response.context_menu(|ui| show_ctx_menu(ui, entry, showing_utoc));
                    }
                });
            });

        if let Some(folder_idx) = toggle_folder {
            if !self.collapsed.remove(&folder_idx) {
                self.collapsed.insert(folder_idx);
            }
        }
        if let Some(entry_idx) = clicked_file {
            self.selection = Some(entry_idx);
        }
    }
}

pub(crate) const LOAD_ORDER_NOTE: &str = "Mods ending in _P load after plain paks. Among those, \
the name that sorts last alphabetically wins.";

/// Structured hover card for asset conflicts. Popups do not inherit the panels' text
/// color override, so every color here is explicit.
pub(crate) fn conflict_tooltip_ui(
    ui: &mut egui::Ui,
    headline: &str,
    headline_color: Color32,
    detail: Option<&str>,
    mods: &[(String, bool)],
) {
    let strong = ui.visuals().strong_text_color();
    let weak = ui.visuals().weak_text_color();
    ui.set_max_width(340.0);
    ui.spacing_mut().item_spacing.y = 6.0;
    ui.horizontal(|ui| {
        ui.add(icon(egui::include_image!("../icons/warning.svg"), headline_color));
        ui.label(RichText::new(headline).strong().color(headline_color));
    });
    if let Some(detail) = detail {
        ui.label(RichText::new(detail).color(strong));
    }
    ui.add_space(2.0);
    ui.label(RichText::new("ALSO CHANGED BY").small().color(weak));
    for (name, used_in_game) in mods {
        ui.horizontal(|ui| {
            ui.label(RichText::new(format!("• {name}")).color(strong));
            if *used_in_game {
                chip(ui, "used in game", headline_color, Color32::TRANSPARENT, headline_color);
            }
        });
    }
    ui.separator();
    ui.label(RichText::new(LOAD_ORDER_NOTE).small().color(weak));
}

pub(crate) fn chip(
    ui: &mut egui::Ui,
    text: &str,
    text_color: Color32,
    fill: Color32,
    stroke: Color32,
) -> egui::Response {
    let size = (body_size(ui) - 2.0).max(10.0);
    egui::Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1.0_f32, stroke))
        .corner_radius(3)
        .inner_margin(egui::Margin::symmetric(5, 1))
        .show(ui, |ui| {
            ui.add(
                egui::Label::new(RichText::new(text).size(size).color(text_color))
                    .selectable(false),
            );
        })
        .response
}

pub(crate) fn body_size(ui: &egui::Ui) -> f32 {
    egui::TextStyle::Body.resolve(ui.style()).size
}

pub(crate) const CONTROL_HEIGHT: f32 = 34.0;

/// Outlined search box with a leading magnifier, `CONTROL_HEIGHT` tall so it lines up
/// with the icon buttons beside it.
pub(crate) fn search_field(ui: &mut egui::Ui, query: &mut String, hint: &str, width: f32) -> egui::Response {
    let weak = ui.visuals().weak_text_color();
    egui::Frame::NONE
        .stroke(ui.visuals().widgets.inactive.bg_stroke)
        .fill(ui.visuals().extreme_bg_color)
        .corner_radius(5)
        .inner_margin(egui::Margin::symmetric(8, 0))
        .show(ui, |ui| {
            // Margins plus the 1px stroke, which egui counts in the frame size.
            let inner = egui::vec2((width - 18.0).max(0.0), CONTROL_HEIGHT - 2.0);
            ui.allocate_ui_with_layout(inner, egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.set_min_size(inner);
                ui.add(icon(egui::include_image!("../icons/search.svg"), weak));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if !query.is_empty()
                        && ui
                            .add(egui::Button::new(RichText::new("✖").color(weak)).frame(false))
                            .on_hover_text("Clear")
                            .clicked()
                    {
                        query.clear();
                    }
                    ui.add(
                        egui::TextEdit::singleline(query)
                            .hint_text(hint)
                            .frame(false)
                            .desired_width(ui.available_width()),
                    )
                })
                .inner
            })
            .inner
        })
        .inner
}

fn conflict_cell(ui: &mut egui::Ui, info: &AssetConflictInfo, accent: Color32, wins_color: Color32) {
    let (text, color, headline, detail) = if info.wins {
        let count = info.others.len();
        let plural = if count == 1 { "" } else { "s" };
        (
            format!("Overrides {count} mod{plural}"),
            wins_color,
            "This mod's version is used",
            "It loads after every other mod that changes this asset.",
        )
    } else {
        (
            format!("Lost to {}", info.winner),
            accent,
            "Overridden in game",
            "Another mod loads later, so this mod's version of the asset is ignored.",
        )
    };
    let mods = info
        .others
        .iter()
        .map(|name| (name.clone(), !info.wins && *name == info.winner))
        .collect::<Vec<_>>();

    ui.add(icon(egui::include_image!("../icons/warning.svg"), color));
    ui.add(
        egui::Label::new(RichText::new(text).color(color))
            .selectable(false)
            .truncate(),
    )
    .on_hover_ui(|ui| conflict_tooltip_ui(ui, headline, color, Some(detail), &mods));
}

fn entry_hover_text(entry: &FileEntry, is_utoc: bool) -> String {
    if is_utoc {
        format!(
            "{}\nBulk data chunks: {}\nPackage data chunks: {}",
            entry.file_path,
            entry.bulkdata.unwrap_or(0),
            entry.package_data.unwrap_or(0)
        )
    } else {
        format!(
            "{}\nOffset: {}\nCompressed: {} bytes\nUncompressed: {} bytes",
            entry.file_path, entry.offset, entry.compressed, entry.uncompressed
        )
    }
}

/// Groups entries by folder below the deepest folder all of them share.
fn build_tree(entries: &[FileEntry]) -> (Vec<String>, Vec<Folder>) {
    let dirs = entries
        .iter()
        .map(|entry| {
            let mut parts = entry
                .file_path
                .split(['/', '\\'])
                .filter(|part| !part.is_empty() && *part != "..")
                .collect::<Vec<_>>();
            parts.pop();
            parts
        })
        .collect::<Vec<_>>();

    let mut root = dirs.first().cloned().unwrap_or_default();
    for dir in &dirs {
        let shared = root
            .iter()
            .zip(dir.iter())
            .take_while(|(a, b)| a == b)
            .count();
        root.truncate(shared);
    }

    let mut grouped: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (idx, dir) in dirs.iter().enumerate() {
        grouped
            .entry(dir[root.len()..].join("/"))
            .or_default()
            .push(idx);
    }
    let folders = grouped
        .into_iter()
        .map(|(rel, mut indices)| {
            indices.sort_by_cached_key(|idx| entries[*idx].file_path.to_lowercase());
            Folder {
                rel,
                entries: indices,
            }
        })
        .collect();
    (root.into_iter().map(str::to_string).collect(), folders)
}

#[cfg(test)]
mod tests {
    use super::{AssetConflictInfo, FileEntry, FileTable};
    use eframe::egui;
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn table(paths: &[&str]) -> FileTable {
        let pak = repak::PakBuilder::new()
            .writer(
                std::io::Cursor::new(Vec::new()),
                repak::Version::V11,
                "../../../".to_string(),
                None,
            )
            .write_index()
            .unwrap()
            .into_inner();
        let reader = repak::PakBuilder::new()
            .reader(&mut std::io::Cursor::new(pak))
            .unwrap();
        let entries = paths
            .iter()
            .map(|path| FileEntry {
                file_path: path.to_string(),
                pak_path: PathBuf::new(),
                pak_reader: reader.clone(),
                compressed: String::new(),
                uncompressed: String::new(),
                offset: String::new(),
                bulkdata: Some(0),
                package_data: Some(1),
            })
            .collect();
        FileTable::from_entries(entries, true)
    }

    fn texts(table: &mut FileTable, width: f32) -> Vec<(String, egui::Pos2)> {
        let ctx = egui::Context::default();
        egui_extras::install_image_loaders(&ctx);
        let input = || egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(width, 600.0),
            )),
            ..Default::default()
        };
        let mut paint = |ctx: &egui::Context| {
            egui::CentralPanel::default().show(ctx, |ui| {
                table.table_ui(ui, egui::Color32::RED);
            });
        };
        let _ = ctx.run(input(), &mut paint);
        ctx.run(input(), paint)
            .shapes
            .into_iter()
            .filter_map(|shape| match shape.shape {
                egui::Shape::Text(text) => Some((text.galley.text().to_string(), text.pos)),
                _ => None,
            })
            .collect()
    }

    const PATHS: [&str; 4] = [
        "/Game/Marvel/Characters/1038/1038304/Meshes/SK_1038_1038304",
        "/Game/Marvel/Characters/1038/1038304/Materials/MI_1038304_Eyes_01_Inst",
        "/Game/Marvel/Characters/1038/1038304/Textures/T_1038304_Body_D",
        "/Game/Marvel/Characters/1038/1038304/Textures/T_1038304_Body_S",
    ];

    #[test]
    fn groups_files_below_the_shared_root() {
        let table = table(&PATHS);
        assert_eq!(
            table.root,
            ["Game", "Marvel", "Characters", "1038", "1038304"]
        );
        let folders = table.folders.iter().map(|f| f.rel.as_str()).collect::<Vec<_>>();
        assert_eq!(folders, ["Materials", "Meshes", "Textures"]);
    }

    #[test]
    fn shows_asset_types_and_conflicts_instead_of_chunk_counts() {
        let mut table = table(&PATHS);
        table.set_conflicts(HashMap::from([(
            crate::conflicts::asset_key(PATHS[0]),
            AssetConflictInfo {
                wins: false,
                winner: "Other Mod".into(),
                others: vec!["Other Mod".into()],
            },
        )]));
        let texts = texts(&mut table, 1_000.0);
        let has = |label: &str| texts.iter().any(|(text, _)| text == label);
        for label in [
            "Asset type",
            "Conflicts",
            "Skeletal Mesh",
            "Material Instance",
            "Texture",
            "Lost to Other Mod",
            "Textures",
        ] {
            assert!(has(label), "missing {label}");
        }
        assert!(!has("Bulk data") && !has("Package data"));
    }

    #[test]
    fn collapsed_folders_hide_their_files() {
        let mut table = table(&PATHS);
        table.collapsed.insert(2);
        let texts = texts(&mut table, 1_000.0);
        assert!(!texts.iter().any(|(text, _)| text == "T_1038304_Body_D"));
        assert!(texts.iter().any(|(text, _)| text == "SK_1038_1038304"));
    }
}

#[instrument(skip(ui, entry), fields(file_path = %entry.file_path, is_utoc))]
fn show_ctx_menu(ui: &mut egui::Ui, entry: &FileEntry, is_utoc: bool) {
    if ui.button("Extract").clicked() {
        if is_utoc {
            let name = PathBuf::from(&entry.file_path)
                .file_name()
                .unwrap()
                .to_string_lossy()
                .to_string();
            let dialog = FileDialog::new().set_file_name(name).save_file();

            if let Some(path) = dialog {
                let root = path.file_stem().unwrap().to_str().unwrap();
                let result_path = path.parent().unwrap().join(root);
                info!(?result_path, "Creating extraction directory");

                let _ = std::fs::create_dir(&result_path)
                    .expect("Failed to create extraction directory");

                let action: retoc::ActionUnpack = retoc::ActionUnpack {
                    utoc: PathBuf::from(&entry.file_path),
                    output: result_path,
                    verbose: true,
                };

                let mut config = retoc::Config {
                    container_header_version_override: None,
                    ..Default::default()
                };

                let aes_toc = retoc::AesKey::from_str(
                    "0C263D8C22DCB085894899C3A3796383E9BF9DE0CBFB08C9BF2DEF2E84F29D74",
                )
                .unwrap();

                config
                    .aes_keys
                    .insert(retoc::FGuid::default(), aes_toc.clone());
                let config = std::sync::Arc::new(config);

                retoc::action_unpack(action, config).expect("Failed to extract");
            }
            ui.label("This is a utoc file, you can't extract files from it.");
            ui.close_menu();
        }

        let name = PathBuf::from(&entry.file_path)
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let dialog = FileDialog::new().set_file_name(name).save_file();
        if let Some(path) = dialog {
            let pak_reader = &entry.pak_reader;
            let mut reader =
                BufReader::new(File::open(&entry.pak_path).expect("Failed to open pak file"));

            let buffer = pak_reader
                .get(entry.file_path.as_str(), &mut reader)
                .expect("Failed to read file");

            let mut file = File::create(path).expect("Failed to create file");
            file.write_all(&buffer).expect("Failed to write file");
            ui.close_menu();
        }
    }

    if ui.button("Copy Path").clicked() {
        ui.output_mut(|o| o.commands = vec![CopyText(entry.file_path.clone())]);
        ui.close_menu();
    }
    if !is_utoc {
        if ui.button("Copy Offset").clicked() {
            ui.output_mut(|o| o.commands = vec![CopyText(entry.offset.clone().to_string())]);
            ui.close_menu();
        }
    }

    let mut hasher = sha2::Sha256::new();
    entry
        .pak_reader
        .read_file(
            entry.file_path.as_str(),
            &mut BufReader::new(File::open(&entry.pak_path).expect("Failed to open pak file")),
            &mut hasher,
        )
        .expect("Failed to read file");

    if ui
        .button("View Hash (Click to copy)")
        .on_hover_text(RichText::new(format!(
            "SHA256 hash: {}",
            hex::encode(hasher.clone().finalize())
        )))
        .clicked()
    {
        ui.output_mut(|o| o.commands = vec![CopyText(hex::encode(hasher.finalize()))]);
    }
}
