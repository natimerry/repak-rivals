pub mod archives;
pub mod iotoc;
pub mod pak_files;

use crate::install_mod::InstallableMod;
use iotoc::{convert_directory_to_iostore, to_legacy_uasset_fast_with_progress};
use pak_files::{create_repak_from_pak, rewrite_unsupported_companion_pak};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::sync::{Mutex, OnceLock};
use tracing::{error, info, instrument, warn};

const MOD_NAME_SUFFIX: &str = "_9999999_P";
static KAWAII_RUNTIME_ERROR_SENDER: OnceLock<Mutex<Option<Sender<String>>>> = OnceLock::new();

pub fn register_kawaii_runtime_error_sender(sender: Sender<String>) {
    let slot = KAWAII_RUNTIME_ERROR_SENDER.get_or_init(|| Mutex::new(None));
    if let Ok(mut slot) = slot.lock() {
        *slot = Some(sender);
    }
}

pub(crate) fn ensure_mod_name_suffix(name: &str) -> String {
    let has_priority_suffix = name
        .strip_suffix("_P")
        .and_then(|name_without_p| name_without_p.rsplit_once('_'))
        .is_some_and(|(_, priority)| {
            !priority.is_empty() && priority.bytes().all(|byte| byte.is_ascii_digit())
        });

    if has_priority_suffix {
        name.to_string()
    } else {
        format!("{name}{MOD_NAME_SUFFIX}")
    }
}

#[cfg(all(windows, not(debug_assertions)))]
fn show_to_legacy_console() {
    if crate::has_attached_console() {
        crate::redirect_stdio();
    }
}

#[cfg(all(windows, not(debug_assertions)))]
fn close_to_legacy_console() {
    // Keep the release progress console alive for the process. Closing between
    // per-mod to-legacy calls causes Windows to allocate a new console each time.
}

fn backup_existing_mod_files(
    mod_directory: &Path,
    normalized_mod_name: &str,
    current_pak_path: &Path,
) -> std::io::Result<()> {
    let paths = [
        current_pak_path.to_path_buf(),
        mod_directory.join(format!("{normalized_mod_name}.utoc")),
        mod_directory.join(format!("{normalized_mod_name}.ucas")),
    ];
    for path in paths {
        if !path.exists() {
            continue;
        }

        let file_name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(normalized_mod_name);
        let mut backup = path.with_file_name(format!("{file_name}.rebak"));
        let mut suffix = 1usize;
        while backup.exists() {
            backup = path.with_file_name(format!("{file_name}.{suffix}.rebak"));
            suffix += 1;
        }
        std::fs::rename(&path, &backup)?;
    }

    Ok(())
}

fn copy_fixed_iostore_files(
    from_dir: &Path,
    mod_directory: &Path,
    normalized_mod_name: &str,
    target_pak_path: &Path,
) -> std::io::Result<()> {
    let files = [
        (
            from_dir.join(format!("{normalized_mod_name}.pak")),
            target_pak_path.to_path_buf(),
        ),
        (
            from_dir.join(format!("{normalized_mod_name}.utoc")),
            mod_directory.join(format!("{normalized_mod_name}.utoc")),
        ),
        (
            from_dir.join(format!("{normalized_mod_name}.ucas")),
            mod_directory.join(format!("{normalized_mod_name}.ucas")),
        ),
    ];

    copy_iostore_files(files)
}

fn copy_iostore_files(files: [(PathBuf, PathBuf); 3]) -> std::io::Result<()> {
    // Validate the complete source set before touching the destination.
    for (source, _) in &files {
        if !source.is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("Missing IoStore file {}", source.display()),
            ));
        }
    }

    for (source, target) in files {
        copy_install_file(&source, &target)?;
    }

    Ok(())
}

pub fn show_kawaii_error_dialog_if_relevant(error: &str) -> bool {
    let lower = error.to_ascii_lowercase();
    let looks_like_kawaii_runtime_error = lower.contains("kawaii")
        && (lower.contains(".net")
            || lower.contains("dotnet")
            || lower.contains("hostfxr")
            || lower.contains("managed dll binding")
            || lower.contains("runtime"));

    if !looks_like_kawaii_runtime_error {
        return false;
    }

    if let Some(slot) = KAWAII_RUNTIME_ERROR_SENDER.get() {
        if let Ok(slot) = slot.lock() {
            if let Some(sender) = slot.as_ref() {
                if sender.send(error.to_string()).is_ok() {
                    return true;
                }
            }
        }
    }

    rfd::MessageDialog::new()
        .set_buttons(rfd::MessageButtons::Ok)
        .set_level(rfd::MessageLevel::Error)
        .set_title("KawaiiPhysics needs .NET")
        .set_description(format!(
            "KawaiiPhysics could not start.\n\n{}\n\nOriginal error:\n{}",
            retoc::kawaii_physics_dependency_message(),
            error
        ))
        .show();

    true
}

pub(crate) fn show_mod_patch_error(error: &str) {
    if !cfg!(test) && !show_kawaii_error_dialog_if_relevant(error) {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("Mod patch failed")
            .set_description(error)
            .show();
    }
}

fn repack_iostore_via_fast_extract(
    installable_mod: &InstallableMod,
    output_mod_dir: &Path,
    source_mods_dir: &Path,
    installed_mods_ptr: Arc<AtomicI32>,
    chunkdir: &Option<PathBuf>,
    kawaii_physics_usmap: &Option<PathBuf>,
    kawaii_porter: bool,
    patch_default_hidden_materials: bool,
    default_hidden_material_bitmaps: Option<&[u64]>,
) -> Result<(), repak::Error> {
    if !kawaii_porter && !patch_default_hidden_materials && default_hidden_material_bitmaps.is_none()
    {
        if iotoc::repack_iostore_direct(installable_mod, output_mod_dir, installed_mods_ptr.clone())? {
            return Ok(());
        }
    }
    let chunkdir = chunkdir.clone().ok_or_else(|| {
        repak::Error::Io(std::io::Error::other(
            "Cannot repack IoStore mod without detected game Paks directory",
        ))
    })?;

    let extract_temp = tempfile::tempdir().map_err(repak::Error::Io)?;
    let vanilla_reference_dir = (installable_mod.experimental_fixes && patch_default_hidden_materials)
        .then(|| extract_temp.path().join("vanilla"));
    let mod_output = extract_temp.path().join("mod");
    #[cfg(all(windows, not(debug_assertions)))]
    show_to_legacy_console();
    let extract_result = to_legacy_uasset_fast_with_progress(
        installable_mod.mod_path.clone(),
        mod_output.clone(),
        source_mods_dir.to_path_buf(),
        chunkdir.clone(),
        vanilla_reference_dir.clone(),
        installed_mods_ptr.clone(),
        installable_mod.total_files,
    );
    #[cfg(all(windows, not(debug_assertions)))]
    close_to_legacy_console();
    extract_result?;

    let extracted_dir = mod_output.join(
        installable_mod
            .mod_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or(&installable_mod.mod_name),
    );
    let mut fixed_mod = installable_mod.clone();
    fixed_mod.is_dir = true;
    // This is still an IoStore mod even though its extracted staging input is a
    // directory. Keeping that distinction prevents audio/movie IoStore mods
    // from being converted into legacy pak-only mods during a rebuild.
    fixed_mod.iostore = true;
    fixed_mod.repak = false;
    fixed_mod.kawaii_porter = kawaii_porter;
    fixed_mod.default_hidden_material_patch = patch_default_hidden_materials;
    fixed_mod.mod_path = extracted_dir.clone();
    fixed_mod.reader = None;
    let mut output = output_mod_dir.to_path_buf();
    if let Some(vanilla_dir) = vanilla_reference_dir {
        fixed_mod.repair_inputs = Some(retoc::RepairInputs {
            vanilla_dir,
            source: installable_mod.mod_path.with_extension("utoc"),
            game: iotoc::collect_fast_to_legacy_inputs([], &chunkdir)?,
        });
        // Drag-and-drop can target an existing mod. Finish validation before replacing it.
        output = extract_temp.path().join("validated");
        std::fs::create_dir(&output).map_err(repak::Error::Io)?;
    }

    convert_directory_to_iostore(
        &fixed_mod,
        output.clone(),
        extracted_dir,
        installed_mods_ptr,
        kawaii_physics_usmap.clone(),
        kawaii_porter,
        patch_default_hidden_materials,
        default_hidden_material_bitmaps,
    )?;

    if fixed_mod.repair_inputs.is_some() {
        let name = ensure_mod_name_suffix(&fixed_mod.mod_name);
        copy_fixed_iostore_files(
            &output,
            output_mod_dir,
            &name,
            &output_mod_dir.join(format!("{name}.pak")),
        )
        .map_err(repak::Error::Io)?;
    }
    Ok(())
}

pub fn fix_installed_iostore_kawaii_physics(
    installable_mod: &InstallableMod,
    mod_directory: &Path,
    installed_mods_ptr: Arc<AtomicI32>,
    chunkdir: &Option<PathBuf>,
    kawaii_physics_usmap: &Option<PathBuf>,
    make_backups: bool,
) -> Result<(), repak::Error> {
    let output_temp = tempfile::tempdir().map_err(repak::Error::Io)?;
    let source_mods_dir = installable_mod.mod_path.parent().unwrap_or(mod_directory);
    repack_iostore_via_fast_extract(
        installable_mod,
        output_temp.path(),
        source_mods_dir,
        installed_mods_ptr,
        chunkdir,
        kawaii_physics_usmap,
        true,
        false,
        None,
    )?;

    let target_mod_directory = installable_mod.mod_path.parent().unwrap_or(mod_directory);

    if make_backups {
        backup_existing_mod_files(
            target_mod_directory,
            &installable_mod.mod_name,
            &installable_mod.mod_path,
        )
        .map_err(repak::Error::Io)?;
    }

    copy_fixed_iostore_files(
        output_temp.path(),
        target_mod_directory,
        &installable_mod.mod_name,
        &installable_mod.mod_path,
    )
    .map_err(repak::Error::Io)?;

    Ok(())
}

pub fn patch_installed_iostore_default_hidden_materials(
    installable_mod: &InstallableMod,
    mod_directory: &Path,
    installed_mods_ptr: Arc<AtomicI32>,
    chunkdir: &Option<PathBuf>,
    kawaii_physics_usmap: &Option<PathBuf>,
    default_hidden_material_bitmaps: Option<&[u64]>,
    make_backups: bool,
) -> Result<(), repak::Error> {
    let output_temp = tempfile::tempdir().map_err(repak::Error::Io)?;
    let source_mods_dir = installable_mod.mod_path.parent().unwrap_or(mod_directory);
    repack_iostore_via_fast_extract(
        installable_mod,
        output_temp.path(),
        source_mods_dir,
        installed_mods_ptr,
        chunkdir,
        kawaii_physics_usmap,
        false,
        true,
        default_hidden_material_bitmaps,
    )?;

    let target_mod_directory = installable_mod.mod_path.parent().unwrap_or(mod_directory);

    if make_backups {
        backup_existing_mod_files(
            target_mod_directory,
            &installable_mod.mod_name,
            &installable_mod.mod_path,
        )
        .map_err(repak::Error::Io)?;
    }

    copy_fixed_iostore_files(
        output_temp.path(),
        target_mod_directory,
        &installable_mod.mod_name,
        &installable_mod.mod_path,
    )
    .map_err(repak::Error::Io)?;

    Ok(())
}

pub fn encrypt_installed_iostore_mod(
    installable_mod: &InstallableMod,
    mod_directory: &Path,
    installed_mods_ptr: Arc<AtomicI32>,
    chunkdir: &Option<PathBuf>,
    make_backups: bool,
) -> Result<(), repak::Error> {
    let output_temp = tempfile::tempdir().map_err(repak::Error::Io)?;
    let source_mods_dir = installable_mod.mod_path.parent().unwrap_or(mod_directory);
    repack_iostore_via_fast_extract(
        installable_mod,
        output_temp.path(),
        source_mods_dir,
        installed_mods_ptr,
        chunkdir,
        &None,
        false,
        false,
        None,
    )?;

    let target_mod_directory = installable_mod.mod_path.parent().unwrap_or(mod_directory);

    if make_backups {
        backup_existing_mod_files(
            target_mod_directory,
            &installable_mod.mod_name,
            &installable_mod.mod_path,
        )
        .map_err(repak::Error::Io)?;
    }

    copy_fixed_iostore_files(
        output_temp.path(),
        target_mod_directory,
        &installable_mod.mod_name,
        &installable_mod.mod_path,
    )
    .map_err(repak::Error::Io)?;

    Ok(())
}

#[derive(Debug)]
pub(crate) struct InstallResult {
    pub(crate) mod_name: String,
    pub(crate) outcome: InstallOutcome,
}

#[derive(Debug)]
pub(crate) enum InstallOutcome {
    Installed,
    Failed(String),
    Skipped,
    Cancelled,
}

#[instrument(
    skip_all,
    fields(
        queued_mods = mods.len(),
        has_chunkdir = chunkdir.is_some(),
        has_kawaii_physics_usmap = kawaii_physics_usmap.is_some(),
        mod_directory_exists = mod_directory.exists()
    )
)]
pub(crate) fn install_mods_in_viewport(
    mods: &mut [InstallableMod],
    mod_directory: &Path,
    installed_mods_ptr: Arc<AtomicI32>,
    stop_thread: &AtomicBool,
    chunkdir: &Option<PathBuf>,
    kawaii_physics_usmap: &Option<PathBuf>,
) -> Vec<InstallResult> {
    info!("Installing queued mods");
    let results = mods
        .iter_mut()
        .map(|installable_mod| {
            let mod_name = installable_mod.mod_name.clone();
            let outcome = if !installable_mod.enabled {
                info!(%mod_name, "Skipping disabled mod");
                InstallOutcome::Skipped
            } else if stop_thread.load(Ordering::SeqCst) {
                info!(%mod_name, "Skipping mod because installation was cancelled");
                InstallOutcome::Cancelled
            } else {
                match install_mod(
                    installable_mod,
                    mod_directory,
                    &installed_mods_ptr,
                    chunkdir,
                    kawaii_physics_usmap,
                ) {
                    Ok(()) => InstallOutcome::Installed,
                    Err(message) => {
                        if installable_mod.repak || installable_mod.is_dir {
                            show_kawaii_error_dialog_if_relevant(&message);
                        }
                        error!(%mod_name, error = %message, "Install failed");
                        InstallOutcome::Failed(message)
                    }
                }
            };
            InstallResult { mod_name, outcome }
        })
        .collect();
    info!("Install worker finished");
    results
}

fn install_mod(
    installable_mod: &mut InstallableMod,
    mod_directory: &Path,
    installed_mods_ptr: &Arc<AtomicI32>,
    chunkdir: &Option<PathBuf>,
    kawaii_physics_usmap: &Option<PathBuf>,
) -> Result<(), String> {
    installable_mod.mod_name = ensure_mod_name_suffix(&installable_mod.mod_name);

    if installable_mod.iostore && installable_mod.repak {
        let source_mods_dir = installable_mod
            .mod_path
            .parent()
            .unwrap_or_else(|| Path::new(""));
        info!(mod_name = %installable_mod.mod_name, "Repacking IoStore mod via fast extraction");
        return repack_iostore_via_fast_extract(
            installable_mod,
            mod_directory,
            source_mods_dir,
            installed_mods_ptr.clone(),
            chunkdir,
            kawaii_physics_usmap,
            installable_mod.kawaii_porter,
            installable_mod.default_hidden_material_patch,
            None,
        )
        .map_err(|error| format!("Could not repack IoStore mod: {error}"));
    }

    let normalized_mod_name = &installable_mod.mod_name;
    if installable_mod.iostore {
        info!(mod_name = %normalized_mod_name, "Copying IoStore mod");
        let files = ["pak", "utoc", "ucas"].map(|extension| {
            let source = installable_mod.mod_path.with_extension(extension);
            let target = mod_directory.join(format!("{normalized_mod_name}.{extension}"));
            (source, target)
        });
        copy_iostore_files(files).map_err(|error| error.to_string())?;

        let installed_pak = mod_directory.join(format!("{normalized_mod_name}.pak"));
        let rewritten = rewrite_unsupported_companion_pak(&installed_pak)
            .map_err(|error| format!("Could not rewrite {}: {error}", installed_pak.display()))?;
        if rewritten {
            info!(mod_name = %normalized_mod_name, "Rewrote installed companion pak without unsupported entries");
        }
    } else {
        let unnamed_entries = installable_mod
            .reader
            .as_ref()
            .map_or(0, |reader| reader.unresolved_path_hashes().len());
        if installable_mod.repak && unnamed_entries > 0 {
            // Repacking extracts entries by name and would drop the unnamed entries.
            warn!(mod_name = %normalized_mod_name, unnamed_entries, "Pak has entries that could not be named; copying it as-is");
            installable_mod.repak = false;
        }

        if installable_mod.repak {
            info!(mod_name = %normalized_mod_name, "Repacking mod");
            return create_repak_from_pak(
                installable_mod,
                mod_directory.to_path_buf(),
                installed_mods_ptr.clone(),
                kawaii_physics_usmap,
                installable_mod.kawaii_porter,
                installable_mod.default_hidden_material_patch,
                None,
            )
            .map_err(|error| format!("Could not repack mod: {error}"));
        }

        if installable_mod.is_dir {
            return convert_directory_to_iostore(
                installable_mod,
                mod_directory.to_path_buf(),
                installable_mod.mod_path.clone(),
                installed_mods_ptr.clone(),
                kawaii_physics_usmap.clone(),
                installable_mod.kawaii_porter,
                installable_mod.default_hidden_material_patch,
                None,
            )
            .map_err(|error| format!("Could not convert directory: {error}"));
        }

        info!(mod_name = %normalized_mod_name, "Copying pak mod directly");
        let target = mod_directory.join(format!("{normalized_mod_name}.pak"));
        copy_install_file(&installable_mod.mod_path, &target).map_err(|error| error.to_string())?;
    }

    installed_mods_ptr.fetch_add(
        installable_mod.total_files.max(1).min(i32::MAX as usize) as i32,
        Ordering::SeqCst,
    );
    Ok(())
}

fn copy_install_file(source: &Path, target: &Path) -> std::io::Result<()> {
    std::fs::copy(source, target).map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!(
                "Could not copy {} to {}: {error}",
                source.display(),
                target.display()
            ),
        )
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{backup_existing_mod_files, copy_fixed_iostore_files, ensure_mod_name_suffix};

    #[test]
    fn mixed_install_batch_continues_after_a_copy_failure() {
        use super::*;

        let input = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let mut mods = ["First mod", "Missing mod", "Last mod"].map(|name| InstallableMod {
            mod_name: name.to_string(),
            mod_path: input.path().join(format!("{name}.pak")),
            ..Default::default()
        });
        std::fs::write(&mods[0].mod_path, b"first pak").unwrap();
        std::fs::write(&mods[2].mod_path, b"last pak").unwrap();

        let results = install_mods_in_viewport(
            &mut mods,
            output.path(),
            Arc::new(AtomicI32::new(0)),
            &AtomicBool::new(false),
            &None,
            &None,
        );

        assert_eq!(results.len(), 3);
        assert_eq!(results[0].mod_name, "First mod");
        assert!(matches!(results[0].outcome, InstallOutcome::Installed));
        assert_eq!(results[1].mod_name, "Missing mod");
        assert!(matches!(
            &results[1].outcome,
            InstallOutcome::Failed(message) if message.contains("Missing mod.pak")
        ));
        assert_eq!(results[2].mod_name, "Last mod");
        assert!(matches!(results[2].outcome, InstallOutcome::Installed));

        assert_eq!(
            std::fs::read(output.path().join("First mod_9999999_P.pak")).unwrap(),
            b"first pak"
        );
        assert!(!output.path().join("Missing mod_9999999_P.pak").exists());
        assert_eq!(
            std::fs::read(output.path().join("Last mod_9999999_P.pak")).unwrap(),
            b"last pak"
        );
    }

    #[test]
    fn incomplete_iostore_install_reports_the_missing_companion_before_copying() {
        use super::*;

        let input = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let pak = input.path().join("Example.pak");
        std::fs::write(&pak, b"pak").unwrap();
        std::fs::write(pak.with_extension("utoc"), b"utoc").unwrap();
        let mut mods = [InstallableMod {
            mod_name: "Example".into(),
            mod_path: pak,
            iostore: true,
            ..Default::default()
        }];

        let results = install_mods_in_viewport(
            &mut mods,
            output.path(),
            Arc::new(AtomicI32::new(0)),
            &AtomicBool::new(false),
            &None,
            &None,
        );

        assert!(matches!(
            &results[0].outcome,
            InstallOutcome::Failed(message) if message.contains("Example.ucas")
        ));
        assert_eq!(output.path().read_dir().unwrap().count(), 0);
    }

    /// Real GUI pipeline and logging, writing only to temporary output directories.
    #[test]
    #[ignore = "requires RETOC_BENCH_MOD, RETOC_BENCH_GAME and RETOC_BENCH_USMAP"]
    fn benchmark_iostore_workflow() {
        use super::*;
        let input = PathBuf::from(std::env::var_os("RETOC_BENCH_MOD").expect("RETOC_BENCH_MOD"));
        let game = PathBuf::from(std::env::var_os("RETOC_BENCH_GAME").expect("RETOC_BENCH_GAME"));
        let usmap = PathBuf::from(std::env::var_os("RETOC_BENCH_USMAP").expect("RETOC_BENCH_USMAP"));
        let logs = tempfile::tempdir().unwrap();
        let _guard = crate::init_tracing(&logs.path().join("benchmark.log"));
        let expected = crate::utoc_utils::read_utoc_package_names(&input.with_extension("utoc")).unwrap();
        for (run, patches) in [true, true, false].into_iter().enumerate() {
            let output = tempfile::tempdir().unwrap();
            let installable = InstallableMod {
                mod_name: input.file_stem().unwrap().to_string_lossy().into_owned(),
                mod_path: input.clone(), iostore: true, repak: true, encrypted: true,
                kawaii_porter: patches, default_hidden_material_patch: patches,
                mount_point: "../../../".into(), path_hash_seed: "00000000".into(),
                total_files: expected.len(), ..Default::default()
            };
            let start = std::time::Instant::now();
            repack_iostore_via_fast_extract(&installable, output.path(), input.parent().unwrap(),
                Arc::new(AtomicI32::new(0)), &Some(game.clone()), &Some(usmap.clone()), patches, patches, None).unwrap();
            println!("WORKFLOW_BENCH run={} patches={} encrypted=true elapsed_ms={}", run + 1, patches, start.elapsed().as_millis());
            let utoc = output.path().join(format!("{}.utoc", ensure_mod_name_suffix(&installable.mod_name)));
            let mut actual = crate::utoc_utils::read_utoc_package_names(&utoc).unwrap();
            let mut expected = expected.clone();
            actual.sort(); expected.sort();
            assert_eq!(actual, expected);
            assert!(crate::utoc_utils::is_iostore_obfuscated(&utoc).unwrap());
        }
    }

    #[test]
    #[ignore = "requires RETOC_BENCH_MOD, RETOC_BENCH_GAME, RETOC_BENCH_USMAP and a new RETOC_VANILLA_OUT"]
    fn vanilla_reference_iostore_workflow() {
        use super::*;
        let env = |name: &str| PathBuf::from(std::env::var_os(name).expect(name));
        let input = env("RETOC_BENCH_MOD");
        let game = Some(env("RETOC_BENCH_GAME"));
        let usmap = Some(env("RETOC_BENCH_USMAP"));
        let output = env("RETOC_VANILLA_OUT");
        std::fs::create_dir(&output).unwrap();
        let original = crate::utoc_utils::read_utoc_package_names(&input.with_extension("utoc")).unwrap();
        let mut installable = InstallableMod {
            mod_name: input.file_stem().unwrap().to_string_lossy().into_owned(),
            mod_path: input.clone(),
            iostore: true,
            mount_point: "../../../".into(),
            path_hash_seed: "00000000".into(),
            total_files: original.len(),
            ..Default::default()
        };
        let progress = Arc::new(AtomicI32::new(0));
        if std::env::var_os("RETOC_TEST_INSTALL").is_some() {
            installable.set_experimental_fixes(true);
            let results = install_mods_in_viewport(
                std::slice::from_mut(&mut installable), &output, progress,
                &AtomicBool::new(false), &game, &usmap,
            );
            assert!(matches!(results[0].outcome, InstallOutcome::Installed), "{results:?}");
        } else {
            for ext in ["pak", "utoc", "ucas"] {
                let source = input.with_extension(ext);
                std::fs::copy(&source, output.join(source.file_name().unwrap())).unwrap();
            }
            installable.mod_path = output.join(input.file_name().unwrap());
            installable.experimental_fixes = true;
            patch_installed_iostore_default_hidden_materials(
                &installable, &output, progress, &game, &usmap, None, true,
            ).unwrap();
            for ext in ["pak", "utoc", "ucas"] {
                let backup = output.join(format!("{}.{ext}.rebak", installable.mod_name));
                assert_eq!(std::fs::read(backup).unwrap(), std::fs::read(input.with_extension(ext)).unwrap());
            }
        }
        let utoc = output.join(format!("{}.utoc", installable.mod_name));
        let actual = crate::utoc_utils::read_utoc_package_names(&utoc).unwrap();
        assert!(original.iter().all(|name| actual.contains(name)));
        assert_eq!(std::fs::read_dir(&output).unwrap().flatten()
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "pak")).count(), 1);
        println!("Packages: {} -> {}", original.len(), actual.len());
    }

    #[test]
    fn existing_numeric_priority_suffix_is_preserved() {
        assert_eq!(
            ensure_mod_name_suffix("z_HobbyR34_LunaSnow_DiscoPopNude_9999998_P"),
            "z_HobbyR34_LunaSnow_DiscoPopNude_9999998_P"
        );
        assert_eq!(
            ensure_mod_name_suffix("ordinary_mod_9999999_P"),
            "ordinary_mod_9999999_P"
        );
        assert_eq!(
            ensure_mod_name_suffix("ordinary_mod"),
            "ordinary_mod_9999999_P"
        );
    }

    #[test]
    fn rebuilding_a_disabled_iostore_mod_keeps_it_disabled() {
        let target = tempfile::tempdir().unwrap();
        let replacement = tempfile::tempdir().unwrap();
        let name = "nested_mod_9999999_P";
        let disabled_pak = target.path().join(format!("{name}.bak_repak"));

        std::fs::write(&disabled_pak, b"old pak").unwrap();
        std::fs::write(target.path().join(format!("{name}.utoc")), b"old utoc").unwrap();
        std::fs::write(target.path().join(format!("{name}.ucas")), b"old ucas").unwrap();
        std::fs::write(replacement.path().join(format!("{name}.pak")), b"new pak").unwrap();
        std::fs::write(replacement.path().join(format!("{name}.utoc")), b"new utoc").unwrap();
        std::fs::write(replacement.path().join(format!("{name}.ucas")), b"new ucas").unwrap();

        backup_existing_mod_files(target.path(), name, &disabled_pak).unwrap();
        copy_fixed_iostore_files(replacement.path(), target.path(), name, &disabled_pak).unwrap();

        assert_eq!(std::fs::read(&disabled_pak).unwrap(), b"new pak");
        assert!(!target.path().join(format!("{name}.pak")).exists());
        assert_eq!(
            std::fs::read(target.path().join(format!("{name}.bak_repak.rebak"))).unwrap(),
            b"old pak"
        );
        assert_eq!(
            std::fs::read(target.path().join(format!("{name}.utoc"))).unwrap(),
            b"new utoc"
        );
    }

    #[test]
    fn missing_rebuilt_iostore_companion_is_an_error() {
        let target = tempfile::tempdir().unwrap();
        let replacement = tempfile::tempdir().unwrap();
        let name = "incomplete_mod_9999998_P";

        std::fs::write(replacement.path().join(format!("{name}.pak")), b"new pak").unwrap();
        std::fs::write(replacement.path().join(format!("{name}.utoc")), b"new utoc").unwrap();

        let error = copy_fixed_iostore_files(
            replacement.path(),
            target.path(),
            name,
            &target.path().join(format!("{name}.pak")),
        )
        .unwrap_err();

        assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
        assert!(error.to_string().contains(&format!("{name}.ucas")));
        assert!(!target.path().join(format!("{name}.pak")).exists());
    }
}
