use crate::archive;
use crate::cli::{PackArgs, PackDirArgs};
use crate::config::{read_saved_state, retoc_pack_config};
use crate::iostore_ops;
use crate::kawaii_utils;
use crate::source::{classify_path, scan_directory_packages, IoStorePackage, PackageSource};
use crate::unpack::unpack_legacy_pak_to_dir;
use crate::util::{ensure_mod_name_suffix, pak_aes_key, parse_path_hash_seed, retoc_compression};
use retoc::{action_to_zen, ActionToZen, Config, EngineVersion};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tempfile::TempDir;

struct ExtractedArchive {
    temp: TempDir,
    path: PathBuf,
    source: PackageSource,
    source_name: String,
}

#[derive(Clone)]
pub struct PackCrypto {
    pub(crate) read_key: retoc::AesKey,
    write_key: Option<retoc::AesKey>,
    write_guid: Option<retoc::FGuid>,
}

impl PackCrypto {
    pub fn new(
        read_key: retoc::AesKey,
        write_key: Option<retoc::AesKey>,
        write_guid: Option<retoc::FGuid>,
    ) -> Self {
        Self {
            read_key,
            write_key,
            write_guid,
        }
    }
}

pub fn pack(crypto: PackCrypto, mut args: PackArgs) -> Result<(), String> {
    if args.kawaii_physics || should_patch_default_hidden_mats(&args) {
        args.kawaii_physics_usmap = Some(resolve_pack_usmap(args.kawaii_physics_usmap.as_deref())?);
    }

    let game_paks_dir = iostore_ops::resolve_game_paks_dir(&args.game_paks_dir)?;
    for input in &args.input {
        tracing::info!(input = %input.display(), "Classifying pack input");
        let source = classify_path(input)?;
        let default_output = input
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        pack_source(
            &crypto,
            &args,
            source,
            input_stem(input),
            &default_output,
            game_paks_dir.as_deref(),
        )?;
    }
    Ok(())
}

pub fn pack_dir(crypto: PackCrypto, args: PackDirArgs) -> Result<(), String> {
    if !args.input.is_dir() {
        return Err(format!(
            "Input is not a directory: {}",
            args.input.display()
        ));
    }

    let mut pack_args = PackArgs {
        input: Vec::new(),
        output: args.output.clone(),
        separate_output_dirs: args.separate_output_dirs,
        mount_point: args.mount_point,
        path_hash_seed: args.path_hash_seed,
        no_mod_suffix: args.no_mod_suffix,
        obfuscate: args.obfuscate,
        compression: args.compression,
        kawaii_physics: args.kawaii_physics,
        kawaii_physics_usmap: args.kawaii_physics_usmap,
        keep_existing_chains: args.keep_existing_chains,
        kawaii_options_json: args.kawaii_options_json,
        patch_default_hidden_mats: args.patch_default_hidden_mats,
        default_hidden_material_bitmaps: args.default_hidden_material_bitmaps,
        vanilla_reference_dir: None,
        game_paks_dir: args.game_paks_dir,
        full_iostore_check: args.full_iostore_check,
        strip: args.strip,
    };
    if pack_args.kawaii_physics || should_patch_default_hidden_mats(&pack_args) {
        pack_args.kawaii_physics_usmap = Some(resolve_pack_usmap(
            pack_args.kawaii_physics_usmap.as_deref(),
        )?);
    }

    let output_dir = pack_args.output.clone().unwrap_or_else(|| {
        args.input
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf()
    });
    let default_output = output_dir.clone();
    let game_paks_dir = iostore_ops::resolve_game_paks_dir(&pack_args.game_paks_dir)?;
    tracing::info!(input = %args.input.display(), "Scanning mixed pack directory");
    println!(
        "Scanning {} for mods, packages, and archives",
        args.input.display()
    );
    let output_subtree = nested_output_subtree(&args.input, &output_dir);
    let mut scan = scan_directory_packages(&args.input, output_subtree.as_deref());
    let raw_dirs = scan_raw_mod_dirs(&args.input, pack_args.strip, output_subtree.as_deref());
    let raw_roots = raw_dirs
        .iter()
        .map(|path| path.as_path())
        .collect::<Vec<_>>();

    scan.incomplete_iostore.retain(|package| {
        package
            .stem
            .parent()
            .is_none_or(|parent| !is_under_any(parent, &raw_roots))
    });
    scan.ensure_complete_iostore()?;

    let iostore = scan
        .iostore
        .into_iter()
        .filter(|package| !is_under_any(&package.utoc, &raw_roots))
        .collect::<Vec<_>>();
    let legacy_paks = scan
        .legacy_paks
        .into_iter()
        .filter(|pak| !is_under_any(pak, &raw_roots))
        .collect::<Vec<_>>();
    let archives = scan
        .archives
        .into_iter()
        .filter(|archive| !is_under_any(archive, &raw_roots))
        .collect::<Vec<_>>();

    tracing::info!(
        raw_dirs = raw_dirs.len(),
        iostore = iostore.len(),
        legacy_paks = legacy_paks.len(),
        archives = archives.len(),
        "Finished scanning mixed pack directory"
    );
    let item_count = raw_dirs.len() + iostore.len() + legacy_paks.len() + archives.len();
    if item_count == 0 {
        return Err(format!(
            "No packable mods found below {}",
            args.input.display()
        ));
    }

    println!(
        "Found {item_count} packable mods below {}",
        args.input.display()
    );
    pack_discovered_items(
        &crypto,
        &pack_args,
        &raw_dirs,
        iostore,
        legacy_paks,
        archives,
        &default_output,
        game_paks_dir.as_deref(),
    )?;

    Ok(())
}

fn resolve_pack_usmap(current: Option<&Path>) -> Result<PathBuf, String> {
    let saved_usmap = if current.is_none() {
        read_saved_state()
            .ok()
            .and_then(|state| state.kawaii_physics_usmap)
    } else {
        None
    };
    kawaii_utils::resolve_kawaii_usmap(current.or(saved_usmap.as_deref()))
}

fn pack_source(
    crypto: &PackCrypto,
    args: &PackArgs,
    source: PackageSource,
    source_name: String,
    default_output: &Path,
    game_paks_dir: Option<&Path>,
) -> Result<(), String> {
    match source {
        PackageSource::RawDirectory(path) => {
            pack_raw_dir(crypto, args, &path, &source_name, default_output)
        }
        PackageSource::LegacyPak(path) => repack_legacy_pak(crypto, args, &path, default_output),
        PackageSource::IoStore(package) => {
            pack_iostore_package(crypto, args, &package, default_output, game_paks_dir)
        }
        PackageSource::DirectoryPackages {
            root,
            iostore,
            legacy_paks,
            archives,
        } => {
            tracing::info!(
                root = %root.display(),
                iostore = iostore.len(),
                legacy_paks = legacy_paks.len(),
                archives = archives.len(),
                "Packing discovered directory packages"
            );
            let output_dir = args.output.clone().unwrap_or_else(|| {
                root.parent()
                    .unwrap_or_else(|| Path::new("."))
                    .to_path_buf()
            });
            pack_discovered_items(
                crypto,
                args,
                &[],
                iostore,
                legacy_paks,
                archives,
                &output_dir,
                game_paks_dir,
            )
        }
        PackageSource::Archive(path) => {
            tracing::info!(archive = %path.display(), "Packing archive input");
            let temp = archive::extract_archive(&path)?;
            let root = archive_payload_root(temp.path());
            pack_source(
                crypto,
                args,
                classify_path(&root)?,
                input_stem(&path),
                default_output,
                game_paks_dir,
            )
        }
    }
}

fn pack_discovered_items(
    crypto: &PackCrypto,
    args: &PackArgs,
    raw_dirs: &[PathBuf],
    mut iostore: Vec<IoStorePackage>,
    mut legacy_paks: Vec<PathBuf>,
    archives: Vec<PathBuf>,
    default_output: &Path,
    game_paks_dir: Option<&Path>,
) -> Result<(), String> {
    let mut archive_sources = Vec::new();
    let mut archive_raw_dirs = Vec::new();
    if !archives.is_empty() {
        tracing::info!(
            archive_count = archives.len(),
            "Extracting discovered archives"
        );
        println!("Extracting {} archive(s)", archives.len());
    }
    for archive in archives {
        println!("Extracting archive {}", archive.display());
        let extracted = extract_archive_source(&archive)?;
        collect_archive_source(
            &extracted.source,
            &extracted.source_name,
            &mut iostore,
            &mut legacy_paks,
            &mut archive_raw_dirs,
        );
        tracing::debug!(
            archive = %archive.display(),
            iostore = iostore.len(),
            legacy_paks = legacy_paks.len(),
            raw_dirs = archive_raw_dirs.len(),
            "Collected archive payload"
        );
        archive_sources.push(extracted);
    }

    let sources = raw_dirs
        .iter()
        .map(|path| (path.as_path(), input_stem(path)))
        .chain(
            iostore
                .iter()
                .map(|package| (package.utoc.as_path(), package.stem())),
        )
        .chain(
            legacy_paks
                .iter()
                .map(|path| (path.as_path(), input_stem(path))),
        )
        .chain(
            archive_raw_dirs
                .iter()
                .map(|(path, name)| (path.as_path(), name.clone())),
        );
    check_batch_output_paths(args, default_output, sources, &archive_sources)?;

    for raw_dir in raw_dirs {
        pack_raw_dir(crypto, args, raw_dir, &input_stem(raw_dir), default_output)?;
    }
    pack_iostore_packages(crypto, args, &iostore, default_output, game_paks_dir)?;
    for pak in &legacy_paks {
        repack_legacy_pak(crypto, args, pak, default_output)?;
    }
    for (path, name) in &archive_raw_dirs {
        pack_raw_dir(crypto, args, path, name, default_output)?;
    }

    drop(archive_sources);
    Ok(())
}

fn extract_archive_source(path: &Path) -> Result<ExtractedArchive, String> {
    let temp = archive::extract_archive(path)?;
    let root = archive_payload_root(temp.path());
    let source = classify_path(&root)?;
    Ok(ExtractedArchive {
        temp,
        path: path.to_path_buf(),
        source,
        source_name: input_stem(path),
    })
}

fn check_batch_output_paths<'a>(
    args: &PackArgs,
    default_output: &Path,
    sources: impl IntoIterator<Item = (&'a Path, String)>,
    archives: &[ExtractedArchive],
) -> Result<(), String> {
    let mut outputs = HashMap::new();
    for (source, name) in sources {
        // Every packaging path writes a PAK, either alone or as part of an IoStore set.
        let output = output_dir_for(args, default_output, &name)
            .join(format!("{}.pak", output_mod_name(args, &name)));
        let key = if cfg!(windows) {
            PathBuf::from(output.to_string_lossy().to_lowercase())
        } else {
            output.clone()
        };
        if let Some(previous) = outputs.insert(key, source) {
            return Err(format!(
                "Output collision at {}: {} and {}. Rename one source or use distinct output folders in separate batches.",
                output.display(),
                display_pack_source(previous, archives),
                display_pack_source(source, archives),
            ));
        }
    }
    Ok(())
}

fn display_pack_source(path: &Path, archives: &[ExtractedArchive]) -> String {
    for archive in archives {
        if let Ok(relative) = path.strip_prefix(archive.temp.path()) {
            return format!("{} ({})", archive.path.display(), relative.display());
        }
    }
    path.display().to_string()
}

fn collect_archive_source(
    source: &PackageSource,
    source_name: &str,
    iostore: &mut Vec<IoStorePackage>,
    legacy_paks: &mut Vec<PathBuf>,
    raw_dirs: &mut Vec<(PathBuf, String)>,
) {
    match source {
        PackageSource::IoStore(package) => iostore.push(package.clone()),
        PackageSource::LegacyPak(path) => legacy_paks.push(path.clone()),
        PackageSource::RawDirectory(path) => raw_dirs.push((path.clone(), source_name.to_string())),
        PackageSource::DirectoryPackages {
            iostore: packages,
            legacy_paks: paks,
            archives: _,
            ..
        } => {
            iostore.extend(packages.iter().cloned());
            legacy_paks.extend(paks.iter().cloned());
        }
        PackageSource::Archive(_) => {}
    }
}

fn pack_iostore_packages(
    crypto: &PackCrypto,
    args: &PackArgs,
    packages: &[IoStorePackage],
    default_output: &Path,
    game_paks_dir: Option<&Path>,
) -> Result<(), String> {
    if packages.is_empty() {
        return Ok(());
    }

    if !args.kawaii_physics && !should_patch_default_hidden_mats(args) && should_repack_iostore(args) {
        for package in packages {
            pack_iostore_package(crypto, args, package, default_output, game_paks_dir)?;
        }
        return Ok(());
    }

    let base_output_dir = args
        .output
        .clone()
        .unwrap_or_else(|| default_output.to_path_buf());

    if !should_repack_iostore(args) {
        for package in packages {
            copy_iostore_package(args, package, default_output)?;
        }
        return Ok(());
    }

    let game_paks_dir = game_paks_dir.ok_or_else(|| {
        "Game Paks directory is required when repacking IoStore mods with --obfuscate, non-default --compression, or --kawaii-physics. Pass --game-paks-dir or open repak-gui once so its saved config can be used.".to_string()
    })?;
    let temp = tempfile::tempdir().map_err(|e| format!("Failed to create temp dir: {e}"))?;
    let outputs = packages
        .iter()
        .map(|package| temp.path().join(package.stem()))
        .collect::<Vec<_>>();
    let extracted = iostore_ops::to_legacy_outputs(
        &crypto.read_key,
        packages,
        outputs,
        &[],
        Some(game_paks_dir),
        args.full_iostore_check,
        true,
    )?;

    for (package, extracted) in packages.iter().zip(extracted) {
        pack_raw_dir(
            crypto,
            args,
            &extracted.output,
            &package.stem(),
            &base_output_dir,
        )?;
    }
    Ok(())
}

fn pack_iostore_package(
    crypto: &PackCrypto,
    args: &PackArgs,
    package: &IoStorePackage,
    default_output: &Path,
    game_paks_dir: Option<&Path>,
) -> Result<(), String> {
    if !args.kawaii_physics && !should_patch_default_hidden_mats(args) && should_repack_iostore(args) {
        if repack_iostore_direct(crypto, args, package, default_output)? {
            return Ok(());
        }
    }
    if !should_repack_iostore(args) {
        return copy_iostore_package(args, package, default_output);
    }

    let game_paks_dir = game_paks_dir.ok_or_else(|| {
        "Game Paks directory is required when repacking IoStore mods with --obfuscate, non-default --compression, or --kawaii-physics. Pass --game-paks-dir or open repak-gui once so its saved config can be used.".to_string()
    })?;

    let temp = tempfile::tempdir().map_err(|e| format!("Failed to create temp dir: {e}"))?;
    let extracted_dir = temp.path().join(package.stem());
    iostore_ops::to_legacy_single(
        &crypto.read_key,
        package,
        &extracted_dir,
        &[],
        Some(game_paks_dir),
        args.full_iostore_check,
        true,
    )?;
    pack_raw_dir(
        crypto,
        args,
        &extracted_dir,
        &package.stem(),
        default_output,
    )
}

fn copy_iostore_package(
    args: &PackArgs,
    package: &IoStorePackage,
    default_output: &Path,
) -> Result<(), String> {
    let stem = package.stem();
    let output_dir = output_dir_for(args, default_output, &stem);
    let name = output_mod_name(args, &stem);
    let output = iostore_ops::copy_iostore_package(package, &output_dir, &name)?;
    println!("Installed IoStore package to {}", output.display());
    Ok(())
}

fn repack_iostore_direct(
    crypto: &PackCrypto,
    args: &PackArgs,
    package: &IoStorePackage,
    default_output: &Path,
) -> Result<bool, String> {
    let stem = package.stem();
    let name = output_mod_name(args, &stem);
    let output = output_dir_for(args, default_output, &stem).join(format!("{name}.utoc"));
    let result = retoc::repack_iostore(&package.utoc, &output, retoc_compression(args.compression),
        args.obfuscate, Arc::new(retoc_pack_config(crypto.read_key.clone(), crypto.write_key.clone(), crypto.write_guid)));
    let stats = match result {
        Ok(stats) => stats,
        Err(e) if e.is::<retoc::DirectRepackUnsupported>() => {
            println!("Container requires the asset-rebuild path: {e}");
            return Ok(false);
        }
        Err(e) => return Err(format!("Direct IoStore repack failed: {e:#}")),
    };
    println!("Repacked {} directly: {} blocks reused, {} recompressed", output.display(), stats.reused_blocks, stats.recompressed_blocks);
    Ok(true)
}

fn repack_legacy_pak(
    crypto: &PackCrypto,
    args: &PackArgs,
    pak_path: &Path,
    default_output: &Path,
) -> Result<(), String> {
    let file =
        File::open(pak_path).map_err(|e| format!("Failed to open {}: {e}", pak_path.display()))?;
    let reader = repak::PakBuilder::new()
        .key(pak_aes_key()?.0)
        .reader(&mut BufReader::new(file))
        .map_err(|e| format!("Failed to read legacy pak {}: {e}", pak_path.display()))?;
    let unnamed = reader.unresolved_path_hashes().len();
    if unnamed > 0 {
        // Already-stripped paks only expose path hashes, so their entries can't be extracted.
        if !args.strip {
            return Err(format!(
                "{} has {unnamed} entries without names (stripped pak); it can't be repacked",
                pak_path.display()
            ));
        }
        let name = input_stem(pak_path);
        let output_dir = output_dir_for(args, default_output, &name);
        fs::create_dir_all(&output_dir)
            .map_err(|e| format!("Failed to create {}: {e}", output_dir.display()))?;
        let output = output_dir.join(format!("{}.pak", output_mod_name(args, &name)));
        fs::copy(pak_path, &output)
            .map_err(|e| format!("Failed to copy {}: {e}", pak_path.display()))?;
        println!("{} is already stripped; copied to {}", pak_path.display(), output.display());
        return Ok(());
    }

    let temp = tempfile::tempdir().map_err(|e| format!("Failed to create temp dir: {e}"))?;
    unpack_legacy_pak_to_dir(pak_path, temp.path())?;
    pack_raw_dir(
        crypto,
        args,
        temp.path(),
        &input_stem(pak_path),
        default_output,
    )
}

fn pack_raw_dir(
    crypto: &PackCrypto,
    args: &PackArgs,
    input: &Path,
    raw_name: &str,
    default_output: &Path,
) -> Result<(), String> {
    if !input.is_dir() {
        return Err(format!("Input is not a directory: {}", input.display()));
    }

    let output_dir = output_dir_for(args, default_output, raw_name);
    fs::create_dir_all(&output_dir)
        .map_err(|e| format!("Failed to create {}: {e}", output_dir.display()))?;

    let mod_name = output_mod_name(args, raw_name);
    if args.strip {
        if !has_uasset(input) {
            return write_stripped_pak(
                input,
                &output_dir.join(format!("{mod_name}.pak")),
                &args.mount_point,
                &args.path_hash_seed,
            );
        }
        println!(
            "--strip ignored for {}: it contains .uasset files, which must be packed to IoStore",
            input.display()
        );
    }
    let utoc = output_dir.join(format!("{mod_name}.utoc"));

    let mut action = ActionToZen::new(
        input.to_path_buf(),
        utoc,
        EngineVersion::UE5_3,
        retoc_compression(args.compression),
    )
    .with_obfuscation(args.obfuscate);
    // The mappings are also resolved for hidden-material and vanilla patching; those go through
    // config.kawaii_physics_usmap below and must not turn on chain porting by themselves.
    if let Some(usmap) = args
        .kawaii_physics_usmap
        .clone()
        .filter(|_| args.kawaii_physics)
    {
        action = action
            .with_kawaii_physics_port(usmap)
            .with_kawaii_physics_force_rebuild(!args.keep_existing_chains)
            .with_kawaii_physics_edit_options_json(args.kawaii_options_json.clone());
    }
    if args.patch_default_hidden_mats {
        action = action.with_default_hidden_material_patch();
    }
    if let Some(default_hidden_material_bitmaps) = default_hidden_material_bitmaps(args) {
        action = action
            .with_kawaii_physics_default_hidden_material_bitmaps(default_hidden_material_bitmaps);
    }
    if let Some(vanilla_reference_dir) = args.vanilla_reference_dir.clone() {
        action = action.with_vanilla_reference_dir(vanilla_reference_dir);
    }

    tracing::info!(input = %input.display(), output = %output_dir.display(), "Packing directory into IoStore");
    println!("Packing {} to {}", input.display(), output_dir.display());
    let mut config = Config {
        container_header_version_override: None,
        ..retoc_pack_config(
            crypto.read_key.clone(),
            crypto.write_key.clone(),
            crypto.write_guid,
        )
    };
    config.port_kawaii_physics = args.kawaii_physics;
    config.kawaii_physics_usmap = args.kawaii_physics_usmap.clone();
    config.kawaii_physics_force_rebuild = !args.keep_existing_chains;
    config.patch_default_hidden_materials = args.patch_default_hidden_mats;
    config.kawaii_physics_default_hidden_material_bitmaps = default_hidden_material_bitmaps(args);
    action_to_zen(action, Arc::new(config)).map_err(|e| format!("Pack failed: {e:#}"))?;

    write_companion_pak(
        &output_dir.join(format!("{mod_name}.pak")),
        &args.mount_point,
        &args.path_hash_seed,
    )
}

fn write_companion_pak(
    output: &Path,
    mount_point: &str,
    path_hash_seed: &str,
) -> Result<(), String> {
    let seed = parse_path_hash_seed(path_hash_seed)?;
    let builder = repak::PakBuilder::new().key(pak_aes_key()?.0);
    let file =
        File::create(output).map_err(|e| format!("Failed to create {}: {e}", output.display()))?;
    let pak = builder.writer(
        BufWriter::new(file),
        repak::Version::V11,
        mount_point.to_string(),
        Some(seed),
    );
    pak.write_index()
        .map_err(|e| format!("Failed to write pak index: {e}"))?;
    println!("Wrote {}", output.display());
    Ok(())
}

/// Writes every file below `input` into a stripped pak: path hash index only (no full
/// directory index) and entries stored uncompressed, like the GUI's "Strip audio mod".
fn write_stripped_pak(
    input: &Path,
    output: &Path,
    mount_point: &str,
    path_hash_seed: &str,
) -> Result<(), String> {
    let seed = parse_path_hash_seed(path_hash_seed)?;
    let mut files = walkdir::WalkDir::new(input)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .filter(|path| {
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            !matches!(name.as_str(), "desktop.ini" | "chunknames" | "patched_files")
        })
        .collect::<Vec<_>>();
    files.sort();
    if files.is_empty() {
        return Err(format!("No files to pack in {}", input.display()));
    }

    let file =
        File::create(output).map_err(|e| format!("Failed to create {}: {e}", output.display()))?;
    let mut pak = repak::PakBuilder::new()
        .key(pak_aes_key()?.0)
        .full_directory_index(false)
        .writer(
            BufWriter::new(file),
            repak::Version::V11,
            mount_point.to_string(),
            Some(seed),
        );
    for path in &files {
        let rel = path
            .strip_prefix(input)
            .map_err(|_| format!("File outside input: {}", path.display()))?
            .to_string_lossy()
            .replace('\\', "/");
        let data = fs::read(path).map_err(|e| format!("Failed to read {}: {e}", path.display()))?;
        pak.write_file(&rel, false, data)
            .map_err(|e| format!("Failed to write {rel}: {e}"))?;
    }
    pak.write_index()
        .map_err(|e| format!("Failed to write pak index: {e}"))?;
    println!("Wrote stripped {} ({} files)", output.display(), files.len());
    Ok(())
}

fn output_mod_name(args: &PackArgs, name: &str) -> String {
    if args.no_mod_suffix {
        name.to_string()
    } else {
        ensure_mod_name_suffix(name)
    }
}

fn input_stem(path: &Path) -> String {
    path.file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("mod")
        .to_string()
}

fn should_repack_iostore(args: &PackArgs) -> bool {
    args.kawaii_physics
        || should_patch_default_hidden_mats(args)
        || args.obfuscate
        || args.compression != crate::cli::CompressionArg::Oodle
}

fn should_patch_default_hidden_mats(args: &PackArgs) -> bool {
    args.patch_default_hidden_mats
        || !args.default_hidden_material_bitmaps.is_empty()
        || args.vanilla_reference_dir.is_some()
}

fn default_hidden_material_bitmaps(args: &PackArgs) -> Option<Vec<u64>> {
    if !args.default_hidden_material_bitmaps.is_empty() {
        Some(args.default_hidden_material_bitmaps.clone())
    } else {
        None
    }
}

fn output_dir_for(args: &PackArgs, default_output: &Path, item_name: &str) -> PathBuf {
    let base = args
        .output
        .clone()
        .unwrap_or_else(|| default_output.to_path_buf());
    if args.separate_output_dirs {
        base.join(item_name)
    } else {
        base
    }
}

fn nested_output_subtree(input: &Path, output: &Path) -> Option<PathBuf> {
    let actual_input = input.canonicalize().ok()?;
    let actual_output = output.canonicalize().ok()?;
    let relative = actual_output.strip_prefix(actual_input).ok()?;
    // Treat an existing subdirectory explicitly used for output as a destination
    // on reruns. The input root itself can still contain the sources.
    (!relative.as_os_str().is_empty() && actual_output.is_dir()).then(|| input.join(relative))
}

fn scan_raw_mod_dirs(
    root: &Path,
    include_loose_content: bool,
    excluded_subtree: Option<&Path>,
) -> Vec<PathBuf> {
    let mut dirs = fs::read_dir(root)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.path())
                .filter(|path| {
                    Some(path.as_path()) != excluded_subtree
                        && path.is_dir()
                        && (has_uasset(path) || (include_loose_content && has_loose_content(path)))
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    dirs.sort();
    dirs
}

fn has_uasset(dir: &Path) -> bool {
    walkdir::WalkDir::new(dir)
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

/// Audio or movie files that ship loose inside plain paks (what `--strip` packs).
fn has_loose_content(dir: &Path) -> bool {
    walkdir::WalkDir::new(dir)
        .into_iter()
        .filter_map(Result::ok)
        .any(|entry| {
            let path = entry.path().to_string_lossy().replace('\\', "/").to_ascii_lowercase();
            entry.file_type().is_file()
                && (path.contains("/content/wwiseaudio/") || path.contains("/content/movies/"))
        })
}

fn is_under_any(path: &Path, roots: &[&Path]) -> bool {
    roots.iter().any(|root| path.starts_with(root))
}

fn archive_payload_root(root: &Path) -> PathBuf {
    let Ok(entries) = fs::read_dir(root) else {
        return root.to_path_buf();
    };
    let mut dirs = Vec::new();
    let mut files = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            dirs.push(path);
        } else {
            files += 1;
        }
    }
    if files == 0 && dirs.len() == 1 {
        dirs.pop().unwrap()
    } else {
        root.to_path_buf()
    }
}

#[cfg(test)]
mod tests {
    use super::write_companion_pak;
    use crate::util::pak_aes_key;
    use std::fs::File;
    use std::io::BufReader;

    #[test]
    fn companion_pak_is_empty() {
        let temp = tempfile::tempdir().unwrap();
        let output = temp.path().join("mod.pak");

        write_companion_pak(&output, "../../../", "00000000").unwrap();

        let reader = repak::PakBuilder::new()
            .key(pak_aes_key().unwrap().0)
            .reader(&mut BufReader::new(File::open(output).unwrap()))
            .unwrap();
        assert!(reader.files().is_empty());
    }
}
