use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread;
use std::time::{Duration, Instant, SystemTime};
use walkdir::WalkDir;

const LOG_LIMIT: u64 = 512 * 1024;
const POLL: Duration = Duration::from_secs(1);
const SETTLE: Duration = Duration::from_secs(5);
const START_TIMEOUT: Duration = Duration::from_secs(120);

pub fn saved_dir(paks: Option<&Path>) -> Option<PathBuf> {
    if cfg!(windows) {
        return std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .map(|path| path.join("Marvel/Saved"));
    }
    let steamapps = paks?.ancestors().find(|p| p.ends_with("steamapps"))?;
    Some(
        steamapps.join("compatdata/2767030/pfx/drive_c/users/steamuser/AppData/Local/Marvel/Saved"),
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Context,
    Log,
}

#[derive(PartialEq, Eq)]
struct Stamp {
    modified: SystemTime,
    len: u64,
}

struct Artifact {
    path: PathBuf,
    kind: Kind,
    stamp: Stamp,
}

impl Artifact {
    fn read(&self, offset: u64, limit: u64) -> Result<Vec<u8>, String> {
        let read = (|| -> io::Result<Vec<u8>> {
            let mut file = File::open(&self.path)?;
            file.seek(SeekFrom::Start(offset))?;
            let mut bytes = Vec::new();
            file.take(limit).read_to_end(&mut bytes)?;
            Ok(bytes)
        })();
        read.map_err(|e| format!("Could not read {}: {e}", self.path.display()))
    }
}

fn artifacts(saved: &Path) -> Result<Vec<Artifact>, String> {
    let mut artifacts = Vec::new();
    for (subdir, depth, kind) in [("Crashes", 3, Kind::Context), ("Logs", 1, Kind::Log)] {
        let root = saved.join(subdir);
        if !root.try_exists().map_err(|e| e.to_string())? {
            continue;
        }
        for entry in WalkDir::new(&root)
            .min_depth(1)
            .max_depth(depth)
            .follow_root_links(false)
        {
            let entry = entry.map_err(|e| e.to_string())?;
            if !entry.file_type().is_file() {
                continue;
            }
            let path = entry.into_path();
            let relevant = match kind {
                Kind::Context => path
                    .file_name()
                    .is_some_and(|name| name.eq_ignore_ascii_case("CrashContext.runtime-xml")),
                Kind::Log => {
                    path.extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("log"))
                        && !path
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_ascii_lowercase()
                            .contains("-backup-")
                }
            };
            if relevant {
                let meta = match fs::metadata(&path) {
                    Ok(meta) => meta,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => continue, // log rotation
                    Err(e) => return Err(format!("Could not read {}: {e}", path.display())),
                };
                artifacts.push(Artifact {
                    path,
                    kind,
                    stamp: Stamp {
                        modified: meta.modified().map_err(|e| e.to_string())?,
                        len: meta.len(),
                    },
                });
            }
        }
    }
    artifacts.sort_by(|a, b| b.stamp.modified.cmp(&a.stamp.modified));
    Ok(artifacts)
}

pub struct Baseline {
    stamp: Stamp,
    log_boundary: Vec<u8>,
}

pub struct RunResult {
    pub evidence: Option<&'static str>,
    pub saw_game: bool,
}

pub struct Monitor {
    pub finish: Sender<()>,
    pub status: Receiver<MonitorEvent>,
}

pub enum MonitorEvent {
    Running,
    Checking,
    Finished(Result<RunResult, String>),
}

impl Monitor {
    pub fn start(saved: PathBuf, ctx: eframe::egui::Context) -> Result<Self, String> {
        super::bisect::require_game_closed()?;
        let snapshot = snapshot(&saved)?;
        let (finish, request) = mpsc::channel();
        let (events, status) = mpsc::channel();
        thread::spawn(move || {
            let result = watch(&saved, &snapshot, &request, &events, &ctx);
            let _ = events.send(MonitorEvent::Finished(result));
            ctx.request_repaint();
        });
        Ok(Self { finish, status })
    }
}

fn watch(
    saved: &Path,
    baseline: &BTreeMap<PathBuf, Baseline>,
    request: &Receiver<()>,
    events: &Sender<MonitorEvent>,
    ctx: &eframe::egui::Context,
) -> Result<RunResult, String> {
    let start = Instant::now();
    let mut saw_game = false;
    let mut stopped = None;
    loop {
        let check_now = match request.try_recv() {
            Ok(()) => true,
            Err(TryRecvError::Empty) => false,
            Err(TryRecvError::Disconnected) => return Err("Watch cancelled.".into()),
        };
        if crate::launch_game::is_game_process_running()? {
            if !saw_game || stopped.take().is_some() {
                let _ = events.send(MonitorEvent::Running);
                ctx.request_repaint();
            }
            saw_game = true;
        } else if stopped.is_some() || check_now || saw_game || start.elapsed() >= START_TIMEOUT {
            let stopped = stopped.get_or_insert_with(|| {
                let _ = events.send(MonitorEvent::Checking);
                ctx.request_repaint();
                Instant::now()
            });
            if stopped.elapsed() >= SETTLE {
                return Ok(RunResult {
                    evidence: detect(saved, Some(baseline))?,
                    saw_game,
                });
            }
        }
        thread::sleep(POLL);
    }
}

fn snapshot(saved: &Path) -> Result<BTreeMap<PathBuf, Baseline>, String> {
    artifacts(saved)?
        .into_iter()
        .map(|artifact| {
            let log_boundary = if artifact.kind == Kind::Log {
                artifact.read(artifact.stamp.len.saturating_sub(256), 256)?
            } else {
                Vec::new()
            };
            Ok((
                artifact.path,
                Baseline {
                    stamp: artifact.stamp,
                    log_boundary,
                },
            ))
        })
        .collect()
}

pub fn detect(
    saved: &Path,
    baseline: Option<&BTreeMap<PathBuf, Baseline>>,
) -> Result<Option<&'static str>, String> {
    let artifacts = artifacts(saved)?;
    for artifact in &artifacts {
        let previous = baseline.and_then(|baseline| baseline.get(&artifact.path));
        if previous.is_some_and(|previous| previous.stamp == artifact.stamp) {
            continue;
        }
        match artifact.kind {
            Kind::Context => {
                let bytes = artifact.read(0, LOG_LIMIT)?;
                let text = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
                if !text.contains("<runtimeproperties>")
                    || text.contains("<isensure>true</isensure>")
                    || text.contains("<crashtype>ensure</crashtype>")
                {
                    continue;
                }
                return Ok(Some("Unreal crash context found."));
            }
            Kind::Log => {
                let mut start = artifact.stamp.len.saturating_sub(LOG_LIMIT);
                if let Some(previous) = previous {
                    let anchor_len = previous.log_boundary.len() as u64;
                    let anchor = previous.stamp.len.saturating_sub(anchor_len);
                    if artifact.stamp.len >= previous.stamp.len
                        && artifact.read(anchor, anchor_len)? == previous.log_boundary
                    {
                        start = start.max(previous.stamp.len);
                    }
                }
                let bytes = artifact.read(start, LOG_LIMIT)?;
                let text = String::from_utf8_lossy(&bytes).to_ascii_lowercase();
                if text.lines().any(|line| {
                    line.contains("fatal error:")
                        || line.contains("unhandled exception:")
                        || line.contains("gpu crash dump triggered")
                }) {
                    return Ok(Some("Fatal error found in game log."));
                }
            }
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn detects_only_new_fatal_entries_and_ignores_ensures() {
        let dir = tempfile::tempdir().unwrap();
        let saved = dir.path();
        fs::create_dir_all(saved.join("Logs")).unwrap();
        let log = saved.join("Logs/Marvel.log");
        fs::write(&log, "Fatal error: old crash\n").unwrap();
        let baseline = snapshot(saved).unwrap();
        let mut file = fs::OpenOptions::new().append(true).open(&log).unwrap();
        writeln!(file, "Normal log line").unwrap();
        fs::write(
            saved.join("Logs/Marvel-backup-2025.log"),
            "Fatal error: rotated crash",
        )
        .unwrap();
        let context = saved.join("Crashes/New/CrashContext.runtime-xml");
        fs::create_dir_all(context.parent().unwrap()).unwrap();
        fs::write(
            &context,
            "<RuntimeProperties><IsEnsure>true</IsEnsure></RuntimeProperties>",
        )
        .unwrap();
        assert!(detect(saved, Some(&baseline)).unwrap().is_none());
        writeln!(file, "Fatal error: new crash").unwrap();
        assert_eq!(
            detect(saved, Some(&baseline)).unwrap(),
            Some("Fatal error found in game log.")
        );
        fs::write(&log, "Normal log line").unwrap();
        fs::write(
            &context,
            "<RuntimeProperties><IsEnsure>false</IsEnsure></RuntimeProperties>",
        )
        .unwrap();
        assert_eq!(
            detect(saved, Some(&baseline)).unwrap(),
            Some("Unreal crash context found.")
        );
    }
}
