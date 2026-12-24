use quark_core::{execute, execute_with_origin, plan, CoreError, EntryKind, InputEntry, Limits};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};

fn file(id: u64, name: &str, size: u64) -> InputEntry {
    InputEntry {
        id,
        raw_name: name.as_bytes().to_vec(),
        size,
        kind: EntryKind::File,
    }
}
fn dir(id: u64, name: &str) -> InputEntry {
    InputEntry {
        id,
        raw_name: name.as_bytes().to_vec(),
        size: 0,
        kind: EntryKind::Directory,
    }
}
fn fixture() -> (tempfile::TempDir, PathBuf) {
    let guard = tempfile::tempdir().unwrap();
    // macOS's system temp path can use /var -> /private/var. The destination
    // backend deliberately forbids implicit link traversal; fixture uses its
    // real absolute, no-link path.
    let root = guard.path().canonicalize().unwrap();
    (guard, root)
}
fn assert_no_stage(root: &Path) {
    let entries = fs::read_dir(root)
        .unwrap()
        .map(|x| x.unwrap().file_name())
        .collect::<Vec<_>>();
    assert!(
        entries
            .iter()
            .all(|name| !name.to_string_lossy().starts_with(".quark-stage-")),
        "{entries:?}"
    );
}
fn copy_bytes(
    _: u64,
    writer: &mut dyn Write,
    control: &dyn Fn(u64) -> bool,
) -> Result<u64, String> {
    if !control(3) {
        return Err("cancelled".to_owned());
    }
    writer.write_all(b"abc").map_err(|e| e.to_string())?;
    Ok(3)
}
#[test]
fn rejects_unsafe_path_components_and_devices() {
    for name in [
        "",
        "/",
        "/root",
        "../a",
        "a/../b",
        "./a",
        "a/./b",
        "a//b",
        "a/",
        "C:/file",
        "a:b",
        "a\\b",
        "\\\\server\\a",
        "\\\\?\\C:\\x",
        "a.",
        "a ",
        "NUL",
        "nul.txt",
        "CoM1.bin",
        "LPT9",
        "COM¹.log",
        "AUX .txt",
        "conin$",
        "x/PRN",
        "a\0b",
        "a\nb",
        "a|b",
        "a?b",
        "a*b",
        "a<",
        "a>",
        "a\"",
        "full／width",
        "．．",
        "a/　",
    ] {
        assert!(
            plan(&[file(1, name, 0)], Limits::default()).is_err(),
            "{name:?}"
        );
    }
    let bad = InputEntry {
        id: 1,
        raw_name: vec![0xff],
        size: 0,
        kind: EntryKind::File,
    };
    assert!(matches!(
        plan(&[bad], Limits::default()),
        Err(CoreError::InvalidPath { .. })
    ));
    assert!(plan(&[file(1, &"a".repeat(256), 0)], Limits::default()).is_err());
}
#[test]
fn rejects_case_unicode_duplicate_and_file_dir_conflicts() {
    for pair in [
        ("a.txt", "a.txt"),
        ("A.txt", "a.txt"),
        ("a", "a/b"),
        ("a/b", "a"),
        ("É.txt", "E\u{301}.txt"),
        ("Straße.txt", "STRASSE.txt"),
        ("Ａ.txt", "a.txt"),
        ("Folder/one", "folder/two"),
        ("x/y/one", "x/Y/two"),
        ("Σ.txt", "ς.txt"),
    ] {
        assert!(
            matches!(
                plan(&[file(1, pair.0, 1), file(2, pair.1, 1)], Limits::default()),
                Err(CoreError::Conflict { .. })
            ),
            "{pair:?}"
        );
    }
    assert!(matches!(
        plan(&[file(1, "a", 1), file(1, "b", 1)], Limits::default()),
        Err(CoreError::DuplicateId(1))
    ));
    assert!(matches!(
        plan(&[dir(1, "a/"), dir(2, "a/")], Limits::default()),
        Err(CoreError::Conflict { .. })
    ));
    let valid = plan(
        &[
            file(1, "a/b/c.txt", 3),
            dir(2, "a/"),
            dir(3, "a/b/"),
            dir(4, "empty/"),
        ],
        Limits::default(),
    )
    .unwrap();
    assert_eq!(valid.directory_count(), 3);
    assert_eq!(valid.total_bytes(), 3);
}
#[test]
fn rejects_links_special_and_excessive_metadata() {
    for kind in [EntryKind::Symlink, EntryKind::Special] {
        let e = InputEntry {
            id: 1,
            raw_name: b"link".to_vec(),
            size: 0,
            kind,
        };
        assert!(matches!(
            plan(&[e], Limits::default()),
            Err(CoreError::UnsupportedKind { .. })
        ));
    }
    let mut entry = dir(1, "a");
    entry.size = 15;
    assert!(matches!(
        plan(&[entry], Limits::default()),
        Err(CoreError::Length { .. })
    ));
    assert!(plan(
        &[file(1, "a", 1), file(2, "b", 1)],
        Limits {
            max_entries: 1,
            ..Limits::default()
        }
    )
    .is_err());
    assert!(plan(
        &[file(1, "a/b/c", 1)],
        Limits {
            max_depth: 2,
            ..Limits::default()
        }
    )
    .is_err());
    assert!(plan(
        &[file(1, "a/b/c", 1)],
        Limits {
            max_nodes: 2,
            ..Limits::default()
        }
    )
    .is_err());
    assert!(plan(
        &[file(1, "ab", 1)],
        Limits {
            max_path_bytes: 1,
            ..Limits::default()
        }
    )
    .is_err());
    assert!(plan(
        &[file(1, "a", 2)],
        Limits {
            max_file_bytes: 1,
            ..Limits::default()
        }
    )
    .is_err());
    assert!(plan(
        &[file(1, "a", 2), file(2, "b", 2)],
        Limits {
            max_total_bytes: 3,
            ..Limits::default()
        }
    )
    .is_err());
    assert!(plan(
        &[file(1, "a", u64::MAX), file(2, "b", 1)],
        Limits {
            max_total_bytes: u64::MAX,
            max_file_bytes: u64::MAX,
            ..Limits::default()
        }
    )
    .is_err());
    assert!(plan(
        &[file(1, "a", 1)],
        Limits {
            max_index_bytes: 128,
            ..Limits::default()
        }
    )
    .is_err());
}
#[test]
fn native_parallel_extract_and_empty_directories() {
    let (_guard, root) = fixture();
    let destination = root.join("result");
    let mut entries = vec![dir(0, "empty/")];
    entries.extend((1..=32).map(|i| file(i, &format!("folder/{i}.txt"), 3)));
    let p = plan(&entries, Limits::default()).unwrap();
    let cancelled = AtomicBool::new(false);
    let result = execute(&p, &destination, &cancelled, copy_bytes).unwrap();
    assert_eq!(result.bytes, 96);
    assert_eq!(result.files, 32);
    assert_eq!(result.directories, 2);
    assert!(destination.join("empty").is_dir());
    for i in 1..=32 {
        assert_eq!(
            fs::read(destination.join(format!("folder/{i}.txt"))).unwrap(),
            b"abc"
        );
    }
    assert_no_stage(&root);
}
#[test]
fn existing_destination_is_preserved_before_provider_runs() {
    let (_guard, root) = fixture();
    let p = plan(&[file(1, "a", 3)], Limits::default()).unwrap();
    let count = AtomicUsize::new(0);
    for is_dir in [false, true] {
        let dest = root.join(if is_dir {
            "existing-dir"
        } else {
            "existing-file"
        });
        if is_dir {
            fs::create_dir(&dest).unwrap();
            fs::write(dest.join("sentinel"), b"original").unwrap();
        } else {
            fs::write(&dest, b"original").unwrap();
        }
        let err = execute(&p, &dest, &AtomicBool::new(false), |_, _, _| {
            count.fetch_add(1, Ordering::Relaxed);
            Ok(0)
        })
        .unwrap_err();
        assert!(matches!(err, CoreError::DestinationExists(_)), "{err}");
        assert_eq!(
            fs::read(if is_dir { dest.join("sentinel") } else { dest }).unwrap(),
            b"original"
        );
    }
    assert_eq!(count.load(Ordering::Relaxed), 0);
    assert_no_stage(&root);
}
#[test]
fn target_appearing_during_copy_never_replaced() {
    let (_guard, root) = fixture();
    let dest = root.join("racing");
    let p = plan(&[file(1, "a", 3)], Limits::default()).unwrap();
    let err = execute(&p, &dest, &AtomicBool::new(false), |id, w, c| {
        fs::create_dir(&dest).map_err(|e| e.to_string())?;
        fs::write(dest.join("untouched"), b"competitor").map_err(|e| e.to_string())?;
        copy_bytes(id, w, c)
    })
    .unwrap_err();
    assert!(matches!(err, CoreError::DestinationExists(_)), "{err}");
    assert_eq!(fs::read(dest.join("untouched")).unwrap(), b"competitor");
    assert!(!dest.join("a").exists());
    assert_no_stage(&root);
}
#[test]
fn cancellation_overrun_short_write_bad_crc_and_panic_leave_no_output() {
    let (_guard, root) = fixture();
    let dest = root.join("failed");
    let p = plan(&[file(1, "nested/a", 3)], Limits::default()).unwrap();
    let cancel = AtomicBool::new(false);
    let e = execute(&p, &dest, &cancel, |_, w, _| {
        w.write_all(b"a").map_err(|e| e.to_string())?;
        cancel.store(true, Ordering::Release);
        w.write_all(b"bc").map_err(|e| e.to_string())?;
        Ok(3)
    })
    .unwrap_err();
    assert!(matches!(e, CoreError::Cancelled), "{e}");
    assert!(!dest.exists());
    assert_no_stage(&root);
    cancel.store(false, Ordering::Release);
    for variant in 0..5 {
        let error = execute(&p, &dest, &cancel, |_, w, _| match variant {
            0 => {
                w.write_all(b"abcd").map_err(|e| e.to_string())?;
                Ok(4)
            }
            1 => {
                w.write_all(b"ab").map_err(|e| e.to_string())?;
                Ok(3)
            }
            2 => {
                w.write_all(b"abc").map_err(|e| e.to_string())?;
                Err("CRC mismatch".to_owned())
            }
            3 => {
                w.write_all(b"abc").map_err(|e| e.to_string())?;
                Ok(2)
            }
            _ => panic!("fixture panic"),
        })
        .unwrap_err();
        assert!(!matches!(error, CoreError::Cleanup { .. }), "{error}");
        assert!(!dest.exists());
        assert_no_stage(&root);
    }
}
#[test]
fn cancellation_before_creation_and_empty_archive() {
    let (_guard, root) = fixture();
    let p = plan(&[], Limits::default()).unwrap();
    let dest = root.join("empty");
    let cancel = AtomicBool::new(true);
    assert!(matches!(
        execute(&p, &dest, &cancel, copy_bytes),
        Err(CoreError::Cancelled)
    ));
    assert!(!dest.exists());
    assert_no_stage(&root);
    cancel.store(false, Ordering::Release);
    let res = execute(&p, &dest, &cancel, copy_bytes).unwrap();
    assert_eq!(res.bytes, 0);
    assert_eq!(fs::read_dir(dest).unwrap().count(), 0);
    assert_no_stage(&root);
}
#[cfg(windows)]
#[test]
fn ntfs_source_mark_is_propagated_and_bounded() {
    let (_guard, root) = fixture();
    let source = root.join("source.zip");
    fs::write(&source, b"synthetic").unwrap();
    let mut ads = source.as_os_str().to_os_string();
    ads.push(":Zone.Identifier:$DATA");
    fs::write(
        Path::new(&ads),
        b"[ZoneTransfer]\r\nZoneId=3\r\nHostUrl=https://example.invalid/\r\n",
    )
    .unwrap();
    let p = plan(&[file(1, "d/a", 3)], Limits::default()).unwrap();
    let dest = root.join("marked");
    execute_with_origin(
        &p,
        &dest,
        &AtomicBool::new(false),
        Some(&source),
        copy_bytes,
    )
    .unwrap();
    let mut output = dest.join("d/a").as_os_str().to_os_string();
    output.push(":Zone.Identifier:$DATA");
    assert_eq!(
        fs::read(Path::new(&output)).unwrap(),
        b"[ZoneTransfer]\r\nZoneId=3\r\n"
    );
    let single = root.join("renamed.txt");
    let held = fs::File::open(&source).unwrap();
    quark_core::extract_new_file(
        &file(1, "d/a", 3),
        &single,
        &AtomicBool::new(false),
        Some((&source, &held)),
        || Ok(()),
        copy_bytes,
    )
    .unwrap();
    drop(held);
    let mut single_mark = single.as_os_str().to_os_string();
    single_mark.push(":Zone.Identifier:$DATA");
    assert_eq!(
        fs::read(Path::new(&single_mark)).unwrap(),
        b"[ZoneTransfer]\r\nZoneId=3\r\n"
    );
    fs::write(Path::new(&ads), vec![b'a'; 65_537]).unwrap();
    let dest2 = root.join("too-large");
    assert!(execute_with_origin(
        &p,
        &dest2,
        &AtomicBool::new(false),
        Some(&source),
        copy_bytes
    )
    .is_err());
    assert!(!dest2.exists());
    assert_no_stage(&root);
}
#[cfg(unix)]
#[test]
fn refuse_symlinked_destination_parent() {
    let (_guard, root) = fixture();
    fs::create_dir(root.join("real")).unwrap();
    std::os::unix::fs::symlink(root.join("real"), root.join("alias")).unwrap();
    let p = plan(&[file(1, "a", 3)], Limits::default()).unwrap();
    assert!(execute(
        &p,
        &root.join("alias/new"),
        &AtomicBool::new(false),
        copy_bytes
    )
    .is_err());
    assert_eq!(fs::read_dir(root.join("real")).unwrap().count(), 0);
    assert_no_stage(&root);
}

#[test]
fn verifies_source_before_publication_and_catches_ignored_write_failure() {
    let (_guard, root) = fixture();
    let p = plan(&[file(1, "a", 3)], Limits::default()).unwrap();
    let dest = root.join("changed");
    let err = quark_core::execute_with_origin_guard(
        &p,
        &dest,
        &AtomicBool::new(false),
        None,
        || Err("source identity changed".to_owned()),
        copy_bytes,
    )
    .unwrap_err();
    assert!(matches!(err, CoreError::SourceChanged(_)), "{err}");
    assert!(!dest.exists());
    assert_no_stage(&root);
    let err = execute(&p, &dest, &AtomicBool::new(false), |_, w, _| {
        w.write_all(b"abc").unwrap();
        assert!(w.write_all(b"overrun").is_err());
        Ok(3)
    })
    .unwrap_err();
    assert!(matches!(err, CoreError::Provider { .. }), "{err}");
    assert!(!dest.exists());
    assert_no_stage(&root);
}
#[test]
fn refuses_unplanned_stage_members_and_never_deletes_them() {
    let (_guard, root) = fixture();
    let p = plan(&[file(1, "a", 3)], Limits::default()).unwrap();
    let dest = root.join("unexpected");
    let err = execute(&p, &dest, &AtomicBool::new(false), |id, w, c| {
        let stage = fs::read_dir(&root)
            .unwrap()
            .find_map(|e| {
                let x = e.unwrap();
                x.file_name()
                    .to_string_lossy()
                    .starts_with(".quark-stage-")
                    .then(|| x.path())
            })
            .unwrap();
        fs::write(stage.join("unplanned"), b"not ours").unwrap();
        copy_bytes(id, w, c)
    })
    .unwrap_err();
    assert!(!dest.exists());
    let CoreError::Cleanup { residual, .. } = err else {
        panic!("expected residual: {err}");
    };
    assert_eq!(fs::read(residual.join("unplanned")).unwrap(), b"not ours");
    assert!(!residual.join("a").exists());
    // Only the test fixture's own synthetic directory is later removed.
}
#[test]
fn exclusive_single_file_publication_and_cancel() {
    use std::io::{Read, Seek, SeekFrom};
    let (_guard, root) = fixture();
    let cancel = AtomicBool::new(false);
    let dest = root.join("archive.zip");
    let result = quark_core::publish_new_file(&dest, &cancel, |file| {
        file.write_all(b"000abc").map_err(|e| e.to_string())?;
        file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        file.write_all(b"ZIP").map_err(|e| e.to_string())?;
        file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
        let mut result = Vec::new();
        file.read_to_end(&mut result).map_err(|e| e.to_string())?;
        assert_eq!(&result, b"ZIPabc");
        Ok(())
    })
    .unwrap();
    assert_eq!(result.bytes, 6);
    assert!(result.cleanup_warning.is_none());
    assert_eq!(fs::read(&dest).unwrap(), b"ZIPabc");
    let e = quark_core::publish_new_file(&dest, &cancel, |_| {
        panic!("must not write to existing target")
    })
    .unwrap_err();
    assert!(matches!(e, CoreError::DestinationExists(_)));
    assert_eq!(fs::read(&dest).unwrap(), b"ZIPabc");
    let racing = root.join("racing.zip");
    let e = quark_core::publish_new_file(&racing, &cancel, |f| {
        f.write_all(b"ours").unwrap();
        fs::write(&racing, b"other").unwrap();
        Ok(())
    })
    .unwrap_err();
    assert!(matches!(e, CoreError::DestinationExists(_)), "{e}");
    assert_eq!(fs::read(racing).unwrap(), b"other");
    let failed = root.join("failed.zip");
    let e = quark_core::publish_new_file(&failed, &cancel, |f| {
        f.write_all(b"incomplete").unwrap();
        cancel.store(true, Ordering::Release);
        Ok(())
    })
    .unwrap_err();
    assert!(matches!(e, CoreError::Cancelled));
    assert!(!failed.exists());
    assert_no_stage(&root);
}

#[cfg(target_os = "macos")]
#[test]
fn apfs_source_quarantine_propagates_and_untrusted_origin_fails_closed() {
    use std::os::fd::AsRawFd;
    let (_guard, root) = fixture();
    let source = root.join("source.zip");
    fs::write(&source, b"synthetic bytes").unwrap();
    let source_handle = fs::File::open(&source).unwrap();
    let name = b"com.apple.quarantine\0";
    let mark = b"0000;0;QuarkFixture;";
    // SAFETY: valid file descriptor, live NUL-terminated name, valid value.
    assert_eq!(
        unsafe {
            libc::fsetxattr(
                source_handle.as_raw_fd(),
                name.as_ptr().cast(),
                mark.as_ptr().cast(),
                mark.len(),
                0,
                libc::XATTR_CREATE,
            )
        },
        0
    );
    let p = plan(&[file(1, "d/a", 3), file(2, "b", 3)], Limits::default()).unwrap();
    let dest = root.join("marked");
    quark_core::execute_with_origin_guard(
        &p,
        &dest,
        &AtomicBool::new(false),
        Some((&source, &source_handle)),
        || Ok(()),
        copy_bytes,
    )
    .unwrap();
    let single = root.join("renamed.txt");
    quark_core::extract_new_file(
        &file(1, "d/a", 3),
        &single,
        &AtomicBool::new(false),
        Some((&source, &source_handle)),
        || Ok(()),
        copy_bytes,
    )
    .unwrap();
    for path in [dest.join("d/a"), dest.join("b"), single] {
        assert_eq!(fs::read(&path).unwrap(), b"abc");
        let output = fs::File::open(path).unwrap();
        let mut bytes = [0u8; 64];
        // SAFETY: held valid descriptor, NUL-terminated name, writable buffer.
        let n = unsafe {
            libc::fgetxattr(
                output.as_raw_fd(),
                name.as_ptr().cast(),
                bytes.as_mut_ptr().cast(),
                bytes.len(),
                0,
                0,
            )
        };
        assert_eq!(&bytes[..usize::try_from(n).unwrap()], mark);
    }
    for path in [dest.clone(), dest.join("d")] {
        let output = fs::File::open(path).unwrap();
        let mut bytes = [0u8; 64];
        // SAFETY: held directory descriptor and writable bounded buffer.
        let n = unsafe {
            libc::fgetxattr(
                output.as_raw_fd(),
                name.as_ptr().cast(),
                bytes.as_mut_ptr().cast(),
                bytes.len(),
                0,
                0,
            )
        };
        assert_eq!(&bytes[..usize::try_from(n).unwrap()], mark);
    }
    let changed = root.join("changed-mark");
    let newer = b"0000;0;ChangedFixture;";
    let err = quark_core::execute_with_origin_guard(
        &p,
        &changed,
        &AtomicBool::new(false),
        Some((&source, &source_handle)),
        || {
            // SAFETY: source descriptor and value are valid.
            if unsafe {
                libc::fsetxattr(
                    source_handle.as_raw_fd(),
                    name.as_ptr().cast(),
                    newer.as_ptr().cast(),
                    newer.len(),
                    0,
                    libc::XATTR_REPLACE,
                )
            } != 0
            {
                return Err("fixture could not update marker".to_owned());
            }
            Ok(())
        },
        copy_bytes,
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            CoreError::Io {
                operation: "recheck source provenance",
                ..
            }
        ),
        "{err}"
    );
    assert!(!changed.exists());
    assert_no_stage(&root);
    let alias = root.join("origin-link");
    std::os::unix::fs::symlink(&source, &alias).unwrap();
    let refused = root.join("refused");
    assert!(execute_with_origin(
        &p,
        &refused,
        &AtomicBool::new(false),
        Some(&alias),
        copy_bytes
    )
    .is_err());
    assert!(!refused.exists());
    assert_no_stage(&root);
    // Empty source xattr must fail closed; APFS accepts zero-byte xattrs.
    // SAFETY: valid descriptor, live name, nonnull pointer, zero-value length.
    assert_eq!(
        unsafe {
            libc::fsetxattr(
                source_handle.as_raw_fd(),
                name.as_ptr().cast(),
                b"".as_ptr().cast(),
                0,
                0,
                libc::XATTR_REPLACE,
            )
        },
        0
    );
    let empty = root.join("empty-mark");
    assert!(execute_with_origin(
        &p,
        &empty,
        &AtomicBool::new(false),
        Some(&source),
        copy_bytes
    )
    .is_err());
    assert!(!empty.exists());
    assert_no_stage(&root);
}

#[cfg(target_os = "macos")]
#[test]
fn apfs_inherited_acl_parent_is_refused_before_output() {
    let (_guard, root) = fixture();
    let parent = root.join("with-acl");
    fs::create_dir(&parent).unwrap();
    // Only this synthetic fixture is changed. The ACL simulates an ordinary
    // inherited access policy different from Quark's required owner-only one.
    assert!(std::process::Command::new("/bin/chmod")
        .args([
            "+a",
            "everyone allow list,search,add_file,add_subdirectory,file_inherit,directory_inherit",
        ])
        .arg(&parent)
        .status()
        .unwrap()
        .success());
    let p = plan(&[file(1, "a", 3)], Limits::default()).unwrap();
    let dest = parent.join("out");
    let calls = AtomicUsize::new(0);
    let e = execute(&p, &dest, &AtomicBool::new(false), |_, _, _| {
        calls.fetch_add(1, Ordering::Relaxed);
        Ok(0)
    })
    .unwrap_err();
    assert!(e.to_string().contains("extended ACL"), "{e}");
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert!(!dest.exists());
    assert_no_stage(&parent);
    let archive = parent.join("out.zip");
    let e = quark_core::publish_new_file(&archive, &AtomicBool::new(false), |_| {
        panic!("writer must not run")
    })
    .unwrap_err();
    assert!(e.to_string().contains("extended ACL"), "{e}");
    assert!(!archive.exists());
    assert_no_stage(&parent);
}

#[test]
fn selected_file_can_be_saved_under_a_new_name() {
    let (_guard, root) = fixture();
    let input = file(1, "nested/original.txt", 3);
    let destination = root.join("renamed.txt");
    let cancel = AtomicBool::new(false);
    let published =
        quark_core::extract_new_file(&input, &destination, &cancel, None, || Ok(()), copy_bytes)
            .unwrap();
    assert_eq!(published.destination, destination);
    assert_eq!(published.bytes, 3);
    assert!(published.cleanup_warning.is_none());
    assert_eq!(fs::read(&destination).unwrap(), b"abc");
    assert!(!root.join("nested").exists());
    let err = quark_core::extract_new_file(
        &input,
        &destination,
        &cancel,
        None,
        || Ok(()),
        |_, _, _| panic!("existing output must not be changed"),
    )
    .unwrap_err();
    assert!(matches!(err, CoreError::DestinationExists(_)));
    assert_eq!(fs::read(destination).unwrap(), b"abc");
    let cancelled = root.join("cancelled.txt");
    let err = quark_core::extract_new_file(
        &input,
        &cancelled,
        &cancel,
        None,
        || {
            cancel.store(true, Ordering::Release);
            Ok(())
        },
        copy_bytes,
    )
    .unwrap_err();
    assert!(matches!(err, CoreError::Cancelled));
    assert!(!cancelled.exists());
    assert_no_stage(&root);
}

#[test]
fn explicit_extraction_durability_and_legacy_strict_default() {
    use quark_core::{execute_with_origin_guard_mode, ExtractionDurability};
    let (_guard, root) = fixture();
    let cancel = AtomicBool::new(false);
    let two = plan(&[file(1, "a", 3), file(2, "b", 3)], Limits::default()).unwrap();
    let legacy = execute(&two, &root.join("legacy"), &cancel, copy_bytes).unwrap();
    assert_eq!(legacy.durability, ExtractionDurability::SyncEachFile);
    for (name, requested) in [
        ("buffered", ExtractionDurability::OsBuffered),
        ("strict", ExtractionDurability::SyncEachFile),
    ] {
        let result = execute_with_origin_guard_mode(
            &two,
            &root.join(name),
            &cancel,
            None,
            requested,
            || Ok(()),
            copy_bytes,
        )
        .unwrap();
        assert_eq!(result.durability, requested);
        assert_eq!(result.files, 2);
        assert_eq!(
            fs::read(root.join(name).join("a")).unwrap(),
            fs::read(root.join("legacy/a")).unwrap()
        );
        assert_eq!(
            fs::read(root.join(name).join("b")).unwrap(),
            fs::read(root.join("legacy/b")).unwrap()
        );
    }
    for (name, input) in [
        ("one", vec![dir(1, "d"), file(2, "d/a", 3)]),
        ("empty", vec![dir(1, "d")]),
    ] {
        let p = plan(&input, Limits::default()).unwrap();
        let result = execute_with_origin_guard_mode(
            &p,
            &root.join(name),
            &cancel,
            None,
            ExtractionDurability::OsBuffered,
            || Ok(()),
            copy_bytes,
        )
        .unwrap();
        assert_eq!(result.durability, ExtractionDurability::SyncEachFile);
    }
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn buffered_request_for_marked_source_forces_strict_and_preserves_mark() {
    use quark_core::{execute_with_origin_guard_mode, ExtractionDurability};
    let (_guard, root) = fixture();
    let source = root.join("ordinary.zip");
    fs::write(&source, b"ordinary synthetic input").unwrap();
    #[cfg(target_os = "macos")]
    let mark = "0081;6553f100;QuarkTest;";
    #[cfg(target_os = "macos")]
    assert!(std::process::Command::new("/usr/bin/xattr")
        .args(["-w", "com.apple.quarantine", mark])
        .arg(&source)
        .status()
        .unwrap()
        .success());
    #[cfg(windows)]
    {
        let mut ads = source.as_os_str().to_os_string();
        ads.push(":Zone.Identifier:$DATA");
        fs::write(Path::new(&ads), b"[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
    }
    let held = fs::File::open(&source).unwrap();
    let p = plan(&[file(1, "a", 3), file(2, "b", 3)], Limits::default()).unwrap();
    let dest = root.join("marked");
    let result = execute_with_origin_guard_mode(
        &p,
        &dest,
        &AtomicBool::new(false),
        Some((&source, &held)),
        ExtractionDurability::OsBuffered,
        || Ok(()),
        copy_bytes,
    )
    .unwrap();
    assert_eq!(result.durability, ExtractionDurability::SyncEachFile);
    assert_eq!(result.files, 2);
    for name in ["a", "b"] {
        let out = dest.join(name);
        #[cfg(target_os = "macos")]
        {
            let got = std::process::Command::new("/usr/bin/xattr")
                .args(["-p", "com.apple.quarantine"])
                .arg(&out)
                .output()
                .unwrap();
            assert!(got.status.success());
            assert_eq!(String::from_utf8(got.stdout).unwrap().trim_end(), mark);
        }
        #[cfg(windows)]
        {
            let mut ads = out.as_os_str().to_os_string();
            ads.push(":Zone.Identifier:$DATA");
            assert_eq!(
                fs::read(Path::new(&ads)).unwrap(),
                b"[ZoneTransfer]\r\nZoneId=3\r\n"
            );
        }
        assert_eq!(fs::read(&out).unwrap().len(), 3);
    }
}

#[test]
fn unknown_stream_exact_zero_and_bound_length_only_after_success() {
    let (_guard, root) = fixture();
    for (n, cap) in [(0, 0), (3, 3), (3, 4)] {
        let dst = root.join(format!("stream-{n}-{cap}"));
        let (publication, checked) = quark_core::extract_new_stream(
            quark_core::StreamInput {
                id: 0,
                raw_name: b"payload.bin",
                max_bytes: cap,
            },
            &dst,
            &AtomicBool::new(false),
            None,
            || Ok(()),
            |id, w, gate| {
                assert_eq!(id, 0);
                assert!(gate(n));
                w.write_all(&b"abc"[..n as usize])
                    .map_err(|e| e.to_string())?;
                Ok((n, "full-stream"))
            },
        )
        .unwrap();
        assert_eq!(publication.bytes, n);
        assert_eq!(checked, "full-stream");
        assert_eq!(fs::read(&dst).unwrap(), &b"abc"[..n as usize]);
    }
    assert_no_stage(&root);
}

#[test]
fn unknown_stream_refuses_overflow_misreport_panic_and_late_cancel() {
    let (_guard, root) = fixture();
    let cancel = AtomicBool::new(false);
    let dst = root.join("overflow");
    let err = quark_core::extract_new_stream(
        quark_core::StreamInput {
            id: 0,
            raw_name: b"data",
            max_bytes: 2,
        },
        &dst,
        &cancel,
        None,
        || Ok(()),
        |_, w, _| {
            let _ = w.write_all(b"abc");
            Ok((0, ()))
        },
    )
    .unwrap_err();
    assert!(matches!(err, CoreError::Provider { .. }));
    assert!(!dst.exists());
    let dst = root.join("misreport");
    let err = quark_core::extract_new_stream(
        quark_core::StreamInput {
            id: 0,
            raw_name: b"data",
            max_bytes: 4,
        },
        &dst,
        &cancel,
        None,
        || Ok(()),
        |_, w, _| {
            w.write_all(b"abc").unwrap();
            Ok((4, ()))
        },
    )
    .unwrap_err();
    assert!(matches!(
        err,
        CoreError::Length {
            expected: 4,
            actual: 3,
            ..
        }
    ));
    assert!(!dst.exists());
    let dst = root.join("panic");
    let err = quark_core::extract_new_stream::<()>(
        quark_core::StreamInput {
            id: 0,
            raw_name: b"data",
            max_bytes: 4,
        },
        &dst,
        &cancel,
        None,
        || Ok(()),
        |_, w, _| {
            w.write_all(b"abc").unwrap();
            panic!("ordinary synthetic provider panic")
        },
    )
    .unwrap_err();
    assert!(matches!(err, CoreError::Provider { .. }));
    assert!(!dst.exists());
    let dst = root.join("late-cancel");
    let err = quark_core::extract_new_stream(
        quark_core::StreamInput {
            id: 0,
            raw_name: b"data",
            max_bytes: 4,
        },
        &dst,
        &cancel,
        None,
        || {
            cancel.store(true, Ordering::Release);
            Ok(())
        },
        |_, w, _| {
            w.write_all(b"abc").unwrap();
            Ok((3, ()))
        },
    )
    .unwrap_err();
    assert!(matches!(err, CoreError::Cancelled));
    assert!(!dst.exists());
    assert_no_stage(&root);
}

#[test]
fn unknown_stream_checks_source_and_does_not_replace_destination() {
    let (_guard, root) = fixture();
    let cancel = AtomicBool::new(false);
    let dst = root.join("existing");
    fs::write(&dst, b"retain").unwrap();
    let err = quark_core::extract_new_stream::<()>(
        quark_core::StreamInput {
            id: 0,
            raw_name: b"data",
            max_bytes: 4,
        },
        &dst,
        &cancel,
        None,
        || Ok(()),
        |_, _, _| panic!("must not decode existing destination"),
    )
    .unwrap_err();
    assert!(matches!(err, CoreError::DestinationExists(_)));
    assert_eq!(fs::read(&dst).unwrap(), b"retain");
    let dst = root.join("changed");
    let err = quark_core::extract_new_stream(
        quark_core::StreamInput {
            id: 0,
            raw_name: b"data",
            max_bytes: 4,
        },
        &dst,
        &cancel,
        None,
        || Err("synthetic source changed".into()),
        |_, w, _| {
            w.write_all(b"abc").unwrap();
            Ok((3, ()))
        },
    )
    .unwrap_err();
    assert!(matches!(err, CoreError::SourceChanged(_)));
    assert!(!dst.exists());
    assert_no_stage(&root);
}

#[cfg(any(target_os = "macos", windows))]
#[test]
fn unknown_stream_keeps_original_source_provenance() {
    let (_guard, root) = fixture();
    let source = root.join("synthetic.gz");
    fs::write(&source, b"ordinary input").unwrap();
    #[cfg(target_os = "macos")]
    let mark = "0081;6553f100;QuarkTest;";
    #[cfg(target_os = "macos")]
    assert!(std::process::Command::new("/usr/bin/xattr")
        .args(["-w", "com.apple.quarantine", mark])
        .arg(&source)
        .status()
        .unwrap()
        .success());
    #[cfg(windows)]
    {
        let mut ads = source.as_os_str().to_os_string();
        ads.push(":Zone.Identifier:$DATA");
        fs::write(Path::new(&ads), b"[ZoneTransfer]\r\nZoneId=3\r\n").unwrap();
    }
    let held = fs::File::open(&source).unwrap();
    let output = root.join("data.bin");
    let (published, ()) = quark_core::extract_new_stream(
        quark_core::StreamInput {
            id: 0,
            raw_name: b"data.bin",
            max_bytes: 8,
        },
        &output,
        &AtomicBool::new(false),
        Some((&source, &held)),
        || Ok(()),
        |_, w, _| {
            w.write_all(b"abc").unwrap();
            Ok((3, ()))
        },
    )
    .unwrap();
    assert_eq!(published.bytes, 3);
    assert_eq!(fs::read(&output).unwrap(), b"abc");
    #[cfg(target_os = "macos")]
    {
        let got = std::process::Command::new("/usr/bin/xattr")
            .args(["-p", "com.apple.quarantine"])
            .arg(&output)
            .output()
            .unwrap();
        assert!(got.status.success());
        assert_eq!(String::from_utf8(got.stdout).unwrap().trim_end(), mark);
    }
    #[cfg(windows)]
    {
        let mut ads = output.as_os_str().to_os_string();
        ads.push(":Zone.Identifier:$DATA");
        assert_eq!(
            fs::read(Path::new(&ads)).unwrap(),
            b"[ZoneTransfer]\r\nZoneId=3\r\n"
        );
    }
    assert_no_stage(&root);
}
