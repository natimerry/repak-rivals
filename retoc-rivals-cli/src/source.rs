use std::collections::HashSet;
use std::fmt;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct IoStorePackage {
    pub pak: PathBuf,
    pub utoc: PathBuf,
    pub ucas: PathBuf,
}

impl IoStorePackage {
    pub fn stem(&self) -> String {
        self.pak
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("mod")
            .to_string()
    }
}

#[derive(Clone, Debug)]
pub enum PackageSource {
    IoStore(IoStorePackage),
    LegacyPak(PathBuf),
    RawDirectory(PathBuf),
    Archive(PathBuf),
    DirectoryPackages {
        root: PathBuf,
        iostore: Vec<IoStorePackage>,
        legacy_paks: Vec<PathBuf>,
        archives: Vec<PathBuf>,
    },
}

#[derive(Default)]
pub struct DirectoryScan {
    pub iostore: Vec<IoStorePackage>,
    pub legacy_paks: Vec<PathBuf>,
    pub archives: Vec<PathBuf>,
    pub incomplete_iostore: Vec<IncompleteIoStore>,
}

impl DirectoryScan {
    pub fn ensure_complete_iostore(&self) -> Result<(), String> {
        if self.incomplete_iostore.is_empty() {
            return Ok(());
        }
        Err(self
            .incomplete_iostore
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n"))
    }
}

pub struct IncompleteIoStore {
    pub stem: PathBuf,
    missing_filenames: Vec<String>,
}

impl fmt::Display for IncompleteIoStore {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            formatter,
            "Incomplete IoStore set {} (missing {})",
            self.stem.display(),
            self.missing_filenames.join(", ")
        )
    }
}

pub fn classify_path(path: &Path) -> Result<PackageSource, String> {
    if path.is_dir() {
        if has_uasset(path) {
            return Ok(PackageSource::RawDirectory(path.to_path_buf()));
        }
        let scan = scan_directory_packages(path, None);
        scan.ensure_complete_iostore()?;
        if !scan.iostore.is_empty() || !scan.legacy_paks.is_empty() || !scan.archives.is_empty() {
            return Ok(PackageSource::DirectoryPackages {
                root: path.to_path_buf(),
                iostore: scan.iostore,
                legacy_paks: scan.legacy_paks,
                archives: scan.archives,
            });
        }
        return Ok(PackageSource::RawDirectory(path.to_path_buf()));
    }

    let ext = lower_ext(path);
    if matches!(ext.as_deref(), Some("7z" | "rar" | "zip")) {
        return Ok(PackageSource::Archive(path.to_path_buf()));
    }

    if matches!(ext.as_deref(), Some("pak" | "utoc" | "ucas")) {
        return classify_package_file(path).map_err(|error| error.to_string());
    }

    Err(format!("Unsupported input: {}", path.display()))
}

fn classify_package_file(path: &Path) -> Result<PackageSource, IncompleteIoStore> {
    let pak = companion_path(path, "pak");
    let utoc = companion_path(path, "utoc");
    let ucas = companion_path(path, "ucas");

    match (pak, utoc, ucas) {
        (Some(pak), Some(utoc), Some(ucas)) => {
            Ok(PackageSource::IoStore(IoStorePackage { pak, utoc, ucas }))
        }
        (Some(pak), None, None) if lower_ext(path).as_deref() == Some("pak") => {
            Ok(PackageSource::LegacyPak(pak))
        }
        (pak, utoc, ucas) => {
            let representative = pak
                .as_deref()
                .or(utoc.as_deref())
                .or(ucas.as_deref())
                .unwrap_or(path);
            let missing_filenames = [("pak", &pak), ("utoc", &utoc), ("ucas", &ucas)]
                .into_iter()
                .filter(|(_, companion)| companion.is_none())
                .map(|(extension, _)| {
                    representative
                        .with_extension(extension)
                        .file_name()
                        .unwrap_or_default()
                        .to_string_lossy()
                        .into_owned()
                })
                .collect();
            Err(IncompleteIoStore {
                stem: representative.with_extension(""),
                missing_filenames,
            })
        }
    }
}

pub fn scan_directory_packages(dir: &Path, excluded_subtree: Option<&Path>) -> DirectoryScan {
    let mut seen_iostore = HashSet::new();
    let mut seen_incomplete_iostore = HashSet::new();
    let mut scan = DirectoryScan::default();

    for entry in WalkDir::new(dir)
        .into_iter()
        .filter_entry(|entry| Some(entry.path()) != excluded_subtree)
        .filter_map(Result::ok)
    {
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if matches!(lower_ext(path).as_deref(), Some("7z" | "rar" | "zip")) {
            scan.archives.push(path.to_path_buf());
            continue;
        }

        if !matches!(lower_ext(path).as_deref(), Some("pak" | "utoc" | "ucas")) {
            continue;
        }

        match classify_package_file(path) {
            Ok(PackageSource::IoStore(pkg)) => {
                if seen_iostore.insert(pkg.utoc.clone()) {
                    scan.iostore.push(pkg);
                }
            }
            Ok(PackageSource::LegacyPak(pak)) => {
                scan.legacy_paks.push(pak);
            }
            Err(error) => {
                if seen_incomplete_iostore.insert(error.stem.clone()) {
                    scan.incomplete_iostore.push(error);
                }
            }
            _ => {}
        }
    }

    scan.iostore.sort_by(|a, b| a.utoc.cmp(&b.utoc));
    scan.legacy_paks.sort();
    scan.legacy_paks.dedup();
    scan.archives.sort();
    scan.archives.dedup();
    scan.incomplete_iostore.sort_by(|a, b| a.stem.cmp(&b.stem));
    scan
}

fn has_uasset(dir: &Path) -> bool {
    WalkDir::new(dir)
        .into_iter()
        .filter_map(Result::ok)
        .any(|entry| {
            entry.file_type().is_file()
                && entry
                    .path()
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("uasset"))
        })
}

fn lower_ext(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|ext| ext.to_str())
        .map(|ext| ext.to_ascii_lowercase())
}

fn companion_path(path: &Path, wanted_ext: &str) -> Option<PathBuf> {
    let stem = path.file_stem()?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));

    let mut differently_cased = None;
    if let Ok(entries) = std::fs::read_dir(parent) {
        for entry in entries.flatten() {
            let path = entry.path();
            let matches_ext = path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case(wanted_ext));
            let Some(entry_stem) = path.file_stem().filter(|_| matches_ext) else {
                continue;
            };
            if entry_stem.eq_ignore_ascii_case(stem) && path.is_file() {
                if entry_stem == stem {
                    return Some(path);
                }
                differently_cased = Some(path);
            }
        }
    }

    // Only accept a differently cased stem when the filesystem resolves the requested name.
    let candidate = path.with_extension(wanted_ext);
    candidate
        .is_file()
        .then(|| differently_cased.unwrap_or(candidate))
}
