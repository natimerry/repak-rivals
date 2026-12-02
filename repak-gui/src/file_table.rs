use crate::utoc_utils::read_utoc;
use eframe::egui;
use eframe::egui::OutputCommand::CopyText;
use eframe::egui::RichText;
use egui_extras::{Column, TableBuilder};
use repak::PakReader;
use rfd::FileDialog;
use sha2::Digest;
use std::fs::File;
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::str::FromStr;
use tracing::{info, instrument};

const MIN_PATH_WIDTH: f32 = 144.0;
const PAK_METADATA_WIDTH: f32 = 96.0;
const IOSTORE_METADATA_WIDTH: f32 = 112.0;

fn file_path_column_width(table_width: f32, showing_utoc: bool, column_spacing: f32) -> f32 {
    let reserved_width = if showing_utoc {
        2.0 * (IOSTORE_METADATA_WIDTH + column_spacing)
    } else {
        3.0 * (PAK_METADATA_WIDTH + column_spacing)
    };
    (table_width - reserved_width).max(MIN_PATH_WIDTH)
}

pub struct FileTable {
    striped: bool,
    resizable: bool,
    clickable: bool,
    // scroll_to_row_slider: usize,
    // scroll_to_row: Option<usize>,
    file_contents: Vec<FileEntry>,
    selection: usize,
    showing_utoc: bool,
    search_query: String,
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
impl Default for FileTable {
    fn default() -> Self {
        Self {
            striped: true,
            resizable: true,
            clickable: true,
            file_contents: vec![],
            selection: usize::MAX,
            showing_utoc: false,
            search_query: String::new(),
        }
    }
}

impl FileTable {
    pub fn new(pak_reader: &PakReader, pak_path: &Path) -> Self {
        // If the utoc exists, use the utoc

        let mut utoc_path = pak_path.to_path_buf();
        utoc_path.set_extension("utoc");

        let file_entries = {
            if utoc_path.exists() {
                read_utoc(&utoc_path, pak_reader, pak_path)
            } else {
                let entries = pak_reader.files().to_vec();

                entries
                    .iter()
                    .map(|entry| {
                        let entry_pak = pak_reader.get_file_entry(entry).unwrap();
                        FileEntry {
                            file_path: entry.clone(),
                            pak_path: PathBuf::from(pak_path),
                            pak_reader: pak_reader.clone(),
                            // entry: pak_reader.get_file_entry(entry).unwrap(),
                            compressed: entry_pak.compressed.to_string(),
                            uncompressed: entry_pak.uncompressed.to_string(),
                            offset: format!("{:#x}", entry_pak.offset),
                            bulkdata: None,
                            package_data: None,
                        }
                    })
                    .collect::<Vec<_>>()
            }
        };

        Self {
            file_contents: file_entries,
            showing_utoc: utoc_path.exists(),
            ..Default::default()
        }
    }

    pub fn table_ui(&mut self, ui: &mut egui::Ui, package_title: &str) {
        let table_width = ui.available_width();
        let search_width = (table_width * 0.38).min(320.0);
        let title_width = (table_width - search_width - 80.0).max(0.0);
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(title_width, 0.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(title_width);
                    ui.add(egui::Label::new(RichText::new(package_title).heading()).truncate())
                        .on_hover_text(package_title);
                },
            );
            ui.add(
                egui::TextEdit::singleline(&mut self.search_query)
                    .hint_text("Search package files…")
                    .desired_width(search_width),
            );
            if ui
                .add_enabled(!self.search_query.is_empty(), egui::Button::new("Clear"))
                .clicked()
            {
                self.search_query.clear();
            }
        });
        ui.separator();
        ui.add_space(8.0);

        let search_query = self.search_query.trim().to_lowercase();
        let filtered_indices: Option<Vec<usize>> = if search_query.is_empty() {
            None
        } else {
            Some(
                self.file_contents
                    .iter()
                    .enumerate()
                    .filter(|(_, entry)| entry.file_path.to_lowercase().contains(&search_query))
                    .map(|(idx, _)| idx)
                    .collect(),
            )
        };
        let row_count = filtered_indices
            .as_ref()
            .map(|indices| indices.len())
            .unwrap_or(self.file_contents.len());

        let available_height = ui.available_height();
        let path_width = file_path_column_width(
            table_width - ui.spacing().scroll.allocated_width(),
            self.showing_utoc,
            ui.spacing().item_spacing.x,
        );
        let path_width_id = ui.id().with("file_table_path_width");
        let path_width_changed = ui.data_mut(|data| {
            let previous = data.get_temp::<f32>(path_width_id);
            if previous != Some(path_width) {
                data.insert_temp(path_width_id, path_width);
                return true;
            }
            false
        });
        let metadata_width = if self.showing_utoc {
            IOSTORE_METADATA_WIDTH
        } else {
            PAK_METADATA_WIDTH
        };
        let metadata_column = || {
            Column::remainder()
                .at_least(metadata_width)
                .clip(true)
                .resizable(false)
        };
        let mut table = TableBuilder::new(ui)
            .striped(self.striped)
            .resizable(self.resizable)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .column(
                Column::initial(path_width)
                    .at_least(MIN_PATH_WIDTH)
                    .clip(true)
                    .resizable(true)
                    .at_most(path_width),
            )
            .column(metadata_column())
            .column(metadata_column())
            .min_scrolled_height(0.0)
            .max_scroll_height(available_height);

        if !self.showing_utoc {
            table = table.column(metadata_column());
        }

        if self.clickable {
            table = table.sense(egui::Sense::click());
        }

        // egui remembers a resized column's width. Fit it again when the viewport changes.
        if path_width_changed {
            table.reset();
        }

        table
            .header(20.0, |mut header| {
                header.col(|ui| {
                    ui.label("Path");
                });

                if self.showing_utoc {
                    header.col(|ui| {
                        ui.label("Bulk data").on_hover_text("Bulk data chunks");
                    });

                    header.col(|ui| {
                        ui.label("Package data").on_hover_text("Package data chunks");
                    });
                } else {
                    header.col(|ui| {
                        ui.label("Offset");
                    });

                    header.col(|ui| {
                        ui.label("Compressed");
                    });
                    header.col(|ui| {
                        ui.label("Size").on_hover_text("Uncompressed size");
                    });
                }
                // header.col(|ui| {
                //     ui.label("Compression Slot");
                // });
            })
            .body(|body| {
                body.rows(20.0, row_count, |mut row| {
                    let filtered_row_idx = row.index();
                    let row_idx = filtered_indices
                        .as_ref()
                        .map(|indices| indices[filtered_row_idx])
                        .unwrap_or(filtered_row_idx);

                    let entry = &mut self.file_contents[row_idx];
                    row.set_selected(self.selection == row_idx);
                    row.col(|ui| {
                        let path = ui
                            .add(egui::Label::new(entry.file_path.as_str()).truncate())
                            .on_hover_text(entry.file_path.as_str());
                        if path.clicked() {
                            self.selection = row_idx;
                        };
                    })
                    .1
                    .context_menu(|ui| show_ctx_menu(ui, entry, self.showing_utoc));

                    if self.showing_utoc {
                        row.col(|ui| {
                            ui.label(&entry.bulkdata.unwrap_or(0).to_string());
                        });
                        row.col(|ui| {
                            ui.label(&entry.package_data.unwrap_or(0).to_string());
                        });
                    } else {
                        row.col(|ui| {
                            ui.label(&entry.offset);
                        });
                        row.col(|ui| {
                            ui.label(&entry.compressed);
                        });
                        row.col(|ui| {
                            ui.label(&entry.uncompressed);
                        });
                    }

                    self.toggle_row_selection(row_idx, &row.response());
                });
            });
    }
    fn toggle_row_selection(&mut self, row_index: usize, row_response: &egui::Response) {
        if row_response.clicked() {
            self.selection = row_index;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{FileTable, file_path_column_width};
    use eframe::egui;

    #[test]
    fn narrow_tables_leave_room_for_metadata() {
        let pak_path = file_path_column_width(720.0, false, 8.0);
        let utoc_path = file_path_column_width(720.0, true, 8.0);

        assert!(pak_path <= 420.0, "legacy PAK path column is {pak_path}px");
        assert!(utoc_path <= 500.0, "IoStore path column is {utoc_path}px");
        assert!(utoc_path > pak_path);
    }

    #[test]
    fn file_path_column_recovers_after_narrowing_the_viewport() {
        let ctx = egui::Context::default();
        let mut table = FileTable::default();
        let mut offset_header_position = |width| {
            let input = || egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(width, 540.0),
                )),
                ..Default::default()
            };
            let mut paint = |ctx: &egui::Context| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    table.table_ui(ui, "Test package");
                });
            };
            let _ = ctx.run(input(), &mut paint);
            let output = ctx.run(input(), paint);
            output
                .shapes
                .iter()
                .find_map(|clipped_shape| match &clipped_shape.shape {
                    egui::Shape::Text(text) if text.galley.job.text == "Offset" => Some(text.pos.x),
                    _ => None,
                })
                .expect("the Offset header is visible")
        };

        let wide = offset_header_position(1_120.0);
        let narrow = offset_header_position(720.0);
        let widened = offset_header_position(1_120.0);

        assert!(wide - narrow >= 300.0, "path column did not shrink");
        assert!(
            (wide - widened).abs() <= 1.0,
            "path column did not grow back: {wide}px → {narrow}px → {widened}px"
        );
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
