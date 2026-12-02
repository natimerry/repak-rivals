use std::fs::{self, File};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Output};

fn write_iostore_set(folder: &Path, name: &str) {
    fs::create_dir_all(folder).unwrap();
    for extension in ["pak", "utoc", "ucas"] {
        fs::write(folder.join(format!("{name}.{extension}")), name.as_bytes()).unwrap();
    }
}

fn pack_dir(input: &Path, output: &Path, flags: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_retoc-rivals-cli"))
        .arg("pack-dir")
        .arg(input)
        .arg("--output")
        .arg(output)
        .args(flags)
        .output()
        .unwrap()
}

fn collision_error(result: Output) -> String {
    assert!(
        !result.status.success(),
        "pack-dir unexpectedly succeeded:\n{}",
        String::from_utf8_lossy(&result.stdout)
    );
    String::from_utf8(result.stderr).unwrap()
}

#[test]
fn duplicate_stems_abort_before_copying_even_with_separate_output_dirs() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("inputs");
    let output = temp.path().join("outputs");
    let first = input.join("01");
    let second = input.join("02");
    write_iostore_set(&input.join("00"), "Unique");
    write_iostore_set(&first, "Duplicate");
    write_iostore_set(&second, "Duplicate");

    let error = collision_error(pack_dir(&input, &output, &["--separate-output-dirs"]));

    assert!(
        error.contains(&*first.join("Duplicate.utoc").to_string_lossy()),
        "{error}"
    );
    assert!(
        error.contains(&*second.join("Duplicate.utoc").to_string_lossy()),
        "{error}"
    );
    assert!(error.contains("Duplicate_9999999_P.pak"), "{error}");
    assert!(
        !output.exists(),
        "a package was written before preflight completed"
    );
}

#[test]
fn adding_default_suffix_can_create_an_output_collision() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("inputs");
    let output = temp.path().join("outputs");
    write_iostore_set(&input.join("01"), "Example");
    write_iostore_set(&input.join("02"), "Example_9999999_P");
    fs::create_dir(&output).unwrap();
    let existing_pak = output.join("Example_9999999_P.pak");
    fs::write(&existing_pak, b"existing output").unwrap();

    let error = collision_error(pack_dir(&input, &output, &[]));

    assert!(error.contains("Example.utoc"), "{error}");
    assert!(error.contains("Example_9999999_P.utoc"), "{error}");
    assert_eq!(fs::read(existing_pak).unwrap(), b"existing output");
    assert_eq!(fs::read_dir(output).unwrap().count(), 1);
}

#[test]
fn distinct_separate_output_dirs_allow_replacing_existing_packages() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("inputs");
    let output = temp.path().join("outputs");
    write_iostore_set(&input.join("01"), "Example");
    write_iostore_set(&input.join("02"), "Example_9999999_P");
    let first_pak = output.join("Example/Example_9999999_P.pak");
    fs::create_dir_all(first_pak.parent().unwrap()).unwrap();
    fs::write(&first_pak, b"old output").unwrap();

    let result = pack_dir(&input, &output, &["--separate-output-dirs"]);

    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert_eq!(fs::read(first_pak).unwrap(), b"Example");
    assert_eq!(
        fs::read(output.join("Example_9999999_P/Example_9999999_P.pak")).unwrap(),
        b"Example_9999999_P"
    );
}

#[test]
fn repacking_to_a_nested_output_dir_updates_the_existing_package() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("inputs");
    let output = input.join("ready");
    let source = input.join("source");
    write_iostore_set(&source, "Example");
    let initial = pack_dir(&input, &output, &[]);
    assert!(initial.status.success(), "{initial:?}");
    fs::write(source.join("Example.pak"), b"updated").unwrap();

    let result = pack_dir(&input, &output, &[]);

    assert!(result.status.success(), "{result:?}");
    assert_eq!(
        fs::read(output.join("Example_9999999_P.pak")).unwrap(),
        b"updated"
    );
}

#[test]
fn raw_mod_colliding_with_a_zip_payload_is_rejected_before_packing() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("inputs");
    let output = temp.path().join("outputs");
    let raw = input.join("Example");
    let wwise = raw.join("Content/WwiseAudio");
    fs::create_dir_all(&wwise).unwrap();
    fs::write(wwise.join("example.wem"), b"raw payload").unwrap();
    let archive = input.join("download.zip");
    let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
    for name in ["Example.pak", "Example.utoc", "Example.ucas"] {
        zip.start_file(name, zip::write::SimpleFileOptions::default())
            .unwrap();
        zip.write_all(b"archive payload").unwrap();
    }
    zip.finish().unwrap();

    let error = collision_error(pack_dir(&input, &output, &["--strip"]));

    assert!(error.contains(&*raw.to_string_lossy()), "{error}");
    assert!(error.contains(&*archive.to_string_lossy()), "{error}");
    assert!(error.contains("Example.utoc"), "{error}");
    assert!(
        !output.exists(),
        "a package was written before preflight completed"
    );
}

#[cfg(windows)]
#[test]
fn output_names_differing_only_by_case_collide_on_windows() {
    let temp = tempfile::tempdir().unwrap();
    let input = temp.path().join("inputs");
    let output = temp.path().join("outputs");
    write_iostore_set(&input.join("01"), "MOD");
    write_iostore_set(&input.join("02"), "mod");

    let error = collision_error(pack_dir(&input, &output, &["--separate-output-dirs"]));

    assert!(error.contains("MOD.utoc"), "{error}");
    assert!(error.contains("mod.utoc"), "{error}");
    assert!(!output.exists());
}
