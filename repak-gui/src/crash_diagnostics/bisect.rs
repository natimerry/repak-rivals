use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Component, Path, PathBuf};
use walkdir::WalkDir;

const JOURNAL: &str = ".repak-bisect.json";
const LOCK: &str = ".repak-bisect.lock";
const SUFFIX: &str = ".repak-bisect-off";
const ARCHIVES: [&str; 4] = ["pak", "utoc", "ucas", "sig"];

#[derive(Deserialize, Serialize)]
struct ModGroup {
    name: PathBuf,
    files: Vec<PathBuf>,
}

pub struct Bisect {
    root: PathBuf,
    groups: Vec<ModGroup>,
    _lock: File,
    search: Search,
    pub needs_restore: bool,
}

impl Bisect {
    pub fn pending(root: &Path) -> bool {
        !root.as_os_str().is_empty() && root.join(JOURNAL).symlink_metadata().is_ok()
    }

    fn lock(root: &Path) -> Result<File, String> {
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(root.join(LOCK))
            .map_err(|e| format!("Could not open bisect lock: {e}"))?;
        lock.try_lock()
            .map_err(|e| format!("Could not lock mod folder for bisect: {e}"))?;
        Ok(lock)
    }

    pub fn start(root: PathBuf) -> Result<Self, String> {
        require_game_closed()?;
        let lock = Self::lock(&root)?;
        if Self::pending(&root) {
            return Err("Restore the previous bisect before starting another.".into());
        }
        let groups = scan(&root)?;
        if groups.is_empty() {
            return Err("No enabled mods found in this folder.".into());
        }
        let mut journal = tempfile::NamedTempFile::new_in(&root).map_err(|e| e.to_string())?;
        serde_json::to_writer(&mut journal, &groups).map_err(|e| e.to_string())?;
        journal.as_file().sync_all().map_err(|e| e.to_string())?;
        journal
            .persist_noclobber(root.join(JOURNAL))
            .map_err(|e| format!("Could not save bisect recovery journal: {e}"))?;
        Ok(Self {
            root,
            search: Search::new(groups.len()),
            groups,
            _lock: lock,
            needs_restore: false,
        })
    }

    pub fn recover(root: &Path) -> Result<(), String> {
        require_game_closed()?;
        let root = root.canonicalize().map_err(|e| e.to_string())?;
        let _lock = Self::lock(&root)?;
        let journal = File::open(root.join(JOURNAL)).map_err(|e| e.to_string())?;
        let groups: Vec<ModGroup> = serde_json::from_reader(journal).map_err(|e| e.to_string())?;
        for path in groups.iter().flat_map(|group| &group.files) {
            if !path.components().all(|c| matches!(c, Component::Normal(_)))
                || !ARCHIVES.contains(&extension(path).as_str())
            {
                return Err("Invalid path in bisect recovery journal.".into());
            }
        }
        restore(&root, &groups)
    }

    pub fn prepare(&mut self) -> Result<(), String> {
        require_game_closed()?;
        if self.needs_restore {
            return Err("Restore the original mod setup first.".into());
        }
        let enabled: BTreeSet<_> = self.search.test.iter().copied().collect();
        // If staging fails partway through, only restoration is allowed.
        self.needs_restore = true;
        for (idx, group) in self.groups.iter().enumerate() {
            for file in &group.files {
                set_enabled(&self.root, file, enabled.contains(&idx))?;
            }
        }
        self.needs_restore = false;
        Ok(())
    }

    pub fn restore(&mut self) -> Result<(), String> {
        require_game_closed()?;
        self.needs_restore = true;
        restore(&self.root, &self.groups)
    }

    pub fn record(&mut self, crashed: bool) {
        self.search.record(crashed);
    }

    pub fn finished(&self) -> bool {
        self.search.phase == Phase::Done
    }

    pub fn description(&self) -> String {
        let count = self.search.test.len();
        match self.search.phase {
            Phase::All => format!("Reproduce the crash with all {count} enabled mods."),
            Phase::None => "Check the baseline with all tested mods off.".into(),
            Phase::Remaining => format!("Check the {count} remaining mods for another crash."),
            Phase::Narrow => format!("Try to reproduce the same crash with these {count} mods:"),
            Phase::Done => self.search.conclusion.into(),
        }
    }

    pub fn trial_names(&self) -> impl Iterator<Item = String> + '_ {
        self.search
            .test
            .iter()
            .map(|&idx| self.groups[idx].name.display().to_string())
    }

    pub fn findings(&self) -> Vec<String> {
        self.search
            .findings
            .iter()
            .map(|group| {
                group
                    .iter()
                    .map(|&idx| self.groups[idx].name.display().to_string())
                    .collect::<Vec<_>>()
                    .join(" + ")
            })
            .collect()
    }
}

pub fn require_game_closed() -> Result<(), String> {
    if crate::launch_game::is_game_process_running()? {
        Err("Close Marvel Rivals before changing the test setup.".into())
    } else {
        Ok(())
    }
}

fn extension(path: &Path) -> String {
    path.extension()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase()
}

fn scan(root: &Path) -> Result<Vec<ModGroup>, String> {
    let mut groups = BTreeMap::<PathBuf, Vec<PathBuf>>::new();
    let mut disabled = BTreeSet::new();
    for entry in WalkDir::new(root).min_depth(1) {
        let entry = entry.map_err(|e| e.to_string())?;
        let relative = entry.path().strip_prefix(root).expect("inside mod folder");
        let ext = extension(relative);
        if ext == "repak-bisect-off" {
            return Err(format!(
                "Unrestored bisect file: {}",
                entry.path().display()
            ));
        }
        if entry.file_type().is_symlink() {
            return Err(format!(
                "Bisect cannot safely test a linked mod path: {}",
                entry.path().display()
            ));
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let stem = relative.with_extension("");
        if matches!(ext.as_str(), "bak_repak" | "pak_disabled") {
            disabled.insert(stem);
        } else if ARCHIVES.contains(&ext.as_str()) {
            groups.entry(stem).or_default().push(relative.to_owned());
        }
    }
    // Partitioned IoStore data belongs to the parent UTOC, not to a separate mod.
    let partitions: Vec<_> = groups
        .iter()
        .filter_map(|(stem, files)| {
            if !files.iter().all(|file| extension(file) == "ucas") {
                return None;
            }
            let (base, part) = stem.file_name()?.to_str()?.rsplit_once("_s")?;
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let parent = stem.with_file_name(base);
            groups.contains_key(&parent).then(|| (stem.clone(), parent))
        })
        .collect();
    for (partition, parent) in partitions {
        let files = groups.remove(&partition).expect("known partition");
        groups.entry(parent).or_default().extend(files);
    }
    Ok(groups
        .into_iter()
        .filter_map(|(name, mut files)| {
            let pak = files.iter().any(|file| extension(file) == "pak");
            let utoc = files.iter().any(|file| extension(file) == "utoc");
            files.sort();
            (pak || (utoc && !disabled.contains(&name))).then_some(ModGroup { name, files })
        })
        .collect())
}

fn set_enabled(root: &Path, file: &Path, enabled: bool) -> Result<(), String> {
    let original = root.join(file);
    let parent = original.parent().expect("mod file has a parent");
    if parent
        .canonicalize()
        .map_err(|e| format!("Could not resolve {}: {e}", parent.display()))?
        != parent
    {
        return Err(format!(
            "Mod location changed during bisect: {}",
            file.display()
        ));
    }
    let mut parked: OsString = original.as_os_str().to_owned();
    parked.push(SUFFIX);
    let parked = PathBuf::from(parked);
    let (source, target) = if enabled {
        (&parked, &original)
    } else {
        (&original, &parked)
    };
    let staged = (|| -> io::Result<()> {
        let regular_file = |path: &Path| match path.symlink_metadata() {
            Ok(meta) if meta.is_file() => Ok(true),
            Ok(_) => Err(io::Error::other("expected a regular file")),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(e),
        };
        // A hard link can't clobber the destination. An interruption between
        // linking and removing leaves both names pointing to the same file.
        match (regular_file(source)?, regular_file(target)?) {
            (false, true) => return Ok(()),
            (false, false) => {
                return Err(io::Error::other(
                    "both original and parked files are missing",
                ));
            }
            (true, true) if !same_file::is_same_file(source, target)? => {
                return Err(io::Error::other(
                    "both names exist with different files; resolve the conflict before restoring",
                ));
            }
            (true, true) => {}
            (true, false) => fs::hard_link(source, target)?,
        }
        fs::remove_file(source)
    })();
    staged.map_err(|e| format!("Could not stage or restore {}: {e}", file.display()))
}

fn restore(root: &Path, groups: &[ModGroup]) -> Result<(), String> {
    let mut errors = Vec::new();
    for file in groups.iter().flat_map(|group| &group.files) {
        if let Err(e) = set_enabled(root, file, true) {
            errors.push(e);
        }
    }
    if !errors.is_empty() {
        return Err(errors.join("\n"));
    }
    fs::remove_file(root.join(JOURNAL)).map_err(|e| format!("Could not remove bisect journal: {e}"))
}

#[derive(PartialEq)]
enum Phase {
    All,
    None,
    Narrow,
    Remaining,
    Done,
}

struct Search {
    phase: Phase,
    test: Vec<usize>,
    remaining: Vec<usize>,
    failing: Vec<usize>,
    partitions: usize,
    candidate: usize,
    findings: Vec<Vec<usize>>,
    conclusion: &'static str,
}

impl Search {
    fn new(count: usize) -> Self {
        let remaining: Vec<_> = (0..count).collect();
        Self {
            phase: Phase::All,
            test: remaining.clone(),
            remaining,
            failing: Vec::new(),
            partitions: 2,
            candidate: 0,
            findings: Vec::new(),
            conclusion: "",
        }
    }

    fn record(&mut self, crashed: bool) {
        match self.phase {
            Phase::All if crashed => {
                self.phase = Phase::None;
                self.test.clear();
            }
            Phase::All => self.finish("The crash did not reproduce with all enabled mods."),
            Phase::None if crashed => self.finish(
                "The crash also reproduces with no tested mods enabled; no mod cause was isolated.",
            ),
            Phase::None => self.narrow(self.remaining.clone()),
            Phase::Remaining if crashed => self.narrow(self.test.clone()),
            Phase::Remaining => self.finish("The remaining mods passed the test together."),
            Phase::Narrow if crashed => self.narrow(self.test.clone()),
            Phase::Narrow => {
                self.candidate += 1;
                self.next_candidate();
            }
            Phase::Done => {}
        }
    }

    fn narrow(&mut self, failing: Vec<usize>) {
        self.phase = Phase::Narrow;
        self.failing = failing;
        self.partitions = 2;
        self.candidate = 0;
        self.next_candidate();
    }

    fn next_candidate(&mut self) {
        let len = self.failing.len();
        let count = self.partitions.min(len);
        if len == 1 || (count == len && self.candidate >= count) {
            self.remaining.retain(|idx| !self.failing.contains(idx));
            self.findings.push(std::mem::take(&mut self.failing));
            if self.remaining.is_empty() {
                self.finish("All tested mods have been accounted for.");
            } else {
                self.phase = Phase::Remaining;
                self.test = self.remaining.clone();
            }
            return;
        }
        if self.candidate >= count {
            self.partitions = (count * 2).min(len);
            self.candidate = 0;
            self.next_candidate();
            return;
        }
        // Test complements of progressively smaller chunks. At the finest
        // granularity each trial removes one mod, so interactions stay together.
        let start = self.candidate * len / count;
        let end = (self.candidate + 1) * len / count;
        self.test = [&self.failing[..start], &self.failing[end..]].concat();
    }

    fn finish(&mut self, conclusion: &'static str) {
        self.phase = Phase::Done;
        self.conclusion = conclusion;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn isolates_interaction_and_independent_mod() {
        let mut search = Search::new(6);
        for _ in 0..50 {
            if search.phase == Phase::Done {
                break;
            }
            let crashed =
                search.test.contains(&5) || (search.test.contains(&1) && search.test.contains(&3));
            search.record(crashed);
        }
        search.findings.sort();
        assert!(search.phase == Phase::Done);
        assert_eq!(search.findings, [vec![1, 3], vec![5]]);
    }

    #[test]
    fn stages_and_restores_whole_iostore_group_without_clobbering() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let root = root.as_path();
        for name in [
            "mod.pak",
            "mod.utoc",
            "mod.ucas",
            "mod_s1.ucas",
            "disabled.bak_repak",
        ] {
            fs::write(root.join(name), name).unwrap();
        }
        let groups = scan(root).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].files.len(), 4);
        for file in &groups[0].files {
            set_enabled(root, file, false).unwrap();
            assert!(!root.join(file).exists());
        }
        let pak = Path::new("mod.pak");
        fs::write(root.join(pak), "new").unwrap();
        assert!(set_enabled(root, pak, true).is_err());
        assert_eq!(fs::read_to_string(root.join(pak)).unwrap(), "new");
        fs::remove_file(root.join(pak)).unwrap();
        // Simulate termination after the restore link, before removing the parked name.
        fs::hard_link(root.join("mod.pak.repak-bisect-off"), root.join(pak)).unwrap();
        let journal = File::create(root.join(JOURNAL)).unwrap();
        serde_json::to_writer(journal, &groups).unwrap();
        let saved_groups =
            serde_json::from_reader::<_, Vec<ModGroup>>(File::open(root.join(JOURNAL)).unwrap())
                .unwrap();
        restore(root, &saved_groups).unwrap();
        assert!(!Bisect::pending(root));
        for file in &groups[0].files {
            assert_eq!(
                fs::read_to_string(root.join(file)).unwrap(),
                file.to_str().unwrap()
            );
        }
        assert!(!root.join("mod.pak.repak-bisect-off").exists());
        assert!(root.join("disabled.bak_repak").exists());
    }
}
