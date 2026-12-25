use quark_desktop::DesktopBackend;
use quark_ui::*;
use std::fs;

#[test]
fn actual_backend_roundtrip_search_preview_and_safe_destination() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let input = tmp.path().join("read me.txt");
    fs::write(&input, b"Quark preview\n").unwrap();
    let archive = tmp.path().join("result.zip");
    let backend = DesktopBackend::default();
    let control = OperationControl::default();
    let created = backend
        .execute(
            Request::Create {
                inputs: vec![input],
                output: archive.clone(),
                preset: CreatePreset::Standard,
            },
            &control,
        )
        .unwrap();
    assert!(matches!(created, Response::Completed(_)));
    let Response::Opened(opened) = backend
        .execute(
            Request::Open {
                path: archive.clone(),
            },
            &control,
        )
        .unwrap()
    else {
        panic!("Expected archive")
    };
    assert_eq!(opened.entry_count, 1);
    assert_eq!(opened.size, Some(fs::metadata(&archive).unwrap().len()));
    assert_eq!(opened.page.rows.len(), 1);
    let RowTarget::Entry(id) = opened.page.rows[0].target else {
        panic!("Expected file")
    };
    let Response::Page(found) = backend
        .execute(
            Request::Search {
                session: opened.session,
                query: "read me".into(),
                offset: 0,
                limit: PAGE_LIMIT,
            },
            &control,
        )
        .unwrap()
    else {
        panic!("Expected page")
    };
    assert_eq!(found.total, 1);
    let Response::Preview(preview) = backend
        .execute(
            Request::Preview {
                session: opened.session,
                entry: id,
                limit: 64,
            },
            &control,
        )
        .unwrap()
    else {
        panic!("Expected preview")
    };
    assert_eq!(preview.bytes, b"Quark preview\n");
    assert!(preview.crc_verified);
    assert!(!preview.truncated);
    let existing = tmp.path().join("result");
    fs::create_dir(&existing).unwrap();
    fs::write(existing.join("keep"), b"unmodified").unwrap();
    let Response::Completed(extracted) = backend
        .execute(
            Request::Extract {
                session: opened.session,
                selection: Selection::All,
                destination: tmp.path().into(),
                preset: ExtractionPreset::OsBuffered,
            },
            &control,
        )
        .unwrap()
    else {
        panic!("Expected output")
    };
    assert_eq!(extracted.output, tmp.path().join("result (2)"));
    assert_eq!(
        fs::read(extracted.output.join("read me.txt")).unwrap(),
        b"Quark preview\n"
    );
    assert_eq!(fs::read(existing.join("keep")).unwrap(), b"unmodified");
    let cancelled = OperationControl::default();
    cancelled.cancel();
    assert!(backend
        .execute(
            Request::Extract {
                session: opened.session,
                selection: Selection::All,
                destination: tmp.path().into(),
                preset: ExtractionPreset::OsBuffered,
            },
            &cancelled
        )
        .is_err());
    assert!(!tmp.path().join("result (3)").exists());
    let Response::Opened(new) = backend
        .execute(Request::Open { path: archive }, &control)
        .unwrap()
    else {
        panic!("Expected fresh session")
    };
    assert_ne!(new.session, opened.session);
    assert!(backend
        .execute(
            Request::Preview {
                session: opened.session,
                entry: id,
                limit: 64
            },
            &control
        )
        .is_err());
}

#[test]
fn folder_targets_expand_once_and_single_file_has_explicit_output() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let folder = tmp.path().join("folder");
    fs::create_dir_all(folder.join("child")).unwrap();
    fs::write(folder.join("a.txt"), b"A").unwrap();
    fs::write(folder.join("child/b.txt"), b"B").unwrap();
    let other = tmp.path().join("other.txt");
    fs::write(&other, b"outside folder").unwrap();
    let zip = tmp.path().join("sample.zip");
    let backend = DesktopBackend::default();
    let control = OperationControl::default();
    backend
        .execute(
            Request::Create {
                inputs: vec![folder, other],
                output: zip.clone(),
                preset: CreatePreset::Standard,
            },
            &control,
        )
        .unwrap();
    let Response::Opened(opened) = backend
        .execute(Request::Open { path: zip }, &control)
        .unwrap()
    else {
        panic!("Expected Opened")
    };
    assert_eq!(opened.unsupported_entries, 0);
    let f = opened
        .page
        .rows
        .iter()
        .find(|r| r.name == "folder")
        .unwrap()
        .target;
    let RowTarget::Folder(fid) = f else {
        panic!("Folder not navigable")
    };
    let Response::Page(contents) = backend
        .execute(
            Request::Browse {
                session: opened.session,
                folder: fid,
                offset: 0,
                limit: PAGE_LIMIT,
            },
            &control,
        )
        .unwrap()
    else {
        panic!("Expected Page")
    };
    let RowTarget::Entry(a) = contents
        .rows
        .iter()
        .find(|r| r.name == "a.txt")
        .unwrap()
        .target
    else {
        panic!("Expected file")
    };
    let dest = tmp.path().join("single.txt");
    assert!(matches!(
        backend
            .execute(
                Request::ExtractFile {
                    session: opened.session,
                    entry: a,
                    output: dest.clone()
                },
                &control
            )
            .unwrap(),
        Response::Completed(_)
    ));
    assert_eq!(fs::read(&dest).unwrap(), b"A");
    assert!(backend
        .execute(
            Request::ExtractFile {
                session: opened.session,
                entry: a,
                output: dest.clone()
            },
            &control
        )
        .is_err());
    let parent = tmp.path().join("restore");
    fs::create_dir(&parent).unwrap();
    let Response::Completed(done) = backend
        .execute(
            Request::Extract {
                session: opened.session,
                selection: Selection::Targets(vec![f, RowTarget::Entry(a), f]),
                destination: parent,
                preset: ExtractionPreset::OsBuffered,
            },
            &control,
        )
        .unwrap()
    else {
        panic!("Expected Completed")
    };
    assert_eq!(fs::read(done.output.join("folder/a.txt")).unwrap(), b"A");
    assert_eq!(
        fs::read(done.output.join("folder/child/b.txt")).unwrap(),
        b"B"
    );
    assert!(!done.output.join("other.txt").exists());
    assert_eq!(done.bytes, 2);
}

#[test]
fn explicit_creation_presets_use_the_matching_archive_writer() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let input = tmp.path().join("letters.txt");
    let folder = tmp.path().join("folder");
    fs::create_dir(&folder).unwrap();
    let payload = b"Ordinary ZIP preset sample.\n".repeat(8192);
    fs::write(&input, &payload).unwrap();
    fs::write(folder.join("note.txt"), b"folder contents").unwrap();
    let inputs = vec![input, folder];
    let backend = DesktopBackend::default();
    let control = OperationControl::default();
    for (preset, method, name) in [
        (
            CreatePreset::Standard,
            quark_formats::WriteMethod::Deflate,
            "standard",
        ),
        (
            CreatePreset::Fast,
            quark_formats::WriteMethod::DeflateFast,
            "fast",
        ),
        (
            CreatePreset::ExperimentalFast,
            quark_formats::WriteMethod::DeflateFastExperimental,
            "experimental",
        ),
        (
            CreatePreset::Store,
            quark_formats::WriteMethod::Store,
            "store",
        ),
    ] {
        let output = tmp.path().join(format!("{name}.zip"));
        let reference = tmp.path().join(format!("{name}-reference.zip"));
        let Response::Completed(created) = backend
            .execute(
                Request::Create {
                    inputs: inputs.clone(),
                    output: output.clone(),
                    preset,
                },
                &control,
            )
            .unwrap()
        else {
            panic!("Expected completed archive");
        };
        assert_eq!(created.output, output);
        quark_app::create_zip(&inputs, &reference, method, &quark_app::Control::default()).unwrap();
        assert_eq!(fs::read(&output).unwrap(), fs::read(&reference).unwrap());
        let session = quark_app::Session::open(&output, &quark_app::Control::default()).unwrap();
        assert_eq!(
            session
                .verify(None, &quark_app::Control::default())
                .unwrap(),
            2
        );
        let Response::Opened(opened) = backend
            .execute(Request::Open { path: output }, &control)
            .unwrap()
        else {
            panic!("Expected opened archive");
        };
        let restored = tmp.path().join(format!("restore-{name}"));
        fs::create_dir(&restored).unwrap();
        let Response::Completed(extracted) = backend
            .execute(
                Request::Extract {
                    session: opened.session,
                    selection: Selection::All,
                    destination: restored,
                    preset: ExtractionPreset::OsBuffered,
                },
                &control,
            )
            .unwrap()
        else {
            panic!("Expected extracted archive");
        };
        assert_eq!(
            fs::read(extracted.output.join("letters.txt")).unwrap(),
            payload
        );
        assert_eq!(
            fs::read(extracted.output.join("folder/note.txt")).unwrap(),
            b"folder contents"
        );
    }
    let cancelled = OperationControl::default();
    cancelled.cancel();
    let output = tmp.path().join("cancelled.zip");
    for preset in [
        CreatePreset::Fast,
        CreatePreset::ExperimentalFast,
        CreatePreset::Store,
    ] {
        assert!(backend
            .execute(
                Request::Create {
                    inputs: inputs.clone(),
                    output: output.clone(),
                    preset
                },
                &cancelled
            )
            .is_err());
        assert!(!output.exists());
    }
}

#[test]
fn backend_reports_effective_extraction_durability() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let inputs = [tmp.path().join("a.txt"), tmp.path().join("b.txt")];
    fs::write(&inputs[0], b"one").unwrap();
    fs::write(&inputs[1], b"two").unwrap();
    let backend = DesktopBackend::default();
    let control = OperationControl::default();
    let archive = tmp.path().join("ordinary.zip");
    backend
        .execute(
            Request::Create {
                inputs: inputs.to_vec(),
                output: archive.clone(),
                preset: CreatePreset::Standard,
            },
            &control,
        )
        .unwrap();
    let Response::Opened(opened) = backend
        .execute(Request::Open { path: archive }, &control)
        .unwrap()
    else {
        panic!("expected opened archive")
    };
    let parent = tmp.path().join("restore");
    fs::create_dir(&parent).unwrap();
    for (preset, expected) in [
        (ExtractionPreset::default(), "OS-buffered extraction"),
        (ExtractionPreset::SyncEachFile, "Each file synchronized"),
    ] {
        let Response::Completed(done) = backend
            .execute(
                Request::Extract {
                    session: opened.session,
                    selection: Selection::All,
                    destination: parent.clone(),
                    preset,
                },
                &control,
            )
            .unwrap()
        else {
            panic!("expected completed extraction")
        };
        assert!(done.warnings.iter().any(|notice| notice.contains(expected)));
        assert_eq!(fs::read(done.output.join("a.txt")).unwrap(), b"one");
        assert_eq!(fs::read(done.output.join("b.txt")).unwrap(), b"two");
    }
    let Response::Completed(done) = backend
        .execute(
            Request::Extract {
                session: opened.session,
                selection: Selection::Entries(vec![0]),
                destination: parent,
                preset: ExtractionPreset::OsBuffered,
            },
            &control,
        )
        .unwrap()
    else {
        panic!("expected completed extraction")
    };
    assert!(done
        .warnings
        .iter()
        .any(|notice| notice.contains("Each file synchronized")));
}

#[test]
fn mixed_creation_backend_preserves_explicit_selection_groups() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let balanced = tmp.path().join("looks-like-media.jpg");
    let stored = tmp.path().join("ordinary.txt");
    fs::write(&balanced, b"balanced input").unwrap();
    fs::write(&stored, b"stored input").unwrap();
    let output = tmp.path().join("mixed.zip");
    let request = Request::CreateMixed {
        balanced: vec![balanced.clone()],
        stored: vec![stored.clone()],
        output: output.clone(),
    };
    let backend = DesktopBackend::default();
    let control = OperationControl::default();
    let Response::Completed(done) = backend.execute(request.clone(), &control).unwrap() else {
        panic!("expected completed mixed ZIP");
    };
    assert_eq!(done.output, output);
    assert_eq!(done.entries, 2);
    let s = quark_app::Session::open(&output, &quark_app::Control::default()).unwrap();
    assert_eq!(s.entries()[0].method, 8);
    assert_eq!(s.entries()[1].method, 0);
    let restored = tmp.path().join("restored");
    s.extract(None, &restored, &quark_app::Control::default())
        .unwrap();
    assert_eq!(
        fs::read(restored.join("looks-like-media.jpg")).unwrap(),
        b"balanced input"
    );
    assert_eq!(
        fs::read(restored.join("ordinary.txt")).unwrap(),
        b"stored input"
    );
    let before = fs::read(&output).unwrap();
    assert!(backend.execute(request, &control).is_err());
    assert_eq!(fs::read(&output).unwrap(), before);
    let cancelled = OperationControl::default();
    cancelled.cancel();
    let dest = tmp.path().join("cancelled.zip");
    assert!(backend
        .execute(
            Request::CreateMixed {
                balanced: vec![balanced],
                stored: vec![stored],
                output: dest.clone(),
            },
            &cancelled
        )
        .is_err());
    assert!(!dest.exists());
}

#[test]
fn direct_selected_size_preview_observes_regular_files_and_keeps_unknowns() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let backend = DesktopBackend::default();
    let control = OperationControl::default();
    let ordinary = tmp.path().join("ordinary.txt");
    let zero = tmp.path().join("empty.bin");
    let folder = tmp.path().join("folder");
    let missing = tmp.path().join("missing.txt");
    fs::write(&ordinary, b"real preview size").unwrap();
    fs::write(&zero, b"").unwrap();
    fs::create_dir(&folder).unwrap();
    fs::write(folder.join("child.txt"), b"not enumerated").unwrap();
    let paths = [
        ordinary.clone(),
        zero.clone(),
        folder.clone(),
        missing.clone(),
    ];
    let result = backend.inspect_selected_inputs(&paths, &control).unwrap();
    assert_eq!(
        result
            .iter()
            .map(|item| item.path.clone())
            .collect::<Vec<_>>(),
        paths
    );
    assert_eq!(
        result.iter().map(|item| item.bytes).collect::<Vec<_>>(),
        [Some(17), Some(0), None, None]
    );
    // A cancelled observation is never returned as success, even with ordinary inputs.
    let cancelled = OperationControl::default();
    cancelled.cancel();
    assert_eq!(
        backend
            .inspect_selected_inputs(&paths, &cancelled)
            .unwrap_err()
            .kind,
        ErrorKind::Cancelled
    );
    let many: Vec<_> = (0..=INPUT_SIZE_PATH_LIMIT)
        .map(|n| tmp.path().join(format!("ordinary-{n}.txt")))
        .collect();
    assert_eq!(
        backend
            .inspect_selected_inputs(&many, &control)
            .unwrap_err()
            .kind,
        ErrorKind::Invalid
    );
    #[cfg(unix)]
    {
        let link = tmp.path().join("link.txt");
        std::os::unix::fs::symlink(&ordinary, &link).unwrap();
        assert_eq!(
            backend.inspect_selected_inputs(&[link], &control).unwrap()[0].bytes,
            None
        );
    }
}

#[test]
fn retained_sessions_activate_close_and_recheck_original_source() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let backend = DesktopBackend::default();
    let control = OperationControl::default();
    let input = tmp.path().join("ordinary.txt");
    fs::write(&input, b"retained real data").unwrap();
    let first = tmp.path().join("first.zip");
    let second = tmp.path().join("second.zip");
    for output in [&first, &second] {
        backend
            .execute(
                Request::Create {
                    inputs: vec![input.clone()],
                    output: output.to_path_buf(),
                    preset: CreatePreset::Parallel,
                },
                &control,
            )
            .unwrap();
    }
    let open = |path: &std::path::Path| {
        let Response::Opened(value) = backend
            .execute(
                Request::Open {
                    path: path.to_owned(),
                },
                &control,
            )
            .unwrap()
        else {
            panic!("open")
        };
        value
    };
    let a = open(&first);
    let b = open(&second);
    assert_eq!(a.size, Some(fs::metadata(&first).unwrap().len()));
    assert_eq!(b.size, Some(fs::metadata(&second).unwrap().len()));
    assert_ne!(a.session, b.session);
    assert!(backend
        .execute(
            Request::Browse {
                session: a.session,
                folder: a.root,
                offset: 0,
                limit: PAGE_LIMIT
            },
            &control
        )
        .is_err());
    let Response::Opened(active) = backend
        .execute(Request::Activate { session: a.session }, &control)
        .unwrap()
    else {
        panic!("activate")
    };
    assert_eq!(active.session, a.session);
    let control_verify = OperationControl::default();
    let Response::Verified(verified) = backend
        .execute(
            Request::Verify {
                session: a.session,
                selection: Selection::All,
            },
            &control_verify,
        )
        .unwrap()
    else {
        panic!("verify")
    };
    assert_eq!(verified.files, 1);
    assert_eq!(verified.bytes, b"retained real data".len() as u64);
    assert_eq!(verified.bytes, control_verify.progress().completed_bytes);
    backend
        .execute(Request::Activate { session: b.session }, &control)
        .unwrap();
    // Change only an ordinary synthetic source after it has been retained.
    // The original held source must not be reopened or silently accepted.
    #[cfg(unix)]
    {
        let moved = tmp.path().join("moved.zip");
        fs::rename(&first, &moved).unwrap();
        fs::copy(&second, &first).unwrap();
        assert!(backend
            .execute(Request::Activate { session: a.session }, &control)
            .is_err());
        assert!(backend
            .execute(
                Request::Browse {
                    session: b.session,
                    folder: b.root,
                    offset: 0,
                    limit: PAGE_LIMIT
                },
                &control
            )
            .is_ok());
    }
    assert_eq!(
        backend
            .execute(Request::Close { session: a.session }, &control)
            .unwrap(),
        Response::Closed { session: a.session }
    );
    assert!(backend
        .execute(Request::Activate { session: a.session }, &control)
        .is_err());
    assert_eq!(
        backend
            .execute(Request::Close { session: b.session }, &control)
            .unwrap(),
        Response::Closed { session: b.session }
    );
    assert!(backend
        .execute(
            Request::Browse {
                session: b.session,
                folder: b.root,
                offset: 0,
                limit: PAGE_LIMIT
            },
            &control
        )
        .is_err());
}

#[test]
fn retained_session_count_refuses_ninth_until_explicit_close() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let backend = DesktopBackend::default();
    let control = OperationControl::default();
    let input = tmp.path().join("ordinary.txt");
    fs::write(&input, b"ordinary").unwrap();
    let output = tmp.path().join("ordinary.zip");
    backend
        .execute(
            Request::Create {
                inputs: vec![input],
                output: output.clone(),
                preset: CreatePreset::Store,
            },
            &control,
        )
        .unwrap();
    let mut sessions = Vec::new();
    for _ in 0..OPEN_ARCHIVE_LIMIT {
        let Response::Opened(opened) = backend
            .execute(
                Request::Open {
                    path: output.clone(),
                },
                &control,
            )
            .unwrap()
        else {
            panic!("open")
        };
        sessions.push(opened.session);
    }
    assert!(backend
        .execute(
            Request::Open {
                path: output.clone()
            },
            &control
        )
        .is_err());
    backend
        .execute(
            Request::Activate {
                session: sessions[0],
            },
            &control,
        )
        .unwrap();
    backend
        .execute(
            Request::Close {
                session: sessions[0],
            },
            &control,
        )
        .unwrap();
    assert!(matches!(
        backend
            .execute(Request::Open { path: output }, &control)
            .unwrap(),
        Response::Opened(_)
    ));
    assert!(backend
        .execute(
            Request::Activate {
                session: sessions[0]
            },
            &control
        )
        .is_err());
}

#[test]
fn verified_image_preview_reads_complete_member_beyond_prefix() {
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let backend = DesktopBackend::default();
    let control = OperationControl::default();
    let path = tmp.path().join("ordinary.png");
    let mut pixels = vec![0u8; 256 * 256 * 4];
    // Deterministic ordinary test pixels, not user content.
    let mut seed = 0x5a7c1234u32;
    for pixel in &mut pixels {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        *pixel = seed as u8;
    }
    let mut encoded = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut encoded, 256, 256);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&pixels).unwrap();
        writer.finish().unwrap();
    }
    assert!(encoded.len() > PREVIEW_LIMIT);
    fs::write(&path, &encoded).unwrap();
    let second = tmp.path().join("second.png");
    fs::write(&second, &encoded).unwrap();
    let plain = tmp.path().join("ordinary.txt");
    fs::write(&plain, b"not an image").unwrap();
    let output = tmp.path().join("images.zip");
    backend
        .execute(
            Request::Create {
                inputs: vec![path, second, plain],
                output: output.clone(),
                preset: CreatePreset::Store,
            },
            &control,
        )
        .unwrap();
    let original_bytes = fs::read(&output).unwrap();
    let Response::Opened(opened) = backend
        .execute(
            Request::Open {
                path: output.clone(),
            },
            &control,
        )
        .unwrap()
    else {
        panic!("open")
    };
    let image_id = opened
        .page
        .rows
        .iter()
        .find_map(|r| match r.target {
            RowTarget::Entry(id) if r.name == "ordinary.png" => Some(id),
            _ => None,
        })
        .unwrap();
    let second_id = opened
        .page
        .rows
        .iter()
        .find_map(|row| match row.target {
            RowTarget::Entry(id) if row.name == "second.png" => Some(id),
            _ => None,
        })
        .unwrap();
    for image in [image_id, second_id].into_iter().cycle().take(16) {
        let Response::ImagePreview(preview) = backend
            .execute(
                Request::ImagePreview {
                    session: opened.session,
                    entry: image,
                },
                &control,
            )
            .unwrap()
        else {
            panic!("image")
        };
        assert_eq!((preview.session, preview.entry), (opened.session, image));
        assert_eq!(preview.pixels_rgba.as_ref(), pixels.as_slice());
        assert_eq!(preview.source_bytes, encoded.len() as u64);
    }
    assert_eq!(fs::read(&output).unwrap(), original_bytes);
    let plain_id = opened
        .page
        .rows
        .iter()
        .find_map(|r| match r.target {
            RowTarget::Entry(id) if r.name == "ordinary.txt" => Some(id),
            _ => None,
        })
        .unwrap();
    let Response::Preview(prefix) = backend
        .execute(
            Request::Preview {
                session: opened.session,
                entry: image_id,
                limit: PREVIEW_LIMIT,
            },
            &control,
        )
        .unwrap()
    else {
        panic!("preview")
    };
    assert!(prefix.truncated);
    assert!(!prefix.crc_verified);
    let Response::ImagePreview(real) = backend
        .execute(
            Request::ImagePreview {
                session: opened.session,
                entry: image_id,
            },
            &control,
        )
        .unwrap()
    else {
        panic!("image")
    };
    assert_eq!((real.width, real.height), (256, 256));
    assert_eq!(real.pixels_rgba.as_ref(), pixels.as_slice());
    assert_eq!(real.source_bytes, encoded.len() as u64);
    assert!(backend
        .execute(
            Request::ImagePreview {
                session: opened.session,
                entry: plain_id
            },
            &control
        )
        .is_err());
    let cancelled = OperationControl::default();
    cancelled.cancel();
    assert!(backend
        .execute(
            Request::ImagePreview {
                session: opened.session,
                entry: image_id
            },
            &cancelled
        )
        .is_err());
}

#[test]
fn paused_actual_create_resumes_or_cancels_without_publish() {
    use std::{sync::mpsc, time::Duration};
    let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
    let input = tmp.path().join("ordinary.bin");
    fs::write(&input, vec![7u8; 256 * 1024]).unwrap();
    for cancel in [false, true] {
        let output = tmp
            .path()
            .join(if cancel { "cancel.zip" } else { "resume.zip" });
        let control = OperationControl::default();
        assert!(control.request_pause());
        let worker = control.clone();
        let request = Request::Create {
            inputs: vec![input.clone()],
            output: output.clone(),
            preset: CreatePreset::Standard,
        };
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || {
            tx.send(DesktopBackend::default().execute(request, &worker))
                .unwrap();
        });
        assert!(rx.recv_timeout(Duration::from_millis(75)).is_err());
        assert!(!output.exists());
        if cancel {
            control.cancel();
        } else {
            assert!(control.resume());
        }
        let result = rx.recv_timeout(Duration::from_secs(10)).unwrap();
        thread.join().unwrap();
        if cancel {
            assert!(result.is_err());
            assert!(!output.exists());
        } else {
            assert!(matches!(result, Ok(Response::Completed(_))));
            let backend = DesktopBackend::default();
            let control = OperationControl::default();
            let Response::Opened(opened) = backend
                .execute(Request::Open { path: output }, &control)
                .unwrap()
            else {
                panic!("open")
            };
            assert!(matches!(
                backend.execute(
                    Request::Verify {
                        session: opened.session,
                        selection: Selection::All
                    },
                    &control
                ),
                Ok(Response::Verified(_))
            ));
        }
    }
}
