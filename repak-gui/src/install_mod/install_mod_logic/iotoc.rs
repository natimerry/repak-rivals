use super::ensure_mod_name_suffix;
use crate::install_mod::install_mod_logic::pak_files::repak_dir;
use crate::install_mod::{InstallableMod, AES_KEY};
use crate::utils::collect_files;
use repak::Version;
use retoc::*;
use std::collections::HashSet;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::Arc;
use tracing::{debug, info, instrument};
use walkdir::WalkDir;

struct TracingRetocLogProvider {
    installed_assets: Arc<AtomicI32>,
    base_progress: i32,
    phase_units: i32,
    max_position: AtomicI32,
}

impl retoc::LogProvider for TracingRetocLogProvider {
    fn log(&self, msg: &str) {
        if msg.starts_with("[MaterialTags]") {
            debug!(target: "retoc", "{}", msg);
        } else {
            info!(target: "retoc", "{}", msg);
        }
    }

    fn progress(&self, position: u64, length: u64) {
        let position = scale_phase_progress(position, length, self.phase_units);
        let previous_max = self.max_position.fetch_max(position, Ordering::SeqCst);
        let position = previous_max.max(position);
        let progress = self.base_progress.saturating_add(position);
        self.installed_assets.fetch_max(progress, Ordering::SeqCst);
    }
}

struct TracingOnlyRetocLogProvider;

impl retoc::LogProvider for TracingOnlyRetocLogProvider {
    fn log(&self, msg: &str) {
        if msg.starts_with("[MaterialTags]") {
            debug!(target: "retoc", "{}", msg);
        } else {
            info!(target: "retoc", "{}", msg);
        }
    }
}

fn progress_units(total_files: usize) -> i32 {
    total_files.max(1).min(i32::MAX as usize) as i32
}

fn scale_phase_progress(position: u64, length: u64, phase_units: i32) -> i32 {
    let phase_units = phase_units.max(0) as u64;
    if phase_units == 0 {
        return 0;
    }

    let length = length.max(1);
    let position = position.min(length);
    let scaled = if position == 0 {
        0
    } else {
        position
            .saturating_mul(phase_units)
            .saturating_add(length - 1)
            / length
    };

    scaled.min(i32::MAX as u64) as i32
}

fn finish_progress_phase(progress: &AtomicI32, base_progress: i32, phase_units: i32) {
    progress.fetch_max(base_progress.saturating_add(phase_units), Ordering::SeqCst);
}

fn resolve_package_filter_path(package_name: &str) -> Option<String> {
    let package_name = package_name.trim().replace('\\', "/");
    if package_name.is_empty() {
        return None;
    }

    if package_name.starts_with("../../../") {
        return Some(package_name);
    }

    if let Some(rest) = package_name.strip_prefix("/Game/") {
        return Some(format!("../../../Marvel/Content/{rest}"));
    }

    if package_name == "/Game" {
        return Some("../../../Marvel/Content".to_string());
    }

    if let Some(rest) = package_name.strip_prefix("/Engine/") {
        return Some(format!("../../../Engine/Content/{rest}"));
    }

    if package_name == "/Engine" {
        return Some("../../../Engine/Content".to_string());
    }

    Some(package_name.trim_start_matches('/').to_string())
}

fn build_to_legacy_filter(utoc_path: PathBuf, config: Arc<retoc::Config>) -> Vec<String> {
    action_manifest(ActionManifest::new(utoc_path), config)
        .map(|ops| {
            let mut set = HashSet::new();

            for entry in &ops.oplog.entries {
                let Some(package_data) = entry.packagedata.first() else {
                    continue;
                };
                let package_path = package_data.filename.trim();
                if let Some(filter_path) = resolve_package_filter_path(package_path) {
                    set.insert(filter_path);
                }
            }

            set.into_iter().collect()
        })
        .unwrap_or_default()
}

pub(crate) fn to_legacy_config() -> Result<Arc<retoc::Config>, repak::Error> {
    let mut config = retoc::Config {
        container_header_version_override: None,
        ..Default::default()
    };
    let aes_toc =
        retoc::AesKey::from_str("0C263D8C22DCB085894899C3A3796383E9BF9DE0CBFB08C9BF2DEF2E84F29D74")
            .map_err(|e| {
                repak::Error::Io(std::io::Error::other(format!(
                    "Failed to parse AES key: {e}"
                )))
            })?;
    config.aes_keys.insert(retoc::FGuid::default(), aes_toc);
    Ok(Arc::new(config))
}


fn should_open_fast_game_container(path: &Path) -> bool {
    let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
        return false;
    };
    let stem_lower = stem.to_ascii_lowercase();
    stem_lower == "global"
        || (stem_lower.starts_with("pakchunk") && stem_lower.contains("character"))
}


pub(crate) fn collect_fast_to_legacy_inputs(
    mod_utocs: impl IntoIterator<Item = PathBuf>,
    game_paks_dir: &Path,
) -> Result<Vec<PathBuf>, repak::Error> {
    let mut inputs = Vec::new();
    let mut seen = HashSet::new();

    for path in mod_utocs {
        if seen.insert(path.clone()) {
            inputs.push(path);
        }
    }

    for entry in std::fs::read_dir(game_paks_dir).map_err(repak::Error::Io)? {
        let path = entry.map_err(repak::Error::Io)?.path();
        if path.extension().and_then(|ext| ext.to_str()) == Some("utoc")
            && should_open_fast_game_container(&path)
            && seen.insert(path.clone())
        {
            inputs.push(path);
        }
    }

    Ok(inputs)
}

pub fn repack_iostore_direct(
    pak: &InstallableMod,
    output_dir: &Path,
    progress: Arc<AtomicI32>,
) -> Result<bool, repak::Error> {
    let base_progress = progress.load(Ordering::SeqCst);
    let units = progress_units(pak.total_files).saturating_mul(2);
    retoc::set_log_provider(Arc::new(TracingRetocLogProvider {
        installed_assets: progress,
        base_progress,
        phase_units: units,
        max_position: AtomicI32::new(0),
    }));
    let name = ensure_mod_name_suffix(&pak.mod_name);
    let result = retoc::repack_iostore(
        &pak.mod_path.with_extension("utoc"),
        &output_dir.join(format!("{name}.utoc")),
        Some(compression::CompressionMethod::Oodle),
        pak.obfuscated || pak.encrypted,
        to_legacy_config()?,
    );
    let stats = match result {
        Ok(stats) => stats,
        Err(e) if e.is::<retoc::DirectRepackUnsupported>() => {
            info!("Container requires the asset-rebuild path: {e}");
            return Ok(false);
        }
        Err(e) => return Err(repak::Error::Io(std::io::Error::other(format!("Direct IoStore repack failed: {e:#}")))),
    };
    let companion = output_dir.join(format!("{name}.pak"));
    if !companion.is_file() {
        // The direct repack only writes .utoc/.ucas; carry the original companion pak over.
        let source_pak = pak.mod_path.with_extension("pak");
        std::fs::copy(&source_pak, &companion).map_err(|error| {
            repak::Error::Other(format!(
                "Could not copy {} to {}: {error}",
                source_pak.display(),
                companion.display()
            ))
        })?;
    }
    super::pak_files::rewrite_unsupported_companion_pak(&companion)?;
    info!(reused_blocks = stats.reused_blocks, recompressed_blocks = stats.recompressed_blocks, "Direct IoStore repack complete");
    Ok(true)
}

pub fn convert_directory_to_iostore(
    pak: &InstallableMod,
    mod_dir: PathBuf,
    to_pak_dir: PathBuf,
    packed_files_count: Arc<AtomicI32>,
    kawaii_physics_usmap: Option<PathBuf>,
    kawaii_porter: bool,
    patch_default_hidden_materials: bool,
    default_hidden_material_bitmaps: Option<&[u64]>,
) -> Result<(), repak::Error> {
    let mod_type = pak.mod_type.clone();
    if !pak.iostore && !pak.encrypted && (mod_type == "Audio" || mod_type == "Movies") {
        debug!("{} mod detected. Not creating iostore packages", mod_type);
        repak_dir(pak, to_pak_dir, mod_dir, &packed_files_count)?;
        return Ok(());
    }

    let normalized_mod_name = ensure_mod_name_suffix(&pak.mod_name);

    let mut pak_name = normalized_mod_name.clone();
    pak_name.push_str(".pak");

    let mut utoc_name = normalized_mod_name;
    utoc_name.push_str(".utoc");

    let mut paths = vec![];
    collect_files(&mut paths, &to_pak_dir)?;

    let mut action = ActionToZen::new(
        to_pak_dir.clone(),
        mod_dir.join(utoc_name),
        EngineVersion::UE5_3,
        Some(compression::CompressionMethod::Oodle),
    )
    .with_obfuscation(pak.obfuscated || pak.encrypted);

    let needs_uassetapi = kawaii_porter
        || patch_default_hidden_materials
        || default_hidden_material_bitmaps.is_some();

    if needs_uassetapi {
        let usmap = kawaii_physics_usmap.clone().ok_or_else(|| {
            repak::Error::Io(std::io::Error::other(
                "UAssetAPI patching is enabled, but no USMAP file was provided",
            ))
        })?;
        debug!(usmap = %usmap.display(), "Passing USMAP to UAssetAPI patcher");
    }

    if kawaii_porter {
        let usmap = kawaii_physics_usmap.clone().ok_or_else(|| {
            repak::Error::Io(std::io::Error::other(
                "KawaiiPhysics porting is enabled, but no USMAP file was provided",
            ))
        })?;
        debug!(
            usmap = %usmap.display(),
            "Passing USMAP to KawaiiPhysics porter"
        );
        action = action
            .with_kawaii_physics_port(usmap)
            .with_kawaii_physics_force_rebuild(pak.kawaii_options.force_chain_rebuild)
            .with_kawaii_physics_edit_options_json(pak.kawaii_options.edit_options_json());
    }
    if patch_default_hidden_materials {
        action = action.with_default_hidden_material_patch();
    }
    if let Some(bitmaps) = default_hidden_material_bitmaps {
        action = action.with_kawaii_physics_default_hidden_material_bitmaps(bitmaps.to_vec());
    }
    if let Some(inputs) = &pak.repair_inputs {
        action = action.with_experimental_repair(
            inputs.clone(),
            include_bytes!("../moved-textures.tsv.gz"),
        );
    }

    let mut config = Config {
        container_header_version_override: None,
        port_kawaii_physics: kawaii_porter,
        kawaii_physics_usmap: kawaii_physics_usmap,
        kawaii_physics_force_rebuild: pak.kawaii_options.force_chain_rebuild,
        patch_default_hidden_materials,
        kawaii_physics_default_hidden_material_bitmaps: default_hidden_material_bitmaps
            .map(|bitmaps| bitmaps.to_vec()),
        ..Default::default()
    };

    let aes_toc =
        retoc::AesKey::from_str("0C263D8C22DCB085894899C3A3796383E9BF9DE0CBFB08C9BF2DEF2E84F29D74")
            .map_err(|e| {
                repak::Error::Io(std::io::Error::other(format!(
                    "Failed to parse AES key: {e}"
                )))
            })?;

    config.aes_keys.insert(FGuid::default(), aes_toc);
    let config = Arc::new(config);

    let base_progress = packed_files_count.load(Ordering::SeqCst);
    let phase_units = progress_units(pak.total_files);
    retoc::set_log_provider(Arc::new(TracingRetocLogProvider {
        installed_assets: packed_files_count.clone(),
        base_progress,
        phase_units,
        max_position: AtomicI32::new(0),
    }));
    action_to_zen(action, config).map_err(|e| {
        repak::Error::Io(std::io::Error::other(format!(
            "Failed to convert to Zen: {e:#}"
        )))
    })?;

    // IoStore mods still need a companion pak, but it must not contain unsupported
    // synthetic entries such as ../../../chunknames or ../../../patched_files.

    let output_file = File::create(mod_dir.join(pak_name))?;

    let builder = repak::PakBuilder::new()
        .compression(vec![pak.compression])
        .key(AES_KEY.clone().0);

    let pak_writer = builder.writer(
        BufWriter::new(output_file),
        Version::V11,
        pak.mount_point.clone(),
        Some(pak.path_hash_seed.parse().map_err(|e| {
            repak::Error::Io(std::io::Error::other(format!(
                "Failed to parse path hash seed '{}': {e}",
                pak.path_hash_seed
            )))
        })?),
    );
    pak_writer.write_index()?;

    log::info!("Wrote pak file successfully");
    finish_progress_phase(&packed_files_count, base_progress, phase_units);
    Ok(())
}

#[instrument(skip_all)]
pub fn to_legacy_uasset(
    pak: PathBuf,
    output_dir: PathBuf,
    game_paks_dir: PathBuf,
    _packed_files_count: &AtomicI32,
) -> Result<(), repak::Error> {
    retoc::set_log_provider(Arc::new(TracingOnlyRetocLogProvider));
    info!(
        pak = %pak.display(),
        output_dir = %output_dir.display(),
        game_paks_dir = %game_paks_dir.display(),
        "Starting to-legacy conversion"
    );

    let temp_dir = tempfile::tempdir().map_err(repak::Error::Io)?;
    let temp_path = temp_dir.path().to_path_buf();
    let mod_stem = pak
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| {
            repak::Error::Io(std::io::Error::other(format!(
                "Invalid mod filename for to-legacy conversion: {}",
                pak.display()
            )))
        })?
        .to_string();

    // Copy mod files into the paks dir
    let mut copied_files = vec![];
    for ext in &["pak", "utoc", "ucas"] {
        let src = pak.with_extension(ext);
        let dst = game_paks_dir.join(format!("{}.{}", mod_stem, ext));
        if src.exists() {
            debug!(src = %src.display(), dst = %dst.display(), "Copying mod companion into game Paks");
            std::fs::copy(&src, &dst).map_err(repak::Error::Io)?;
            copied_files.push(dst);
        }
    }

    // Build filter list
    let utoc_path = pak.with_extension("utoc");
    let config = to_legacy_config()?;
    let filter = build_to_legacy_filter(utoc_path, config.clone());
    info!(package_count = filter.len(), "Prepared to-legacy filter");

    let legacy_output_dir = temp_path.join(mod_stem);
    std::fs::create_dir_all(&legacy_output_dir).map_err(repak::Error::Io)?;
    debug!(legacy_output_dir = %legacy_output_dir.display(), "Extracting legacy assets");

    let games_pak_dir_clone = game_paks_dir.clone();
    let legacy_output_dir_clone = legacy_output_dir.clone();

    let result = std::thread::spawn(move || {
        info!("retoc to-legacy started");
        retoc::action_to_legacy(
            ActionToLegacy {
                input: games_pak_dir_clone,
                output: legacy_output_dir_clone, // directory, not .pak
                filter,
                no_assets: false,
                no_shaders: false,
                no_compres_shaders: true,
                dry_run: false,
                version: None,
                verbose: true,
                debug: false,
                no_parallel: false,
            },
            config,
        )
    })
    .join()
    .map_err(|_| repak::Error::Io(std::io::Error::other("retoc to-legacy thread panicked")))?
    .map_err(|e| repak::Error::Io(std::io::Error::other(e.to_string())));

    // Copy extracted files from temp legacy dir to the actual output dir
    debug!("Copying converted files into final output...");
    for entry in WalkDir::new(&legacy_output_dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_file())
    {
        let src = entry.path();
        let relative = src.strip_prefix(&legacy_output_dir).map_err(|e| {
            repak::Error::Io(std::io::Error::other(format!(
                "Converted file is outside legacy output directory: {} ({e})",
                src.display()
            )))
        })?;
        let dst = output_dir.join(relative);
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent).map_err(repak::Error::Io)?;
        }
        std::fs::copy(src, &dst).map_err(repak::Error::Io)?;
        info!("Copied {:?} → {:?}", src, dst);
    }

    for dst in copied_files {
        debug!("Cleaning copied game file {}", dst.display());
        let _ = std::fs::remove_file(dst);
    }

    result?;
    info!(
        "Installing mod from {:#?} into {:#?}",
        &legacy_output_dir, &output_dir
    );
    return Ok(());
}

#[instrument(skip_all)]
pub fn to_legacy_uasset_fast(
    pak: PathBuf,
    output_dir: PathBuf,
    mods_dir: PathBuf,
    game_paks_dir: PathBuf,
) -> Result<(), repak::Error> {
    to_legacy_uasset_fast_inner(
        pak,
        output_dir,
        mods_dir,
        game_paks_dir,
        None,
        Arc::new(TracingOnlyRetocLogProvider),
    )
}

/// Like `to_legacy_uasset_fast`, but reports progress and can also extract the base-game
/// versions of the mod's skeletal meshes into `vanilla_output_dir` for vanilla repair.
pub fn to_legacy_uasset_fast_with_progress(
    pak: PathBuf,
    output_dir: PathBuf,
    mods_dir: PathBuf,
    game_paks_dir: PathBuf,
    vanilla_output_dir: Option<PathBuf>,
    packed_files_count: Arc<AtomicI32>,
    phase_units: usize,
) -> Result<(), repak::Error> {
    let base_progress = packed_files_count.load(Ordering::SeqCst);
    let phase_units = progress_units(phase_units);
    let result = to_legacy_uasset_fast_inner(
        pak,
        output_dir,
        mods_dir,
        game_paks_dir,
        vanilla_output_dir,
        Arc::new(TracingRetocLogProvider {
            installed_assets: packed_files_count.clone(),
            base_progress,
            phase_units,
            max_position: AtomicI32::new(0),
        }),
    );

    if result.is_ok() {
        finish_progress_phase(&packed_files_count, base_progress, phase_units);
    }

    result
}

#[cfg(test)]
mod tests {
    use super::convert_directory_to_iostore;
    use crate::install_mod::InstallableMod;
    use crate::utoc_utils::is_iostore_obfuscated;
    use std::sync::atomic::AtomicI32;
    use std::sync::Arc;

    #[test]
    fn encryption_option_uses_the_obfuscation_writer() {
        let input = tempfile::tempdir().unwrap();
        let output = tempfile::tempdir().unwrap();
        let installable = InstallableMod {
            mod_name: "encrypted_test_9999998_P".to_string(),
            mod_type: "Character (Unknown)".to_string(),
            is_dir: true,
            encrypted: true,
            mount_point: "../../../".to_string(),
            path_hash_seed: "00000000".to_string(),
            compression: repak::Compression::Oodle,
            total_files: 1,
            ..Default::default()
        };

        convert_directory_to_iostore(
            &installable,
            output.path().to_path_buf(),
            input.path().to_path_buf(),
            Arc::new(AtomicI32::new(0)),
            None,
            false,
            false,
            None,
        )
        .unwrap();

        assert!(
            is_iostore_obfuscated(&output.path().join("encrypted_test_9999998_P.utoc")).unwrap()
        );
    }
}

fn to_legacy_uasset_fast_inner(
    pak: PathBuf,
    output_dir: PathBuf,
    mods_dir: PathBuf,
    game_paks_dir: PathBuf,
    vanilla_output_dir: Option<PathBuf>,
    log_provider: Arc<dyn retoc::LogProvider>,
) -> Result<(), repak::Error> {
    retoc::set_log_provider(log_provider);
    info!(
        pak = %pak.display(),
        output_dir = %output_dir.display(),
        mods_dir = %mods_dir.display(),
        game_paks_dir = %game_paks_dir.display(),
        "Starting fast to-legacy conversion"
    );

    let mod_stem = pak
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(|| {
            repak::Error::Io(std::io::Error::other(format!(
                "Invalid mod filename for fast to-legacy conversion: {}",
                pak.display()
            )))
        })?
        .to_string();

    let config = to_legacy_config()?;
    let filter = build_to_legacy_filter(pak.with_extension("utoc"), config.clone());
    info!(
        package_count = filter.len(),
        "Prepared fast to-legacy filter"
    );

    // Open original paths so game metadata can be reused across operations. The
    // batch API also pins extraction to the selected mod, preserving overrides.
    let selected_utoc = pak.with_extension("utoc");
    let inputs = collect_fast_to_legacy_inputs([selected_utoc.clone()], &game_paks_dir)?;
    let legacy_output_dir = output_dir.join(mod_stem);
    std::fs::create_dir_all(&legacy_output_dir).map_err(repak::Error::Io)?;

    let mut items = Vec::new();
    if let Some(vanilla_output_dir) = vanilla_output_dir {
        let vanilla_filter = retoc::vanilla_reference_filters(&filter);
        // Only the base-game containers, so the mod's own overrides are not picked up.
        let game_inputs: Vec<PathBuf> = inputs
            .iter()
            .filter(|input| **input != selected_utoc)
            .cloned()
            .collect();
        info!(
            package_count = vanilla_filter.len(),
            "Prepared vanilla reference filter"
        );
        if !vanilla_filter.is_empty() {
            std::fs::create_dir_all(&vanilla_output_dir).map_err(repak::Error::Io)?;
            items.push(ActionToLegacyBatchItem {
                inputs: game_inputs,
                output: vanilla_output_dir,
                filter: vanilla_filter,
            });
        }
    }
    items.push(ActionToLegacyBatchItem {
        inputs: vec![selected_utoc],
        output: legacy_output_dir,
        filter,
    });

    std::thread::spawn({
        move || {
            info!("retoc fast to-legacy started");
            retoc::action_to_legacy_batch(
                ActionToLegacyBatch {
                    inputs,
                    items,
                    no_assets: false,
                    no_shaders: false,
                    no_compres_shaders: true,
                    dry_run: false,
                    version: None,
                    verbose: true,
                    debug: false,
                    no_parallel: false,
                },
                config,
            )
        }
    })
    .join()
    .map_err(|_| {
        repak::Error::Io(std::io::Error::other(
            "retoc fast to-legacy thread panicked",
        ))
    })?
    .map_err(|e| repak::Error::Io(std::io::Error::other(e.to_string())))?;

    info!("fast to-legacy conversion complete");
    Ok(())
}

#[instrument(skip_all, fields(mod_count = paks.len(), output_dir = %output_dir.display(), game_paks_dir = %game_paks_dir.display()))]
pub fn to_legacy_uasset_fast_batch(
    paks: &[PathBuf],
    output_dir: PathBuf,
    game_paks_dir: PathBuf,
) -> Result<Vec<PathBuf>, repak::Error> {
    retoc::set_log_provider(Arc::new(TracingOnlyRetocLogProvider));
    let config = to_legacy_config()?;
    let mut items = Vec::new();
    let mut extracted_dirs = Vec::new();

    for pak in paks {
        let mod_stem = pak
            .file_stem()
            .and_then(|stem| stem.to_str())
            .ok_or_else(|| {
                repak::Error::Io(std::io::Error::other(format!(
                    "Invalid mod filename for batch to-legacy conversion: {}",
                    pak.display()
                )))
            })?
            .to_string();
        let output = output_dir.join(&mod_stem);
        std::fs::create_dir_all(&output).map_err(repak::Error::Io)?;
        let filter = build_to_legacy_filter(pak.with_extension("utoc"), config.clone());
        info!(
            mod_name = %mod_stem,
            package_count = filter.len(),
            "Prepared batch to-legacy filter"
        );
        items.push(retoc::ActionToLegacyBatchItem {
            inputs: vec![pak.with_extension("utoc")],
            output: output.clone(),
            filter,
        });
        extracted_dirs.push(output);
    }

    let inputs = collect_fast_to_legacy_inputs(
        paks.iter().map(|pak| pak.with_extension("utoc")),
        &game_paks_dir,
    )?;
    info!(
        container_count = inputs.len(),
        item_count = items.len(),
        "Starting retoc batch to-legacy"
    );

    retoc::action_to_legacy_batch(
        retoc::ActionToLegacyBatch {
            inputs,
            items,
            no_assets: false,
            no_shaders: false,
            no_compres_shaders: true,
            dry_run: false,
            version: None,
            verbose: true,
            debug: false,
            no_parallel: false,
        },
        config,
    )
    .map_err(|e| repak::Error::Io(std::io::Error::other(e.to_string())))?;

    Ok(extracted_dirs)
}
