//! Asset conflict detection between installed mods.
//!
//! Every mod's file list is normalized to a common asset key (pak paths like
//! `Marvel/Content/Marvel/X.uasset` and IoStore package names like `/Game/Marvel/X`
//! both become `/game/marvel/x`), so mods of either format can be compared.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver};
use std::sync::Arc;
use tracing::warn;

/// Extensions that belong to the same logical package and therefore share a key.
const PACKAGE_EXTENSIONS: [&str; 6] = ["uasset", "uexp", "ubulk", "uptnl", "umap", "ufont"];

pub fn asset_key(path: &str) -> String {
    let mut normalized = path.trim().replace('\\', "/");
    while let Some(rest) = normalized.strip_prefix("../") {
        normalized = rest.to_string();
    }
    let trimmed = normalized.trim_start_matches('/');
    let mapped = match trimmed.split_once("/Content/") {
        // `<Project>/Content/...` is mounted as `/Game/...`.
        Some((project, rest)) if !project.contains('/') && project.eq_ignore_ascii_case("marvel") => {
            format!("/game/{rest}")
        }
        _ => format!("/{trimmed}"),
    };
    let mut key = mapped.to_ascii_lowercase();
    if let Some((stem, extension)) = key.rsplit_once('.') {
        if !stem.ends_with('/') && PACKAGE_EXTENSIONS.contains(&extension) {
            key.truncate(stem.len());
        }
    }
    key
}

pub fn asset_type(path: &str) -> &'static str {
    let normalized = path.replace('\\', "/");
    let file_name = normalized.rsplit('/').next().unwrap_or_default();
    let (stem, extension) = match file_name.rsplit_once('.') {
        Some((stem, extension)) => (stem, extension.to_ascii_lowercase()),
        None => (file_name, String::new()),
    };

    match extension.as_str() {
        "umap" => return "Level",
        "bnk" => return "Sound Bank",
        "wem" => return "Audio",
        "ushaderbytecode" => return "Shader Library",
        "locres" => return "Localization",
        "json" | "ini" | "txt" => return "Config",
        "bin" => return "Binary",
        "ttf" | "otf" | "ufont" => return "Font",
        "png" | "jpg" | "jpeg" | "dds" | "tga" => return "Image",
        _ => {}
    }

    let upper = stem.to_ascii_uppercase();
    if upper.ends_with("_SKELETON") {
        return "Skeleton";
    }
    if upper.ends_with("_PHYSICSASSET") || upper.ends_with("_PHYSICS") {
        return "Physics Asset";
    }
    const PREFIXES: [(&str, &str); 27] = [
        ("SKEL_", "Skeleton"),
        ("SK_", "Skeletal Mesh"),
        ("SM_", "Static Mesh"),
        ("PA_", "Physics Asset"),
        ("PHYS_", "Physics Asset"),
        ("MIC_", "Material Instance"),
        ("MI_", "Material Instance"),
        ("MF_", "Material Function"),
        ("MPC_", "Material Parameters"),
        ("M_", "Material"),
        ("TC_", "Texture Cube"),
        ("RT_", "Render Target"),
        ("T_", "Texture"),
        ("ABP_", "Anim Blueprint"),
        ("WBP_", "Widget Blueprint"),
        ("BP_", "Blueprint"),
        ("AM_", "Anim Montage"),
        ("AS_", "Animation"),
        ("A_", "Animation"),
        ("BS_", "Blend Space"),
        ("NS_", "Niagara System"),
        ("NE_", "Niagara Emitter"),
        ("P_", "Particle System"),
        ("DT_", "Data Table"),
        ("DA_", "Data Asset"),
        ("CT_", "Curve Table"),
        ("CF_", "Curve"),
    ];
    for (prefix, kind) in PREFIXES {
        if upper.starts_with(prefix) {
            return kind;
        }
    }

    let folder = normalized.to_ascii_lowercase();
    if folder.contains("/textures/") || folder.contains("/texture/") {
        "Texture"
    } else if folder.contains("/meshes/") || folder.contains("/mesh/") {
        "Mesh"
    } else if folder.contains("/materials/") || folder.contains("/material/") {
        "Material"
    } else if folder.contains("/animations/") || folder.contains("/anims/") {
        "Animation"
    } else if folder.contains("wwiseaudio") {
        "Audio"
    } else {
        "Asset"
    }
}

/// Mount priority of a mod, following Unreal's pak ordering: `_N_P` patch paks get a
/// higher order, and paks with the same order are mounted alphabetically, with the
/// later one taking precedence.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct LoadPriority {
    order: u64,
    name: String,
}

pub fn load_priority(pak_path: &Path) -> LoadPriority {
    let stem = pak_path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default();
    let mut order = 0u64;
    if let Some(base) = stem.strip_suffix("_P") {
        let mut version = 1u64;
        if let Some((_, number)) = base.rsplit_once('_') {
            if let Ok(number) = number.parse::<u64>() {
                if number >= 1 {
                    version = number + 1;
                }
            }
        }
        order = 100u64.saturating_mul(version);
    }
    LoadPriority {
        order,
        name: stem.to_lowercase(),
    }
}

pub struct ScanSource {
    pub identity: String,
    pub path: PathBuf,
    pub is_iostore: bool,
    pub signature: (u64, u64),
}

type AssetLister = fn(&Path, bool) -> Result<Vec<String>, String>;

struct ScanResult {
    identity: String,
    signature: (u64, u64),
    keys: Result<Vec<String>, String>,
}

struct CachedAssets {
    signature: (u64, u64),
    keys: Arc<Vec<String>>,
}

/// Reads mod asset lists on a background thread and caches them by file signature.
#[derive(Default)]
pub struct ConflictScanner {
    cache: HashMap<String, CachedAssets>,
    receiver: Option<Receiver<ScanResult>>,
    cancel: Option<Arc<AtomicBool>>,
}

impl ConflictScanner {
    pub fn rescan(&mut self, sources: Vec<ScanSource>, lister: AssetLister) {
        if let Some(cancel) = self.cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.receiver = None;

        let active = sources
            .iter()
            .map(|source| source.identity.clone())
            .collect::<HashSet<_>>();
        self.cache.retain(|identity, _| active.contains(identity));

        let jobs = sources
            .into_iter()
            .filter(|source| {
                self.cache
                    .get(&source.identity)
                    .is_none_or(|cached| cached.signature != source.signature)
            })
            .collect::<Vec<_>>();
        if jobs.is_empty() {
            return;
        }

        let (tx, rx) = channel();
        let cancel = Arc::new(AtomicBool::new(false));
        self.receiver = Some(rx);
        self.cancel = Some(cancel.clone());
        std::thread::spawn(move || {
            for job in jobs {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let keys = lister(&job.path, job.is_iostore).map(|files| {
                    let mut keys = files.iter().map(|file| asset_key(file)).collect::<Vec<_>>();
                    keys.sort_unstable();
                    keys.dedup();
                    keys
                });
                let result = ScanResult {
                    identity: job.identity,
                    signature: job.signature,
                    keys,
                };
                if tx.send(result).is_err() {
                    return;
                }
            }
        });
    }

    /// Applies finished scans. Returns true when the cached asset lists changed.
    pub fn poll(&mut self) -> bool {
        let Some(receiver) = &self.receiver else {
            return false;
        };
        let mut changed = false;
        loop {
            match receiver.try_recv() {
                Ok(result) => {
                    let keys = match result.keys {
                        Ok(keys) => keys,
                        Err(error) => {
                            warn!(error = %error, "Failed to read mod assets for conflict detection");
                            Vec::new()
                        }
                    };
                    self.cache.insert(
                        result.identity,
                        CachedAssets {
                            signature: result.signature,
                            keys: Arc::new(keys),
                        },
                    );
                    changed = true;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.receiver = None;
                    self.cancel = None;
                    break;
                }
            }
        }
        changed
    }

    pub fn is_scanning(&self) -> bool {
        self.receiver.is_some()
    }

    pub fn assets_for(&self, identity: &str, signature: (u64, u64)) -> Option<Arc<Vec<String>>> {
        self.cache
            .get(identity)
            .filter(|cached| cached.signature == signature)
            .map(|cached| cached.keys.clone())
    }
}

pub struct IndexInput {
    pub enabled: bool,
    pub priority: LoadPriority,
    pub keys: Option<Arc<Vec<String>>>,
}

#[derive(Clone, Default)]
pub struct ModConflictSummary {
    /// Other enabled mods that share at least one asset with this mod.
    pub conflicting_mods: Vec<usize>,
    pub shared_assets: usize,
    /// Shared assets where another mod takes precedence.
    pub overridden_assets: usize,
}

pub struct AssetConflict {
    /// Other enabled mods containing the same asset, in load priority order (winner first).
    pub others: Vec<usize>,
    pub winner: usize,
}

/// Maps assets to the enabled mods that contain them. Mod indices refer to the
/// slice passed to [`ConflictIndex::build`].
#[derive(Default)]
pub struct ConflictIndex {
    owners: HashMap<String, Vec<usize>>,
    priorities: Vec<LoadPriority>,
    summaries: Vec<ModConflictSummary>,
}

impl ConflictIndex {
    pub fn build(mods: &[IndexInput]) -> Self {
        let mut owners: HashMap<String, Vec<usize>> = HashMap::new();
        for (idx, input) in mods.iter().enumerate() {
            if !input.enabled {
                continue;
            }
            for key in input.keys.iter().flat_map(|keys| keys.iter()) {
                owners.entry(key.clone()).or_default().push(idx);
            }
        }
        owners.retain(|_, mods| mods.len() > 1);

        let mut index = Self {
            owners,
            priorities: mods.iter().map(|input| input.priority.clone()).collect(),
            summaries: Vec::new(),
        };
        index.summaries = mods
            .iter()
            .enumerate()
            .map(|(idx, input)| index.summarize(idx, input))
            .collect();
        index
    }

    fn summarize(&self, idx: usize, input: &IndexInput) -> ModConflictSummary {
        let mut summary = ModConflictSummary::default();
        let mut mods = HashSet::new();
        for key in input.keys.iter().flat_map(|keys| keys.iter()) {
            let Some(conflict) = self.asset_conflict(idx, key) else {
                continue;
            };
            summary.shared_assets += 1;
            if conflict.winner != idx {
                summary.overridden_assets += 1;
            }
            mods.extend(conflict.others);
        }
        summary.conflicting_mods = mods.into_iter().collect();
        summary
            .conflicting_mods
            .sort_by(|a, b| self.priorities[*b].cmp(&self.priorities[*a]));
        summary
    }

    pub fn asset_conflict(&self, mod_idx: usize, key: &str) -> Option<AssetConflict> {
        let owners = self.owners.get(key)?;
        let mut others = owners
            .iter()
            .copied()
            .filter(|owner| *owner != mod_idx)
            .collect::<Vec<_>>();
        if others.is_empty() {
            return None;
        }
        others.sort_by(|a, b| self.priorities[*b].cmp(&self.priorities[*a]));
        let winner = if self.priorities[mod_idx] > self.priorities[others[0]] {
            mod_idx
        } else {
            others[0]
        };
        Some(AssetConflict { others, winner })
    }

    pub fn summary(&self, mod_idx: usize) -> Option<&ModConflictSummary> {
        self.summaries
            .get(mod_idx)
            .filter(|summary| !summary.conflicting_mods.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pak_and_iostore_paths_share_keys() {
        let iostore = asset_key("/Game/Marvel/Characters/1038/1038304/Meshes/SK_1038_1038304");
        assert_eq!(
            asset_key("Marvel/Content/Marvel/Characters/1038/1038304/Meshes/SK_1038_1038304.uasset"),
            iostore
        );
        assert_eq!(
            asset_key("../../../Marvel/Content/Marvel/Characters/1038/1038304/Meshes/SK_1038_1038304.uexp"),
            iostore
        );
        assert_ne!(asset_key("Marvel/Content/WwiseAudio/a.bnk"), asset_key("Marvel/Content/WwiseAudio/a.wem"));
    }

    #[test]
    fn detects_asset_types() {
        assert_eq!(asset_type("/Game/Marvel/Characters/1038/SK_1038_1038304"), "Skeletal Mesh");
        assert_eq!(asset_type("/Game/X/T_1038304_Body_D"), "Texture");
        assert_eq!(asset_type("/Game/X/MI_1038304_Eyes_01_Inst"), "Material Instance");
        assert_eq!(asset_type("/Game/X/M_Base"), "Material");
        assert_eq!(asset_type("Marvel/Content/X/Textures/Body.uasset"), "Texture");
        assert_eq!(asset_type("Marvel/Content/WwiseAudio/1234.wem"), "Audio");
    }

    #[test]
    fn patch_paks_outrank_plain_paks_and_ties_go_alphabetical() {
        let plain = load_priority(Path::new("zzz.pak"));
        let patch = load_priority(Path::new("aaa_9999999_P.pak"));
        let patch_later = load_priority(Path::new("bbb_9999999_P.bak_repak"));
        assert!(patch > plain);
        assert!(patch_later > patch);
    }

    #[test]
    fn index_picks_highest_priority_winner() {
        let shared = "/game/marvel/characters/1038/sk_1038".to_string();
        let mods = vec![
            IndexInput {
                enabled: true,
                priority: load_priority(Path::new("a_9999999_P.pak")),
                keys: Some(Arc::new(vec![shared.clone(), "/game/only_a".into()])),
            },
            IndexInput {
                enabled: true,
                priority: load_priority(Path::new("b_9999999_P.pak")),
                keys: Some(Arc::new(vec![shared.clone()])),
            },
            IndexInput {
                enabled: false,
                priority: load_priority(Path::new("c_9999999_P.pak")),
                keys: Some(Arc::new(vec![shared.clone()])),
            },
        ];
        let index = ConflictIndex::build(&mods);
        let conflict = index.asset_conflict(0, &shared).unwrap();
        assert_eq!(conflict.others, vec![1]);
        assert_eq!(conflict.winner, 1);
        assert_eq!(index.summary(0).unwrap().overridden_assets, 1);
        assert_eq!(index.summary(1).unwrap().overridden_assets, 0);
        assert!(index.asset_conflict(0, "/game/only_a").is_none());
        // A disabled mod still sees what it would collide with.
        assert_eq!(index.asset_conflict(2, &shared).unwrap().winner, 2);
    }
}
