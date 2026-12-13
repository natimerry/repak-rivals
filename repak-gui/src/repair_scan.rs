use crate::install_mod::install_mod_logic::iotoc::{
    collect_fast_to_legacy_inputs, to_legacy_config,
};
use eframe::egui;
use std::{
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering},
        Arc,
    },
    thread,
    time::Duration,
};

#[derive(Debug, serde::Serialize)]
pub(crate) struct Finding {
    pub path: PathBuf,
    pub result: Result<retoc::RepairScan, String>,
    pub checked: bool,
}

impl Finding {
    fn rank(&self) -> usize {
        match &self.result {
            Ok(scan) if scan.candidate() => 0,
            Ok(scan) if !scan.review.is_empty() => 1,
            Err(_) => 2,
            Ok(_) => 3,
        }
    }
}

pub(crate) fn scan(
    paths: Vec<PathBuf>,
    game: Option<PathBuf>,
    mapping: Option<PathBuf>,
    progress: &AtomicUsize,
    cancel: &AtomicBool,
) -> Result<Vec<Finding>, String> {
    let game = game.ok_or("Select the game's Paks directory first.")?;
    let mapping = mapping.ok_or("Select a USMAP file before scanning.")?;
    let inputs = collect_fast_to_legacy_inputs([], &game).map_err(|e| e.to_string())?;
    if inputs.len() < 2 {
        return Err("Game character containers or global.utoc not found.".into());
    }
    let scanner = retoc::RepairScanner::new(
        inputs,
        mapping,
        include_bytes!("install_mod/moved-textures.tsv.gz"),
        to_legacy_config().map_err(|e| e.to_string())?,
    )
    .map_err(|e| format!("{e:#}"))?;
    let mut rows = Vec::with_capacity(paths.len());
    for path in paths {
        if cancel.load(Ordering::Relaxed) {
            return Err("Scan cancelled.".into());
        }
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            scanner.scan(&path.with_extension("utoc"))
        }))
        .map_err(|_| "The package reader stopped unexpectedly.".to_owned())
        .and_then(|result| result.map_err(|e| format!("{e:#}")));
        let checked = result.as_ref().is_ok_and(|s| s.candidate());
        rows.push(Finding {
            path,
            result,
            checked,
        });
        progress.store(rows.len(), Ordering::Relaxed);
    }
    rows.sort_by_key(Finding::rank);
    Ok(rows)
}

#[derive(Debug, Default)]
pub(crate) enum ScanDialog {
    #[default]
    Closed,
    Running {
        total: usize,
        progress: Arc<AtomicUsize>,
        cancel: Arc<AtomicBool>,
        worker: thread::JoinHandle<Result<Vec<Finding>, String>>,
    },
    Results(Result<Vec<Finding>, String>),
}

impl ScanDialog {
    pub fn start(&mut self, paths: Vec<PathBuf>, game: Option<PathBuf>, mapping: Option<PathBuf>) {
        if paths.is_empty() {
            *self = Self::Results(Err("No IoStore mods selected.".into()));
            return;
        }
        let total = paths.len();
        let progress = Arc::new(AtomicUsize::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        *self = Self::Running {
            total,
            progress: progress.clone(),
            cancel: cancel.clone(),
            worker: thread::spawn(move || scan(paths, game, mapping, &progress, &cancel)),
        };
    }

    pub fn cancel_if_running(&self) -> bool {
        if let Self::Running { cancel, .. } = self {
            cancel.store(true, Ordering::Relaxed);
            return true;
        }
        false
    }

    pub fn show(&mut self, ctx: &egui::Context, action: &str) -> Option<Vec<Finding>> {
        if matches!(self, Self::Running { worker, .. } if worker.is_finished()) {
            let Self::Running { worker, cancel, .. } = std::mem::take(self) else {
                unreachable!()
            };
            let result = worker
                .join()
                .unwrap_or_else(|_| Err("Scan interrupted.".into()));
            if !cancel.load(Ordering::Relaxed) {
                *self = Self::Results(result);
            }
        }
        if matches!(self, Self::Closed) {
            return None;
        }
        let mut apply = false;
        let mut close = false;
        egui::Modal::new("experimental_scan".into()).show(ctx, |ui| {
            ui.set_width((ctx.screen_rect().width() - 60.0).min(660.0));
            ui.heading("Scan for experimental fixes");
            match self {
                Self::Running { total, progress, cancel, .. } => {
                    ctx.request_repaint_after(Duration::from_millis(100));
                    let done = progress.load(Ordering::Relaxed);
                    ui.add(egui::ProgressBar::new(done as f32 / *total as f32)
                        .text(format!("{done} of {total} IoStore mods scanned")));
                    if cancel.load(Ordering::Relaxed) {
                        ui.label("Stopping after this mod…");
                    } else if ui.button("Cancel scan").clicked() {
                        cancel.store(true, Ordering::Relaxed);
                    }
                    return;
                }
                Self::Results(Err(message)) => { ui.label(message.as_str()); }
                Self::Results(Ok(rows)) => {
                    let mut counts = [0; 4];
                    for row in rows.iter() { counts[row.rank()] += 1; }
                    ui.label(format!("{} candidates  ·  {} review only  ·  {} failed  ·  {} no findings",
                        counts[0], counts[1], counts[2], counts[3]));
                    ui.label("Only verified links and moved textures qualify. Running experimental fixes also applies the listed mesh changes.");
                    ui.separator();
                    egui::ScrollArea::vertical().max_height(ctx.screen_rect().height() * 0.5).show(ui, |ui| {
                        for row in rows.iter_mut() {
                            let name = row.path.file_stem().unwrap_or_default().to_string_lossy();
                            ui.push_id(&row.path, |ui| {
                                match &row.result {
                                    Ok(s) if s.candidate() => {
                                        ui.checkbox(&mut row.checked, &*name).on_hover_text(row.path.display().to_string());
                                        ui.small(format!("{} local imports · {} material links · {} redirected materials",
                                            s.local_imports, s.material_links, s.redirected_materials.len()));
                                    }
                                    Ok(s) if !s.review.is_empty() => { ui.label(format!("Review: {name}")); }
                                    Ok(_) => { ui.weak(format!("No findings: {name}")); }
                                    Err(e) => { ui.label(format!("Failed: {name}\n{e}")); }
                                }
                                if let Ok(s) = &row.result {
                                    if !s.review.is_empty() || !s.redirected_materials.is_empty() {
                                        ui.collapsing(format!("Details · {} review notes", s.review.len()), |ui| {
                                            for item in &s.review { ui.label(item); }
                                            for item in &s.redirected_materials { ui.label(format!("Redirect: {item}")); }
                                        });
                                    }
                                }
                            });
                        }
                    });
                    ui.separator();
                    let count = rows.iter().filter(|row| row.checked).count();
                    apply = ui.add_enabled(count > 0, egui::Button::new(format!("{action} ({count})"))).clicked();
                }
                Self::Closed => unreachable!(),
            }
            close = ui.button("Close").clicked();
        });
        if apply || close {
            if let Self::Results(Ok(rows)) = std::mem::take(self) {
                return apply.then_some(rows);
            }
        }
        None
    }
}
