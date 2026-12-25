// Include inside model.rs tests, or as #[cfg(test)] mod additional_model_tests child.
use super::*;
use crate::format_contract::OuterIntegrity;

fn catalog(zstd: bool) -> FormatCatalog {
    FormatCatalog {
        additional_enabled: true,
        zstd_enabled: zstd,
        ..FormatCatalog::default()
    }
}
fn ordinary_absolute(name: &str) -> std::path::PathBuf {
    std::env::temp_dir().join(name)
}
fn additional_envelope(kind: ArchiveKind, session: u64) -> Response {
    let mut actual_catalog = catalog(true);
    actual_catalog.rar5_read_enabled = kind == ArchiveKind::Rar5;
    let caps = actual_catalog.capabilities(kind).unwrap();
    let stream = caps.output == OutputMode::NewFile;
    let source_bytes = Some(51);
    let page = BrowserPage {
        session,
        location: Location::Folder(0),
        breadcrumbs: vec![Crumb {
            folder: 0,
            label: "Archive".into(),
        }],
        offset: 0,
        total: 1,
        rows: vec![BrowserRow {
            target: RowTarget::Entry(0),
            name: "note.txt".into(),
            detail: String::new(),
            size: (!stream).then_some(42),
            compressed_size: (kind == ArchiveKind::Rar5).then_some(20),
            method: if kind == ArchiveKind::Rar5 {
                Some("RAR5 m1".into())
            } else if stream {
                Some(
                    if kind == ArchiveKind::Gzip {
                        "GZIP"
                    } else {
                        "Zstandard"
                    }
                    .into(),
                )
            } else {
                None
            },
            supported: true,
        }],
    };
    Response::AdditionalOpened {
        archive: OpenedArchive {
            session,
            name: "sample".into(),
            size: source_bytes,
            entry_count: 1,
            unsupported_entries: 0,
            root: 0,
            page,
        },
        format: FormatOpened {
            session,
            kind,
            source_bytes,
            entry_count: 1,
            capabilities: caps,
        },
    }
}
fn open_additional_model(model: &mut UiModel, kind: ArchiveKind, session: u64, name: &str) {
    let job = model
        .start(Request::Open {
            path: ordinary_absolute(name),
        })
        .unwrap();
    assert!(model.finish(job.id, Ok(additional_envelope(kind, session))));
    assert_eq!(model.session(), Some(session));
    assert_eq!(model.archive_kind(), Some(kind));
}
fn model_error(model: &UiModel) {
    assert!(matches!(model.notice, Some(Notice::Error(_))));
}

#[test]
fn additional_catalog_and_open_envelope_bind_requested_format() {
    let mut model = UiModel::with_catalog(catalog(false));
    assert!(model
        .start(Request::Open {
            path: ordinary_absolute("disabled.tar.zst")
        })
        .is_err());
    assert!(model
        .start(Request::Open {
            path: ordinary_absolute("disabled.rar")
        })
        .is_err());
    let job = model
        .start(Request::Open {
            path: ordinary_absolute("notes.tar.gz"),
        })
        .unwrap();
    assert!(model.finish(job.id, Ok(additional_envelope(ArchiveKind::Tar, 9))));
    assert!(model.archive.is_none());
    model_error(&model);
    open_additional_model(&mut model, ArchiveKind::Gzip, 10, "sample.gz");
    assert_eq!(model.page.as_ref().unwrap().rows[0].size, None);
    assert_eq!(model.page.as_ref().unwrap().rows[0].compressed_size, None);
    let job = model
        .start(Request::Open {
            path: ordinary_absolute("legacy.zip"),
        })
        .unwrap();
    assert!(model.finish(job.id, Ok(additional_envelope(ArchiveKind::Gzip, 11))));
    assert_eq!(model.session(), Some(10));
    model_error(&model);
}

#[test]
fn additional_stream_checks_exact_selection_and_late_publication_notice() {
    let mut model = UiModel::with_catalog(catalog(true));
    open_additional_model(&mut model, ArchiveKind::Zstd, 15, "sample.zst");
    assert!(model
        .start(Request::Preview {
            session: 15,
            entry: 0,
            limit: 64
        })
        .is_err());
    assert!(model
        .start(Request::Verify {
            session: 15,
            selection: Selection::Entries(vec![1])
        })
        .is_err());
    assert!(model
        .start(Request::Extract {
            session: 15,
            selection: Selection::All,
            destination: ordinary_absolute("tree"),
            preset: ExtractionPreset::SyncEachFile
        })
        .is_err());
    let output = ordinary_absolute("actual-note.txt");
    assert!(model
        .start(Request::ExtractFile {
            session: 15,
            entry: 1,
            output: output.clone()
        })
        .is_err());
    let job = model
        .start(Request::Verify {
            session: 15,
            selection: Selection::All,
        })
        .unwrap();
    let integrity = VerifiedIntegrity::StreamComplete(OuterIntegrity::ZstdNoFrameChecksum);
    let verified = FormatVerified {
        session: 15,
        files: 1,
        bytes: 42,
        integrity,
    };
    assert!(model.finish(
        job.id,
        Ok(Response::AdditionalVerified {
            kind: ArchiveKind::Zstd,
            verified
        })
    ));
    assert_eq!(
        model.notice,
        Some(Notice::AdditionalVerified {
            kind: ArchiveKind::Zstd,
            verified
        })
    );
    let wrong = model
        .start(Request::ExtractFile {
            session: 15,
            entry: 0,
            output: output.clone(),
        })
        .unwrap();
    let result = FormatExtracted {
        session: 15,
        output: output.clone(),
        mode: OutputMode::NewFile,
        bytes: 42,
        integrity,
    };
    let mut wrong_output = result.clone();
    wrong_output.output = ordinary_absolute("wrong-output.txt");
    assert!(model.finish(
        wrong.id,
        Ok(Response::AdditionalExtracted {
            kind: ArchiveKind::Zstd,
            extracted: wrong_output,
            entries: 1,
            warnings: vec![]
        })
    ));
    model_error(&model);
    let valid = model
        .start(Request::ExtractFile {
            session: 15,
            entry: 0,
            output,
        })
        .unwrap();
    assert!(model.cancel(JobClass::Write));
    assert!(model.finish(
        valid.id,
        Ok(Response::AdditionalExtracted {
            kind: ArchiveKind::Zstd,
            extracted: result.clone(),
            entries: 1,
            warnings: vec![]
        })
    ));
    assert_eq!(
        model.notice,
        Some(Notice::AdditionalExtracted {
            kind: ArchiveKind::Zstd,
            extracted: result,
            entries: 1,
            warnings: vec![]
        })
    );
    assert!(!model.is_busy(JobClass::Write));
}

#[test]
fn additional_tree_verification_preview_and_stale_browse_are_typed() {
    let mut model = UiModel::with_catalog(catalog(true));
    open_additional_model(&mut model, ArchiveKind::TarGzip, 21, "sample.tar.gz");
    assert!(model.select(0, false));
    let integrity = VerifiedIntegrity::TarStructureOnly {
        outer: Some(OuterIntegrity::GzipCrcAndIsize),
    };
    let verify = model
        .start(Request::Verify {
            session: 21,
            selection: Selection::Entries(vec![0]),
        })
        .unwrap();
    assert!(model.finish(
        verify.id,
        Ok(Response::AdditionalVerified {
            kind: ArchiveKind::TarGzip,
            verified: FormatVerified {
                session: 21,
                files: 1,
                bytes: 42,
                integrity: VerifiedIntegrity::ZipCrcAndSize
            }
        })
    ));
    model_error(&model);
    let verify = model
        .start(Request::Verify {
            session: 21,
            selection: Selection::Entries(vec![0]),
        })
        .unwrap();
    assert!(model.finish(
        verify.id,
        Ok(Response::AdditionalVerified {
            kind: ArchiveKind::TarGzip,
            verified: FormatVerified {
                session: 21,
                files: 0,
                bytes: 0,
                integrity
            }
        })
    ));
    model_error(&model);
    let page = model.page.clone().unwrap();
    assert!(model.accepts_column_page(
        21,
        0,
        &Response::AdditionalPage {
            kind: ArchiveKind::TarGzip,
            page: page.clone()
        }
    ));
    assert!(!model.accepts_column_page(21, 0, &Response::Page(page.clone())));
    let req = Request::Browse {
        session: 21,
        folder: 0,
        offset: 0,
        limit: PAGE_LIMIT,
    };
    let first = model.start(req.clone()).unwrap();
    let later = model.start(req).unwrap();
    assert!(!model.finish(
        first.id,
        Ok(Response::AdditionalPage {
            kind: ArchiveKind::TarGzip,
            page: page.clone()
        })
    ));
    assert!(model.finish(
        later.id,
        Ok(Response::AdditionalPage {
            kind: ArchiveKind::TarGzip,
            page
        })
    ));
    assert!(model.focus_preview(0));
    let preview = model
        .start(Request::Preview {
            session: 21,
            entry: 0,
            limit: 8,
        })
        .unwrap();
    let output = Preview {
        session: 21,
        entry: 0,
        bytes: b"note".to_vec(),
        truncated: true,
        crc_verified: false,
    };
    let status = PreviewIntegrity::TarStructureOnly {
        outer: Some(OuterIntegrity::GzipCrcAndIsize),
    };
    assert!(model.finish(
        preview.id,
        Ok(Response::AdditionalPreview {
            kind: ArchiveKind::TarGzip,
            preview: output,
            integrity: status
        })
    ));
    assert_eq!(model.additional_preview_integrity, Some(status));
    open_additional_model(&mut model, ArchiveKind::Gzip, 22, "next.gz");
    assert!(model.additional_preview_integrity.is_none());
    let activate = model.start(Request::Activate { session: 21 }).unwrap();
    assert!(model.finish(
        activate.id,
        Ok(additional_envelope(ArchiveKind::TarGzip, 21))
    ));
    assert_eq!(model.archive_kind(), Some(ArchiveKind::TarGzip));
    let activate = model.start(Request::Activate { session: 22 }).unwrap();
    assert!(model.finish(activate.id, Ok(additional_envelope(ArchiveKind::Tar, 22))));
    assert_eq!(model.archive_kind(), Some(ArchiveKind::TarGzip));
    model_error(&model);
}

#[test]
fn additional_create_intent_and_result_use_exact_format_and_destination() {
    let mut model = UiModel::with_catalog(catalog(false));
    let input = ordinary_absolute("input.txt");
    let output = ordinary_absolute("new.tar.gz");
    let valid = AdditionalCreateIntent {
        kind: CreateKind::TarGzipPax,
        inputs: vec![input.clone()],
        output: output.clone(),
    };
    let mut inconsistent = valid.clone();
    inconsistent.output = ordinary_absolute("wrong.tar.zst");
    assert!(model
        .start(Request::CreateAdditional {
            intent: inconsistent
        })
        .is_err());
    assert!(model
        .start(Request::CreateAdditional {
            intent: AdditionalCreateIntent {
                kind: CreateKind::Zstd,
                inputs: vec![input],
                output: ordinary_absolute("disabled.zst")
            }
        })
        .is_err());
    let job = model
        .start(Request::CreateAdditional {
            intent: valid.clone(),
        })
        .unwrap();
    let outcome = Completed {
        output: output.clone(),
        entries: 1,
        bytes: 42,
        warnings: vec![],
    };
    assert!(model.finish(
        job.id,
        Ok(Response::AdditionalCreated {
            kind: CreateKind::TarGzipUstar,
            completed: outcome.clone()
        })
    ));
    model_error(&model);
    let job = model
        .start(Request::CreateAdditional { intent: valid })
        .unwrap();
    assert!(model.finish(
        job.id,
        Ok(Response::AdditionalCreated {
            kind: CreateKind::TarGzipPax,
            completed: outcome.clone()
        })
    ));
    assert_eq!(
        model.notice,
        Some(Notice::AdditionalCreated {
            kind: CreateKind::TarGzipPax,
            completed: outcome
        })
    );
}

#[test]
fn rar5_preview_requires_full_member_crc_and_actual_packed_metadata() {
    let mut available = catalog(true);
    available.rar5_read_enabled = true;
    let mut model = UiModel::with_catalog(available);
    open_additional_model(&mut model, ArchiveKind::Rar5, 31, "sample.rar");
    assert_eq!(
        model.page.as_ref().unwrap().rows[0].compressed_size,
        Some(20)
    );
    assert!(model
        .start(Request::CreateAdditional {
            intent: AdditionalCreateIntent {
                kind: CreateKind::Rar5Store,
                inputs: vec![ordinary_absolute("input.txt")],
                output: ordinary_absolute("sample-out.rar"),
            }
        })
        .is_err());
    assert!(model.focus_preview(0));
    let req = Request::Preview {
        session: 31,
        entry: 0,
        limit: 3,
    };
    let preview = Preview {
        session: 31,
        entry: 0,
        bytes: b"abc".to_vec(),
        truncated: true,
        crc_verified: true,
    };
    let job = model.start(req.clone()).unwrap();
    assert!(model.finish(
        job.id,
        Ok(Response::AdditionalPreview {
            kind: ArchiveKind::Rar5,
            preview: preview.clone(),
            integrity: PreviewIntegrity::TarStructureOnly { outer: None },
        })
    ));
    assert!(model.preview.is_none());
    model_error(&model);
    let job = model.start(req).unwrap();
    assert!(model.finish(
        job.id,
        Ok(Response::AdditionalPreview {
            kind: ArchiveKind::Rar5,
            preview,
            integrity: PreviewIntegrity::Rar5CrcAndSize,
        })
    ));
    assert!(model
        .preview
        .as_ref()
        .is_some_and(|p| p.crc_verified && p.truncated));
    assert_eq!(
        model.additional_preview_integrity,
        Some(PreviewIntegrity::Rar5CrcAndSize)
    );
}
