use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

fn run(args: &[&Path]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_quark"))
        .args(args)
        .output()
        .unwrap()
}
fn success(out: Output) -> Output {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    out
}
#[test]
fn single_stream_cli_roundtrips_and_reports_actual_integrity() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let input = tmp.path().join("ordinary notes.txt");
    let payload = b"An ordinary single-stream CLI note.\n".repeat(32);
    fs::write(&input, &payload).unwrap();
    for (prefix, suffix, integrity) in [
        ("gzip", "gz", "GZIP CRC32 and ISIZE"),
        ("zstd", "zst", "frame checksum verified"),
    ] {
        let archive = tmp.path().join(format!("renamed.{suffix}"));
        let restored = tmp.path().join(format!("new file {prefix}.txt"));
        let create = format!("{prefix}-create");
        let list = format!("{prefix}-list");
        let verify = format!("{prefix}-verify");
        let extract = format!("{prefix}-extract");
        let created = run(&[Path::new(&create), &archive, &input]);
        if prefix == "zstd" && !cfg!(feature = "zstd-streams") {
            assert_eq!(created.status.code(), Some(1));
            assert!(String::from_utf8_lossy(&created.stderr)
                .contains("Zstandard support is not enabled"));
            assert!(!archive.exists());
            continue;
        }
        success(created);
        let listing = success(run(&[Path::new(&list), &archive]));
        assert_eq!(
            String::from_utf8_lossy(&listing.stdout),
            format!("0\t?\t{}\trenamed\n", fs::metadata(&archive).unwrap().len())
        );
        assert!(String::from_utf8_lossy(&listing.stderr).contains("Header probe only"));
        assert!(String::from_utf8_lossy(&listing.stderr).contains("payload checksum not verified"));
        let verified = success(run(&[Path::new(&verify), &archive]));
        assert!(String::from_utf8_lossy(&verified.stdout)
            .contains(&format!("Decoded {} bytes", payload.len())));
        assert!(String::from_utf8_lossy(&verified.stdout).contains(integrity));
        let extracted = success(run(&[Path::new(&extract), &archive, &restored]));
        assert!(String::from_utf8_lossy(&extracted.stderr).contains(integrity));
        assert_eq!(fs::read(&restored).unwrap(), payload);
        assert!(!run(&[Path::new(&extract), &archive, &restored])
            .status
            .success());
        assert_eq!(fs::read(&restored).unwrap(), payload);
        assert!(!run(&[Path::new(&create), &archive, &input])
            .status
            .success());
        assert_eq!(
            run(&[Path::new(&verify), &archive, Path::new("0")])
                .status
                .code(),
            Some(2)
        );
    }
}

#[test]
fn compound_cli_roundtrips_with_outer_only_checksum_and_selected_entries() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let folder = tmp.path().join("album");
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("note.txt"), b"hello").unwrap();
    fs::write(folder.join("café.txt"), b"second").unwrap();
    for (prefix, suffix, integrity) in [
        ("tar-gzip", "tar.gz", "Outer GZIP CRC32 and ISIZE"),
        ("tar-zstd", "tar.zst", "frame checksum verified"),
    ] {
        let archive = tmp.path().join(format!("ordinary.{suffix}"));
        let create = format!("{prefix}-create-pax");
        let list = format!("{prefix}-list");
        let verify = format!("{prefix}-verify");
        let preview = format!("{prefix}-preview");
        let extract = format!("{prefix}-extract");
        let done = run(&[Path::new(&create), &archive, &folder]);
        if prefix == "tar-zstd" && !cfg!(feature = "zstd-streams") {
            assert_eq!(done.status.code(), Some(1));
            assert!(String::from_utf8_lossy(&done.stderr)
                .contains("Zstandard compound TAR support is not enabled"));
            assert!(!archive.exists());
            continue;
        }
        success(done);
        let listed = success(run(&[Path::new(&list), &archive]));
        let rows = String::from_utf8_lossy(&listed.stdout);
        assert!(
            rows.contains("\t6\t?\talbum/café.txt\n")
                || rows.contains("\t6\t?\talbum/cafe\u{301}.txt\n"),
            "{rows}"
        );
        let note = rows
            .lines()
            .find(|line| line.ends_with("\talbum/note.txt"))
            .unwrap();
        let id = note.split('\t').next().unwrap();
        assert!(note.contains("\t5\t?\t"));
        let warning = String::from_utf8_lossy(&listed.stderr);
        assert!(warning.contains(integrity));
        assert!(warning.contains("TAR has no per-file checksum"));
        assert!(warning.contains("per-member compressed size unavailable"));
        let verified = success(run(&[Path::new(&verify), &archive, Path::new(id)]));
        assert!(String::from_utf8_lossy(&verified.stdout).contains("Read 1 files"));
        assert!(String::from_utf8_lossy(&verified.stdout).contains("TAR has no per-file checksum"));
        let shown = success(run(&[Path::new(&preview), &archive, Path::new(id)]));
        assert_eq!(shown.stdout, b"68 65 6c 6c 6f \n");
        assert!(String::from_utf8_lossy(&shown.stderr).contains("bounded prefix"));
        let selected = tmp.path().join(format!("selected-{prefix}"));
        success(run(&[
            Path::new(&extract),
            &archive,
            &selected,
            Path::new(id),
        ]));
        assert_eq!(fs::read(selected.join("album/note.txt")).unwrap(), b"hello");
        assert!(!selected.join("album/café.txt").exists());
        let all = tmp.path().join(format!("all-{prefix}"));
        let restored = success(run(&[Path::new(&extract), &archive, &all]));
        assert!(String::from_utf8_lossy(&restored.stderr).contains("TAR has no per-file checksum"));
        assert_eq!(fs::read(all.join("album/note.txt")).unwrap(), b"hello");
        assert_eq!(fs::read(all.join("album/café.txt")).unwrap(), b"second");
        assert!(!run(&[Path::new(&extract), &archive, &all]).status.success());
        assert_eq!(fs::read(all.join("album/note.txt")).unwrap(), b"hello");
        let wrong = if prefix == "tar-gzip" {
            "gzip-list"
        } else {
            "zstd-list"
        };
        assert!(!run(&[Path::new(wrong), &archive]).status.success());
        assert!(!run(&[Path::new(&create), &archive, &folder])
            .status
            .success());
    }
}

#[test]
fn help_reports_actual_zstandard_feature() {
    let help = success(run(&[Path::new("help")]));
    let text = String::from_utf8_lossy(&help.stdout);
    assert!(text.contains("gzip-list"));
    assert!(text.contains("tar-zstd-create-pax"));
    assert!(text.contains(if cfg!(feature = "zstd-streams") {
        "Zstandard in this build: enabled"
    } else {
        "Zstandard in this build: disabled"
    }));
}

#[cfg(not(feature = "zstd-streams"))]
#[test]
fn every_disabled_zstd_route_rejects_before_using_paths() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let missing = tmp.path().join("missing.zst");
    let missing_compound = tmp.path().join("missing.tar.zst");
    let output = tmp.path().join("existing");
    fs::write(&output, b"preserve existing output").unwrap();
    for args in [
        vec![Path::new("zstd-list"), missing.as_path()],
        vec![Path::new("zstd-verify"), missing.as_path()],
        vec![
            Path::new("zstd-extract"),
            missing.as_path(),
            output.as_path(),
        ],
        vec![
            Path::new("zstd-create"),
            output.as_path(),
            missing.as_path(),
        ],
        vec![Path::new("tar-zstd-list"), missing_compound.as_path()],
        vec![Path::new("tar-zstd-verify"), missing_compound.as_path()],
        vec![
            Path::new("tar-zstd-preview"),
            missing_compound.as_path(),
            Path::new("0"),
        ],
        vec![
            Path::new("tar-zstd-extract"),
            missing_compound.as_path(),
            output.as_path(),
        ],
        vec![
            Path::new("tar-zstd-create"),
            output.as_path(),
            missing.as_path(),
        ],
        vec![
            Path::new("tar-zstd-create-pax"),
            output.as_path(),
            missing.as_path(),
        ],
    ] {
        let failed = run(&args);
        assert_eq!(failed.status.code(), Some(1));
        let message = String::from_utf8_lossy(&failed.stderr);
        assert!(
            message.contains("not enabled") && message.contains("zstd-streams"),
            "{message}"
        );
        assert!(failed.stdout.is_empty());
        assert_eq!(fs::read(&output).unwrap(), b"preserve existing output");
    }
    assert!(!missing.exists() && !missing_compound.exists());
}

#[cfg(feature = "zstd-streams")]
#[test]
fn genuine_native_checksum_free_frames_do_not_claim_checksum_verified() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let payload = b"An ordinary checksum-free Zstandard note.\n";
    // Ordinary fixtures generated by official Zstd 1.5.7 --no-check.
    // External decoder was used to independently verify exact content.
    let stream = tmp.path().join("checksum-free.zst");
    fs::write(&stream, include_bytes!("fixtures/checksum-free.zst")).unwrap();
    let check = success(run(&[Path::new("zstd-verify"), &stream]));
    let text = String::from_utf8_lossy(&check.stdout);
    assert!(text.contains("Decoded 42 bytes") && text.contains("no frame checksum present"));
    assert!(!text.contains("checksum verified"));
    let restored = tmp.path().join("new-file.txt");
    let extracted = success(run(&[Path::new("zstd-extract"), &stream, &restored]));
    assert!(String::from_utf8_lossy(&extracted.stderr).contains("no frame checksum present"));
    assert!(!String::from_utf8_lossy(&extracted.stderr).contains("checksum verified"));
    assert_eq!(fs::read(&restored).unwrap(), payload);

    let compound = tmp.path().join("checksum-free.tar.zst");
    fs::write(&compound, include_bytes!("fixtures/checksum-free.tar.zst")).unwrap();
    let listed = success(run(&[Path::new("tar-zstd-list"), &compound]));
    assert_eq!(listed.stdout, b"0\t42\t?\tnote.txt\n");
    for result in [
        listed.stderr,
        success(run(&[Path::new("tar-zstd-verify"), &compound])).stdout,
    ] {
        let text = String::from_utf8_lossy(&result);
        assert!(
            text.contains("no frame checksum present") && text.contains("no per-file checksum")
        );
        assert!(!text.contains("checksum verified"));
    }
    let all = tmp.path().join("new-directory");
    let extracted = success(run(&[
        Path::new("tar-zstd-extract"),
        &compound,
        &all,
        Path::new("0"),
    ]));
    let text = String::from_utf8_lossy(&extracted.stderr);
    assert!(text.contains("no frame checksum present") && text.contains("no per-file checksum"));
    assert!(!text.contains("checksum verified"));
    assert_eq!(fs::read(all.join("note.txt")).unwrap(), payload);
    assert!(!run(&[
        Path::new("tar-zstd-extract"),
        &compound,
        &all,
        Path::new("0")
    ])
    .status
    .success());
    assert_eq!(fs::read(all.join("note.txt")).unwrap(), payload);
}

#[test]
fn unchanged_zip_parallel_and_tar_routes_match_direct_services() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let inputs = ["alpha.txt", "beta.txt", "gamma.txt"].map(|n| tmp.path().join(n));
    for (i, input) in inputs.iter().enumerate() {
        fs::write(input, format!("ordinary input {i}\n").repeat(24)).unwrap();
    }
    for (command, extension) in [
        ("create", "zip"),
        ("create-parallel", "zip"),
        ("tar-create", "tar"),
        ("tar-create-pax", "tar"),
    ] {
        let output = tmp.path().join(format!("{command}.{extension}"));
        let expected = tmp.path().join(format!("{command}-direct.{extension}"));
        let mut args = vec![Path::new(command), output.as_path()];
        args.extend(inputs.iter().map(|p| p.as_path()));
        success(run(&args));
        let control = quark_app::Control::default();
        match command {
            "create" => {
                quark_app::create_zip(
                    &inputs,
                    &expected,
                    quark_formats::WriteMethod::Deflate,
                    &control,
                )
                .unwrap();
            }
            "create-parallel" => {
                quark_app::create_zip_parallel(&inputs, &expected, &control).unwrap();
            }
            "tar-create" => {
                quark_app::tar_session::create_tar(&inputs, &expected, &control).unwrap();
            }
            "tar-create-pax" => {
                quark_app::tar_session::create_tar_pax(&inputs, &expected, &control).unwrap();
            }
            _ => unreachable!(),
        }
        assert_eq!(fs::read(&output).unwrap(), fs::read(&expected).unwrap());
        let verify = if extension == "zip" {
            "verify"
        } else {
            "tar-verify"
        };
        success(run(&[Path::new(verify), &output]));
    }
}
