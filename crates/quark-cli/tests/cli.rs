use std::{fs, process::Command};
#[test]
fn command_line_roundtrip_and_exit_codes() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let input = tmp.path().join("hello world.txt");
    fs::write(&input, b"CLI roundtrip\n").unwrap();
    let archive = tmp.path().join("output.zip");
    let exe = env!("CARGO_BIN_EXE_quark");
    let run = |args: &[&std::path::Path]| Command::new(exe).args(args).output().unwrap();
    use std::path::Path;
    assert!(run(&[Path::new("create"), &archive, &input])
        .status
        .success());
    let list = run(&[Path::new("list"), &archive]);
    assert!(list.status.success());
    assert!(String::from_utf8_lossy(&list.stdout).contains("hello world.txt"));
    let search = run(&[Path::new("search"), &archive, Path::new("HELLO")]);
    assert!(search.status.success());
    assert!(String::from_utf8_lossy(&search.stdout).contains("hello world.txt"));
    assert!(run(&[Path::new("verify"), &archive]).status.success());
    let dest = tmp.path().join("restored");
    assert!(run(&[Path::new("extract"), &archive, &dest])
        .status
        .success());
    assert_eq!(
        fs::read(dest.join("hello world.txt")).unwrap(),
        b"CLI roundtrip\n"
    );
    let renamed = tmp.path().join("single name.txt");
    assert!(run(&[
        Path::new("extract-file"),
        &archive,
        Path::new("0"),
        &renamed
    ])
    .status
    .success());
    assert_eq!(fs::read(&renamed).unwrap(), b"CLI roundtrip\n");
    assert!(!run(&[
        Path::new("extract-file"),
        &archive,
        Path::new("0"),
        &renamed
    ])
    .status
    .success());
    assert!(!run(&[Path::new("extract"), &archive, &dest])
        .status
        .success());
    assert!(!run(&[Path::new("create"), &archive, &input])
        .status
        .success());
    assert_eq!(run(&[Path::new("list")]).status.code(), Some(2));
}

#[test]
fn redirected_list_and_search_preserve_exact_output_bytes() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let inputs = ["alpha note.txt", "café.txt"].map(|name| tmp.path().join(name));
    fs::write(&inputs[0], b"first").unwrap();
    fs::write(&inputs[1], b"second").unwrap();
    let archive = tmp.path().join("ordinary.zip");
    quark_app::create_zip(
        &inputs,
        &archive,
        quark_formats::WriteMethod::Store,
        &quark_app::Control::default(),
    )
    .unwrap();
    let exe = env!("CARGO_BIN_EXE_quark");
    let list = Command::new(exe)
        .arg("list")
        .arg(&archive)
        .output()
        .unwrap();
    assert!(list.status.success());
    assert_eq!(
        list.stdout,
        "0\t5\t5\talpha note.txt\n1\t6\t6\tcafé.txt\n".as_bytes()
    );
    assert!(list.stderr.is_empty());
    let search = Command::new(exe)
        .arg("search")
        .arg(&archive)
        .arg("CAFÉ")
        .output()
        .unwrap();
    assert!(search.status.success());
    assert_eq!(search.stdout, "1\t6\tcafé.txt\n".as_bytes());
    assert!(search.stderr.is_empty());
}

#[test]
fn explicit_creation_presets_roundtrip_and_balanced_default() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let input = tmp.path().join("ordinary notes.txt");
    let payload = b"An ordinary repeated line of text for the speed preset.\n".repeat(4096);
    fs::write(&input, &payload).unwrap();
    let fast = tmp.path().join("fast.zip");
    let normal = tmp.path().join("balanced.zip");
    let expected_normal = tmp.path().join("expected-balanced.zip");
    let expected_fast = tmp.path().join("expected-fast.zip");
    let exp = tmp.path().join("experimental.zip");
    let expected_exp = tmp.path().join("expected-experimental.zip");
    let store = tmp.path().join("store.zip");
    let expected_store = tmp.path().join("expected-store.zip");
    let exe = env!("CARGO_BIN_EXE_quark");
    use quark_formats::WriteMethod;
    for (command, output, expected, method) in [
        ("create", &normal, &expected_normal, WriteMethod::Deflate),
        (
            "create-fast",
            &fast,
            &expected_fast,
            WriteMethod::DeflateFast,
        ),
        (
            "create-fast-experimental",
            &exp,
            &expected_exp,
            WriteMethod::DeflateFastExperimental,
        ),
        ("create-store", &store, &expected_store, WriteMethod::Store),
    ] {
        let created = Command::new(exe)
            .arg(command)
            .arg(output)
            .arg(&input)
            .output()
            .unwrap();
        assert!(created.status.success());
        if command == "create-fast-experimental" {
            assert!(String::from_utf8_lossy(&created.stderr)
                .contains("Experimental Fast: speed and archive size vary"));
        } else {
            assert!(!String::from_utf8_lossy(&created.stderr).contains("Experimental Fast"));
        }
        quark_app::create_zip(
            std::slice::from_ref(&input),
            expected,
            method,
            &quark_app::Control::default(),
        )
        .unwrap();
        assert_eq!(fs::read(output).unwrap(), fs::read(expected).unwrap());
        assert!(Command::new(exe)
            .arg("verify")
            .arg(output)
            .output()
            .unwrap()
            .status
            .success());
        let restored = tmp.path().join(format!("restored-{command}"));
        assert!(Command::new(exe)
            .arg("extract")
            .arg(output)
            .arg(&restored)
            .output()
            .unwrap()
            .status
            .success());
        assert_eq!(
            fs::read(restored.join("ordinary notes.txt")).unwrap(),
            payload
        );
    }
    assert_ne!(fs::read(&normal).unwrap(), fs::read(&fast).unwrap());
    assert_ne!(fs::read(&normal).unwrap(), fs::read(&store).unwrap());
    assert_ne!(fs::read(&fast).unwrap(), fs::read(&store).unwrap());
    let original = fs::read(&store).unwrap();
    assert!(!Command::new(exe)
        .arg("create-store")
        .arg(&store)
        .arg(&input)
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(fs::read(&store).unwrap(), original);
}

#[test]
fn extraction_durability_commands_report_effective_mode() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let inputs = [tmp.path().join("a.txt"), tmp.path().join("b.txt")];
    fs::write(&inputs[0], b"one").unwrap();
    fs::write(&inputs[1], b"two").unwrap();
    let archive = tmp.path().join("ordinary.zip");
    quark_app::create_zip(
        &inputs,
        &archive,
        quark_formats::WriteMethod::Deflate,
        &quark_app::Control::default(),
    )
    .unwrap();
    for (command, dest, notice) in [
        ("extract", "fast", "OS-buffered extraction"),
        ("extract-strict", "strict", "Each file synchronized"),
    ] {
        let out = Command::new(env!("CARGO_BIN_EXE_quark"))
            .arg(command)
            .arg(&archive)
            .arg(tmp.path().join(dest))
            .output()
            .unwrap();
        assert!(out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains(notice));
        assert_eq!(
            fs::read(tmp.path().join(dest).join("a.txt")).unwrap(),
            b"one"
        );
        assert_eq!(
            fs::read(tmp.path().join(dest).join("b.txt")).unwrap(),
            b"two"
        );
    }
    let out = Command::new(env!("CARGO_BIN_EXE_quark"))
        .arg("extract")
        .arg(&archive)
        .arg(tmp.path().join("single"))
        .arg("0")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("Each file synchronized"));
}
