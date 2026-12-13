use clap::{Parser, Subcommand, ValueEnum};
use std::ffi::OsString;
use std::path::PathBuf;

pub fn normalize_windows_output_args<I, S>(args: I) -> Vec<OsString>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    args.into_iter()
        .flat_map(|arg| split_swallowed_output_arg(arg.into()))
        .collect()
}

fn split_swallowed_output_arg(arg: OsString) -> Vec<OsString> {
    let Some(value) = arg.to_str() else {
        return vec![arg];
    };

    for (separator, option) in [("\" -o ", "-o"), ("\" --output ", "--output")] {
        if let Some((input, output)) = value.rsplit_once(separator) {
            let output = output.trim_matches('"');
            if !input.is_empty() && !output.is_empty() {
                return vec![input.into(), option.into(), output.into()];
            }
        }
    }

    vec![arg]
}

pub fn parse_u64_bitmap(value: &str) -> Result<u64, String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return Err("bitmap value is empty".to_string());
    }

    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16).map_err(|e| format!("invalid hex bitmap {value:?}: {e}"))
    } else {
        trimmed
            .parse::<u64>()
            .map_err(|e| format!("invalid bitmap {value:?}: {e}"))
    }
}

#[derive(Parser, Debug)]
#[command(author, version, about)]
pub struct Args {
    /// Override the 256-bit AES key used for encrypted IoStore containers.
    #[arg(short, long)]
    pub aes_key: Option<retoc::AesKey>,

    /// Override the encryption key GUID written to generated IoStore containers.
    #[arg(long, alias = "encryption-guid")]
    pub guid: Option<retoc::FGuid>,

    /// Increase log verbosity.
    #[arg(short, long, global = true)]
    pub verbose: bool,

    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Print package info for legacy pak or IoStore.
    Info(InfoArgs),
    /// Build and print IoStore manifest data.
    Manifest(ManifestArgs),
    /// Extract packages, archives, or package directories.
    #[command(alias = "extract")]
    Unpack(UnpackArgs),
    /// Recursively extract every IoStore or legacy pak found below a directory.
    #[command(alias = "extract-dir")]
    UnpackDir(UnpackDirArgs),
    /// Package one explicit raw directory, legacy pak, archive, IoStore package, or package directory.
    Pack(PackArgs),
    /// Package every mod found below a mixed directory.
    PackDir(PackDirArgs),
    /// Patch raw assets in-place or rebuild installed IoStore mods with KawaiiPhysics porting.
    FixKawaiiPhysics(FixKawaiiPhysicsArgs),
}

#[derive(Parser, Debug)]
pub struct UnpackArgs {
    /// Input packages, archives, or package directories.
    #[arg(required = true)]
    pub input: Vec<PathBuf>,

    /// Output directory. Only valid with a single input. Defaults to a sibling directory named
    /// after the input file stem.
    #[arg(short, long)]
    pub output: Option<PathBuf>,

    /// Verbose retoc output.
    #[arg(short, long)]
    pub verbose: bool,

    /// Asset/package filters. IoStore only.
    #[arg(short, long)]
    pub filter: Vec<String>,

    /// Game Paks directory used for IoStore dependency containers.
    #[arg(long)]
    pub game_paks_dir: Option<PathBuf>,

    /// Open all game IoStore containers instead of only selected fast-path containers.
    #[arg(long)]
    pub full_iostore_check: bool,
}

#[derive(Parser, Debug)]
pub struct UnpackDirArgs {
    /// Directory to search for IoStore triples and legacy paks.
    pub input: PathBuf,

    /// Prefix for each generated output directory.
    #[arg(long, default_value = "unpacked_")]
    pub output_prefix: String,

    /// Verbose retoc output.
    #[arg(short, long)]
    pub verbose: bool,

    /// Asset/package filters. Applied to every IoStore item.
    #[arg(short, long)]
    pub filter: Vec<String>,

    /// Game Paks directory used for IoStore dependency containers.
    #[arg(long)]
    pub game_paks_dir: Option<PathBuf>,

    /// Open all game IoStore containers instead of only selected fast-path containers.
    #[arg(long)]
    pub full_iostore_check: bool,
}

#[derive(Parser, Debug)]
pub struct PackArgs {
    /// Raw directories, legacy paks, archives, or IoStore package paths/directories.
    #[arg(required = true)]
    pub input: Vec<PathBuf>,

    /// Output directory. Defaults to each input directory's parent.
    #[arg(short, long)]
    pub output: Option<PathBuf>,

    /// Put each packed mod into a separate child directory below --output.
    #[arg(long, alias = "per-mod-output-dir")]
    pub separate_output_dirs: bool,

    /// Mount point to write into the generated fake .pak.
    #[arg(long, default_value = "../../../")]
    pub mount_point: String,

    /// Path hash seed to write into the generated fake .pak.
    #[arg(long, default_value = "00000000")]
    pub path_hash_seed: String,

    /// Do not append the Marvel Rivals mod suffix to output names.
    #[arg(long)]
    pub no_mod_suffix: bool,

    /// Obfuscate generated IoStore containers.
    #[arg(long)]
    pub obfuscate: bool,

    /// IoStore compression method.
    #[arg(long, value_enum, default_value_t = CompressionArg::Oodle)]
    pub compression: CompressionArg,

    /// Port KawaiiPhysics assets while converting to IoStore.
    #[arg(long)]
    pub kawaii_physics: bool,

    /// USMAP used by KawaiiPhysics porting. If omitted, saved config is used, then the latest mapping is downloaded.
    #[arg(long)]
    pub kawaii_physics_usmap: Option<PathBuf>,

    /// Keep existing KawaiiPhysics Chains[0] untouched. By default they are rebuilt.
    #[arg(long)]
    pub keep_existing_chains: bool,

    /// JSON object of advanced KawaiiPhysics overrides.
    #[arg(long)]
    pub kawaii_options_json: Option<String>,

    /// Patch LODInfo.DefaultHiddenMaterials from carrier data.
    #[arg(long)]
    pub patch_default_hidden_mats: bool,

    /// Override LODInfo.DefaultHiddenMaterials using per-LOD integer bitmaps. Accepts comma-separated hex/decimal masks.
    #[arg(long, value_parser = parse_u64_bitmap, value_delimiter = ',')]
    pub default_hidden_material_bitmaps: Vec<u64>,

    /// Directory of vanilla legacy assets (e.g. from `unpack` on the game containers) at the same
    /// relative paths as the mod. Skeletal meshes are repaired against them: missing materials,
    /// DefaultHiddenMaterials and MaterialTag slot tags.
    #[arg(long)]
    pub vanilla_reference_dir: Option<PathBuf>,

    /// Game Paks directory used when repacking IoStore with dependencies.
    #[arg(long)]
    pub game_paks_dir: Option<PathBuf>,

    /// Open all game IoStore containers instead of only selected fast-path containers.
    #[arg(long)]
    pub full_iostore_check: bool,

    /// Write audio/movie folders (no .uasset files) as a stripped plain .pak: no file list
    /// and stored uncompressed. Folders with .uasset files are packed to IoStore as usual.
    #[arg(long)]
    pub strip: bool,
}

#[derive(Parser, Debug)]
pub struct PackDirArgs {
    /// Directory containing raw mod folders, legacy paks, archives, or IoStore package triples.
    pub input: PathBuf,

    /// Output directory. Defaults to the input directory's parent.
    #[arg(short, long)]
    pub output: Option<PathBuf>,

    /// Put each packed mod into a separate child directory below --output.
    #[arg(long, alias = "per-mod-output-dir")]
    pub separate_output_dirs: bool,

    /// Mount point to write into generated fake .pak files.
    #[arg(long, default_value = "../../../")]
    pub mount_point: String,

    /// Path hash seed to write into generated fake .pak files.
    #[arg(long, default_value = "00000000")]
    pub path_hash_seed: String,

    /// Do not append the Marvel Rivals mod suffix to output names.
    #[arg(long)]
    pub no_mod_suffix: bool,

    /// Obfuscate generated IoStore containers.
    #[arg(long)]
    pub obfuscate: bool,

    /// IoStore compression method.
    #[arg(long, value_enum, default_value_t = CompressionArg::Oodle)]
    pub compression: CompressionArg,

    /// Port KawaiiPhysics assets while converting to IoStore.
    #[arg(long)]
    pub kawaii_physics: bool,

    /// USMAP used by KawaiiPhysics porting. If omitted, saved config is used, then the latest mapping is downloaded.
    #[arg(long)]
    pub kawaii_physics_usmap: Option<PathBuf>,

    /// Keep existing KawaiiPhysics Chains[0] untouched. By default they are rebuilt.
    #[arg(long)]
    pub keep_existing_chains: bool,

    /// JSON object of advanced KawaiiPhysics overrides.
    #[arg(long)]
    pub kawaii_options_json: Option<String>,

    /// Patch LODInfo.DefaultHiddenMaterials from carrier data.
    #[arg(long)]
    pub patch_default_hidden_mats: bool,

    /// Override LODInfo.DefaultHiddenMaterials using per-LOD integer bitmaps. Accepts comma-separated hex/decimal masks.
    #[arg(long, value_parser = parse_u64_bitmap, value_delimiter = ',')]
    pub default_hidden_material_bitmaps: Vec<u64>,

    /// Game Paks directory used when repacking IoStore with dependencies. If omitted, saved GUI config is used.
    #[arg(long)]
    pub game_paks_dir: Option<PathBuf>,

    /// Open all game IoStore containers instead of only selected fast-path containers.
    #[arg(long)]
    pub full_iostore_check: bool,

    /// Write audio/movie folders (no .uasset files) as a stripped plain .pak: no file list
    /// and stored uncompressed. Folders with .uasset files are packed to IoStore as usual.
    #[arg(long)]
    pub strip: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum CompressionArg {
    None,
    Zlib,
    Zstd,
    Lz4,
    Oodle,
}

#[derive(Parser, Debug)]
pub struct InfoArgs {
    /// Package path, archive, or directory.
    pub input: PathBuf,
}

#[derive(Parser, Debug)]
pub struct ManifestArgs {
    /// IoStore .utoc/.ucas/.pak path or directory containing IoStore packages.
    pub input: PathBuf,

    /// Write manifest JSON to a file.
    #[arg(short, long)]
    pub output: Option<PathBuf>,

    /// Print retoc to-legacy filter paths instead of manifest JSON.
    #[arg(long)]
    pub filters: bool,
}

#[derive(Parser, Debug)]
pub struct FixKawaiiPhysicsArgs {
    /// Optional unpacked/raw asset directory to patch in-place. If omitted, installed IoStore mods are rebuilt using saved GUI config.
    pub input: Option<PathBuf>,

    /// Directory for rebuilt mods.
    #[arg(short, long, default_value = "fixed-mods")]
    pub output: PathBuf,

    /// USMAP used by KawaiiPhysics porting. If omitted, saved config is used, then latest mapping is downloaded.
    #[arg(short, long)]
    pub usmap: Option<PathBuf>,

    /// Keep existing KawaiiPhysics Chains[0] untouched. By default they are rebuilt.
    #[arg(long)]
    pub keep_existing_chains: bool,

    /// JSON object of advanced KawaiiPhysics overrides.
    #[arg(long)]
    pub kawaii_options_json: Option<String>,

    /// Patch LODInfo.DefaultHiddenMaterials from carrier data.
    #[arg(long)]
    pub patch_default_hidden_mats: bool,

    /// Override LODInfo.DefaultHiddenMaterials using per-LOD integer bitmaps. Accepts comma-separated hex/decimal masks.
    #[arg(long, value_parser = parse_u64_bitmap, value_delimiter = ',')]
    pub default_hidden_material_bitmaps: Vec<u64>,
}

#[cfg(test)]
mod tests {
    use super::{normalize_windows_output_args, Args, Command, Parser};
    use std::path::PathBuf;

    #[test]
    fn parses_custom_aes_key_and_guid() {
        let args = Args::try_parse_from([
            "retoc-rivals-cli",
            "--aes-key",
            "0102030405060708090A0B0C0D0E0F101112131415161718191A1B1C1D1E1F20",
            "--guid",
            "01234567-89AB-CDEF-FEDC-BA9876543210",
            "info",
            "mod.pak",
        ])
        .unwrap();

        assert_eq!(
            args.guid.unwrap().to_string(),
            "0123456789ABCDEFFEDCBA9876543210"
        );
        assert!(args.aes_key.is_some());
    }

    #[test]
    fn crypto_overrides_are_absent_by_default() {
        let args = Args::try_parse_from(["retoc-rivals-cli", "info", "mod.pak"]).unwrap();
        assert!(args.aes_key.is_none());
        assert!(args.guid.is_none());
    }

    #[test]
    fn chain_rebuild_is_default() {
        let args =
            Args::try_parse_from(["retoc-rivals-cli", "pack", "mod.zip", "--kawaii-physics"])
                .unwrap();
        let Command::Pack(pack) = args.command else {
            panic!("expected pack");
        };
        assert!(!pack.keep_existing_chains);
        assert!(pack.kawaii_options_json.is_none());

        let args = Args::try_parse_from([
            "retoc-rivals-cli",
            "fix-kawaii-physics",
            "raw-assets",
            "--keep-existing-chains",
            "--kawaii-options-json",
            r#"{"damping":0.25}"#,
        ])
        .unwrap();
        let Command::FixKawaiiPhysics(fix) = args.command else {
            panic!("expected fix-kawaii-physics");
        };
        assert!(fix.keep_existing_chains);
        assert_eq!(
            fix.kawaii_options_json.as_deref(),
            Some(r#"{"damping":0.25}"#)
        );
    }

    #[test]
    fn repairs_output_swallowed_by_windows_trailing_backslash_quote() {
        let args = normalize_windows_output_args([
            "retoc-rivals-cli",
            "pack-dir",
            r#"C:\Mods\Jubilee Reworked_9999999_P" -o C:\Output\lol2"#,
        ]);
        let args = Args::try_parse_from(args).unwrap();
        let Command::PackDir(pack) = args.command else {
            panic!("expected pack-dir");
        };
        assert_eq!(
            pack.input,
            PathBuf::from(r"C:\Mods\Jubilee Reworked_9999999_P")
        );
        assert_eq!(pack.output, Some(PathBuf::from(r"C:\Output\lol2")));
    }
}
