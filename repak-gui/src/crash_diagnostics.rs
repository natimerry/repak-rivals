mod bisect;
mod detection;

use bisect::Bisect;
use detection::{Monitor, MonitorEvent, RunResult};
use eframe::egui::{self, Button, Context, ScrollArea, Ui};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub struct CrashDiagnostics {
    pub open: bool,
    saved_override: Option<PathBuf>,
    monitor: Option<Monitor>,
    trial_checked: bool,
    bisect: Option<Bisect>,
    detected_crash: bool,
    summary: Vec<String>,
    status: String,
}

impl CrashDiagnostics {
    pub fn blocks_mod_manager(&self, mods: &Path) -> bool {
        self.open || self.bisect.is_some() || Bisect::pending(mods)
    }

    pub fn watch_launch(&mut self, paks: &Path, ctx: &Context) -> bool {
        let saved = self
            .saved_override
            .clone()
            .or_else(|| detection::saved_dir(Some(paks)));
        saved.is_some_and(|saved| self.arm(saved, ctx).is_ok())
    }

    fn arm(&mut self, saved: PathBuf, ctx: &Context) -> Result<(), String> {
        if self.monitor.is_some() {
            return Err("A game session is already being watched.".into());
        }
        self.monitor = Some(Monitor::start(saved, ctx.clone())?);
        self.trial_checked = false;
        self.status = "Waiting for Marvel Rivals to start. Launch it as usual.".into();
        Ok(())
    }

    pub fn cancel_watch(&mut self) {
        self.monitor = None;
        self.status = "Watch cancelled.".into();
    }

    pub fn poll(&mut self) {
        if let Some(monitor) = &self.monitor {
            while let Ok(event) = monitor.status.try_recv() {
                match event {
                    MonitorEvent::Running => self.status = "Marvel Rivals is running.".into(),
                    MonitorEvent::Checking => self.status = "Checking for crash evidence…".into(),
                    MonitorEvent::Finished(result) => {
                        self.monitor = None;
                        match result {
                            Ok(RunResult { evidence, saw_game }) => {
                                self.status = match evidence {
                                    Some(evidence) => evidence.into(),
                                    None if saw_game => "Game exited with no crash evidence.".into(),
                                    None => "Game process was not observed and no crash evidence was found.".into(),
                                };
                                if evidence.is_some() {
                                    self.open = true;
                                }
                                self.detected_crash = evidence.is_some();
                                self.trial_checked = true;
                            }
                            Err(e) => {
                                self.detected_crash = false;
                                self.trial_checked = self.bisect.is_some();
                                self.status = e;
                            }
                        }
                        break;
                    }
                }
            }
        }
    }

    pub fn show(&mut self, ctx: &Context, mods: &Path, paks: Option<&Path>, can_bisect: bool) {
        let interrupted = self.bisect.is_none() && Bisect::pending(mods);
        if ctx.input(|i| i.viewport().close_requested()) {
            if let Some(bisect) = &mut self.bisect {
                match bisect.restore() {
                    Ok(()) => self.bisect = None,
                    Err(e) => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                        self.status = e;
                    }
                }
            }
        }
        let saved = self
            .saved_override
            .clone()
            .or_else(|| detection::saved_dir(paks));
        egui::CentralPanel::default().show(ctx, |ui| {
            ScrollArea::vertical().show(ui, |ui| {
                ui.heading("Crash diagnostics");
                if interrupted {
                    ui.label("A bisect has an open recovery journal for this folder. If it was interrupted, close Marvel Rivals and restore the original setup.");
                    if ui.button("Restore original mods").clicked() {
                        self.status = Bisect::recover(mods)
                            .map(|()| "Original mod setup restored.".into())
                            .unwrap_or_else(|e| e);
                        self.open = true;
                    }
                } else {
                    if self.bisect.is_none() && ui.button("Back to mod manager").clicked() {
                        self.open = false;
                    }
                    ui.label(match &saved {
                        Some(path) => format!("Marvel Saved folder: {}", path.display()),
                        None => "Select the game's Marvel/Saved folder to watch for crashes.".into(),
                    });
                    if self.monitor.is_none() && self.bisect.is_none()
                        && ui.button("Choose Saved folder").clicked()
                    {
                        if let Some(path) = rfd::FileDialog::new().pick_folder() {
                            self.saved_override = Some(path);
                        }
                    }
                    self.show_run(ui, ctx, mods, paks, saved.as_deref(), can_bisect);
                }
                ui.separator();
                ui.label(&self.status);
            });
        });
    }

    fn show_run(
        &mut self,
        ui: &mut Ui,
        ctx: &Context,
        mods: &Path,
        paks: Option<&Path>,
        saved: Option<&Path>,
        can_bisect: bool,
    ) {
        if let Some(bisect) = &mut self.bisect {
            ui.heading("Mod bisect");
            ui.label(bisect.description());
            if !bisect.needs_restore && !bisect.finished() {
                egui::CollapsingHeader::new("Mods in this trial").show(ui, |ui| {
                    for name in bisect.trial_names() {
                        ui.label(name);
                    }
                });
            }
            let restore_label = if bisect.finished() || bisect.needs_restore {
                "Restore original mods"
            } else {
                "Stop bisect and restore mods"
            };
            if ui.button(restore_label).clicked() {
                let conclusion = if bisect.finished() {
                    bisect.description()
                } else {
                    "Bisect stopped.".into()
                };
                match bisect.restore() {
                    Ok(()) => {
                        self.monitor = None;
                        self.trial_checked = false;
                        self.summary = bisect.findings();
                        self.bisect = None;
                        self.status = format!("{conclusion} Original mod setup restored.");
                    }
                    Err(e) => self.status = e,
                }
                return;
            }
            if bisect.needs_restore || bisect.finished() {
                return;
            }
            if self.monitor.is_none() && self.trial_checked {
                ui.label("Repeat the same reproduction steps in every trial. Only count the crash you are isolating.");
                let crashed = ui
                    .button(if self.detected_crash {
                        "Confirm detected crash for this trial"
                    } else {
                        "I observed the same crash (no automatic evidence)"
                    })
                    .clicked();
                let passed = ui
                    .button("Reproduction steps completed without a crash")
                    .clicked();
                if crashed || passed {
                    if let Err(e) = bisect::require_game_closed() {
                        self.status = e;
                        return;
                    }
                    bisect.record(crashed);
                    self.trial_checked = false;
                    if bisect.finished() {
                        let conclusion = bisect.description();
                        self.summary = bisect.findings();
                        match bisect.restore() {
                            Ok(()) => {
                                self.bisect = None;
                                self.status = format!("{conclusion} Original mod setup restored.");
                            }
                            Err(e) => self.status = e,
                        }
                    } else {
                        self.status = "Prepare the next trial when ready.".into();
                    }
                    return;
                }
            }
            if self.monitor.is_none()
                && ui
                    .button(if self.trial_checked {
                        "Retry this trial"
                    } else {
                        "Prepare trial and watch for crash"
                    })
                    .clicked()
            {
                if let Some(saved) = saved {
                    if let Err(e) = bisect
                        .prepare()
                        .and_then(|()| self.arm(saved.to_owned(), ctx))
                    {
                        self.status = e;
                    }
                }
            }
        } else if self.monitor.is_none() {
            if ui
                .add_enabled(saved.is_some(), Button::new("Watch next game session"))
                .clicked()
            {
                if let Some(saved) = saved {
                    if let Err(e) = self.arm(saved.to_owned(), ctx) {
                        self.status = e;
                    }
                }
            }
            if ui
                .add_enabled(
                    saved.is_some(),
                    Button::new("Check for existing crash evidence"),
                )
                .clicked()
            {
                if let Some(saved) = saved {
                    match detection::detect(saved, None) {
                        Ok(evidence) => {
                            self.status =
                                evidence.unwrap_or("No game crash evidence found.").into();
                        }
                        Err(e) => self.status = e,
                    }
                }
            }
            ui.separator();
            ui.label("Bisect temporarily disables groups of enabled mods in the selected mod folder. Use it to reproduce the same crash across multiple launches.");
            let safe_root = paks.is_some_and(|paks| mods != paks && mods.starts_with(paks));
            if ui
                .add_enabled(
                    can_bisect && safe_root && saved.is_some(),
                    Button::new("Start mod bisect"),
                )
                .on_disabled_hover_text(if can_bisect {
                    "Select a mod folder inside the game's Paks folder and locate Marvel/Saved."
                } else {
                    "Return to the mod manager and finish any install, repair, or update first."
                })
                .clicked()
            {
                let start = (|| {
                    let root = mods
                        .canonicalize()
                        .map_err(|e| format!("Could not locate mod folder: {e}"))?;
                    let paks = paks
                        .ok_or("Could not locate the game's Paks folder.")?
                        .canonicalize()
                        .map_err(|e| format!("Could not locate Paks folder: {e}"))?;
                    if root == paks || !root.starts_with(&paks) {
                        return Err(
                            "The mod folder must resolve to a subfolder of the game's Paks folder."
                                .into(),
                        );
                    }
                    Bisect::start(root)
                })();
                match start {
                    Ok(bisect) => {
                        self.bisect = Some(bisect);
                        self.trial_checked = false;
                        self.summary.clear();
                        self.status = "Bisect started. Prepare the first trial.".into();
                    }
                    Err(e) => self.status = e,
                }
            }
        }
        if self.monitor.is_some() {
            ui.horizontal(|ui| {
                if ui.button("Click me after game is closed.").clicked() {
                    match bisect::require_game_closed() {
                        Ok(()) => {
                            if let Some(monitor) = &self.monitor {
                                let _ = monitor.finish.send(());
                            }
                        }
                        Err(e) => self.status = e,
                    }
                }
                if ui.button("Cancel watch").clicked() {
                    self.cancel_watch();
                }
            });
        }
        if !self.summary.is_empty() {
            ui.heading("Suspected mods / interaction groups");
            for group in &self.summary {
                ui.label(group);
            }
        }
    }
}
