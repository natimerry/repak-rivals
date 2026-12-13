use std::fs::{self, File};
use std::path::Path;
use std::process::{Command, Output};

#[test]
fn info_names_the_missing_companion_regardless_of_input_file() {
    let directory = tempfile::tempdir().unwrap();
    let pak = directory.path().join("example.pak");
    let utoc = directory.path().join("example.UTOC");
    fs::write(&pak, b"").unwrap();
    fs::write(&utoc, b"").unwrap();

    for input in [&pak, &utoc] {
        let output = run_cli("info", input, None);
        assert!(!output.status.success());
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(stderr.contains("missing example.ucas"), "{stderr}");
        assert!(!stderr.contains("Failed to read legacy pak"), "{stderr}");
    }
}

#[test]
fn pack_copies_complete_sets_addressed_by_relative_path() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path();
    for name in ["complete.pak", "complete.UTOC", "complete.UCAS"] {
        fs::write(input.join(name), name).unwrap();
    }

    let output = Command::new(env!("CARGO_BIN_EXE_retoc-rivals-cli"))
        .current_dir(input)
        .args(["pack", "complete.pak", "--output", "output"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        fs::read(input.join("output/complete_9999999_P.utoc")).unwrap(),
        b"complete.UTOC"
    );
    assert_eq!(
        fs::read(input.join("output/complete_9999999_P.ucas")).unwrap(),
        b"complete.UCAS"
    );
}

#[test]
fn pack_dir_reports_each_incomplete_set_before_copying_complete_sets() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("input");
    let nested = input.join("nested");
    fs::create_dir_all(&nested).unwrap();
    for name in ["complete.pak", "complete.utoc", "complete.ucas"] {
        fs::write(input.join(name), name).unwrap();
    }
    fs::write(nested.join("first.pak"), b"").unwrap();
    fs::write(nested.join("first.utoc"), b"").unwrap();
    fs::write(nested.join("second.ucas"), b"").unwrap();
    let destination = directory.path().join("output");

    let output = run_cli("pack-dir", &input, Some(&destination));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr.matches("missing first.ucas").count(), 1, "{stderr}");
    assert!(
        stderr.contains("missing second.pak, second.utoc"),
        "{stderr}"
    );
    assert!(!destination.exists());
}

#[test]
fn pack_dir_reports_an_incomplete_set_beside_a_same_named_raw_folder() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path().join("input");
    let raw_mod = input.join("Example");
    fs::create_dir_all(&raw_mod).unwrap();
    fs::write(raw_mod.join("mesh.uasset"), b"").unwrap();
    fs::write(input.join("Example.pak"), b"").unwrap();
    fs::write(input.join("Example.utoc"), b"").unwrap();
    let destination = directory.path().join("output");

    let output = run_cli("pack-dir", &input, Some(&destination));
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("missing Example.ucas"), "{stderr}");
    assert!(!destination.exists());
}

#[test]
fn unpack_dir_reports_an_incomplete_set_once_and_extracts_legacy_paks() {
    let directory = tempfile::tempdir().unwrap();
    let input = directory.path();
    fs::write(input.join("partial.utoc"), b"").unwrap();
    fs::write(input.join("partial.ucas"), b"").unwrap();

    let pak = File::create(input.join("legacy.pak")).unwrap();
    let mut writer =
        repak::PakBuilder::new().writer(pak, repak::Version::V11, "../../../".to_string(), Some(0));
    writer.write_file("test.txt", false, b"payload").unwrap();
    writer.write_index().unwrap();

    let output = run_cli("unpack-dir", input, None);
    assert!(!output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Successful extractions: 1"), "{stdout}");
    assert!(stdout.contains("Failed extractions: 1"), "{stdout}");
    assert!(stdout.contains("missing partial.pak"), "{stdout}");
    assert_eq!(
        fs::read(input.join("unpacked_legacy/test.txt")).unwrap(),
        b"payload"
    );
}

fn run_cli(command: &str, input: &Path, destination: Option<&Path>) -> Output {
    let mut process = Command::new(env!("CARGO_BIN_EXE_retoc-rivals-cli"));
    process.arg(command).arg(input);
    if let Some(destination) = destination {
        process.arg("--output").arg(destination);
    }
    process.output().unwrap()
}
