//! Native non-ZIP dispatcher. The parent owns shared retained session IDs,
//! generation checks and aggregate modeled memory budget. ZIP/cache unchanged.
use super::*;
use quark_app::format_session as app;
use quark_ui::format_contract as contract;
use std::path::Path;

pub(super) fn archive_kind(session: &app::FormatSession) -> contract::ArchiveKind {
    use app::AdditionalFormat::*;
    match session.kind() {
        Tar => contract::ArchiveKind::Tar,
        Gzip => contract::ArchiveKind::Gzip,
        Zstd => contract::ArchiveKind::Zstd,
        TarGzip => contract::ArchiveKind::TarGzip,
        TarZstd => contract::ArchiveKind::TarZstd,
        Rar5 => contract::ArchiveKind::Rar5,
    }
}
fn app_kind(kind: contract::ArchiveKind) -> Result<app::AdditionalFormat, UiError> {
    use contract::ArchiveKind::*;
    Ok(match kind {
        Tar => app::AdditionalFormat::Tar,
        Gzip => app::AdditionalFormat::Gzip,
        Zstd => app::AdditionalFormat::Zstd,
        TarGzip => app::AdditionalFormat::TarGzip,
        TarZstd => app::AdditionalFormat::TarZstd,
        Rar5 => app::AdditionalFormat::Rar5,
        Zip => return Err(invalid("ZIP uses the existing archive session")),
    })
}
pub(super) fn additional_available(kind: contract::ArchiveKind) -> bool {
    app_kind(kind)
        .ok()
        .and_then(app::AdditionalFormat::capabilities)
        .is_some()
}
fn session_capabilities(session: &app::FormatSession) -> Result<contract::Capabilities, UiError> {
    let kind = archive_kind(session);
    let actual = session
        .kind()
        .capabilities()
        .ok_or_else(|| UiError::new(ErrorKind::Unsupported, "Archive format is not enabled"))?;
    use app::{CreationInputs, ExtractionMode};
    Ok(contract::Capabilities {
        multi_member_selection: actual.multi_member,
        output: match actual.extraction {
            ExtractionMode::NewFile => contract::OutputMode::NewFile,
            ExtractionMode::NewDirectory => contract::OutputMode::NewFolder,
        },
        creation_inputs: match actual.creation_inputs {
            CreationInputs::SingleRegularFile => contract::CreationInputs::OneRegularFile,
            CreationInputs::FilesAndDirectories => contract::CreationInputs::FilesAndFolders,
        },
        text_or_hex_preview: actual.preview_prefix,
        verified_static_image: actual.image_preview,
        zip_presets: false,
        strict_only: actual.strict_only,
        logical_size_at_open: !matches!(
            kind,
            contract::ArchiveKind::Gzip | contract::ArchiveKind::Zstd
        ),
        per_member_compressed_size: kind == contract::ArchiveKind::Rar5,
    })
}
fn outer(value: app::OuterIntegrity) -> contract::OuterIntegrity {
    match value {
        app::OuterIntegrity::GzipCrcAndIsize => contract::OuterIntegrity::GzipCrcAndIsize,
        app::OuterIntegrity::ZstdFrameChecksum => contract::OuterIntegrity::ZstdFrameChecksum,
        app::OuterIntegrity::ZstdNoFrameChecksum => contract::OuterIntegrity::ZstdNoFrameChecksum,
    }
}
fn integrity(value: app::FormatIntegrity) -> contract::VerifiedIntegrity {
    match value {
        app::FormatIntegrity::TarStructureOnly { outer: value } => {
            contract::VerifiedIntegrity::TarStructureOnly {
                outer: value.map(outer),
            }
        }
        app::FormatIntegrity::Rar5CrcAndSize => contract::VerifiedIntegrity::Rar5CrcAndSize,
        app::FormatIntegrity::StreamComplete(value) => {
            contract::VerifiedIntegrity::StreamComplete(outer(value))
        }
    }
}
/// The caller reserves its shared open lane and captures the aggregate
/// remaining budget before calling. No backend lock is held during decoding.
pub(super) fn open_additional(
    path: &Path,
    kind: contract::ArchiveKind,
    remaining: usize,
    control: &OperationControl,
) -> Result<Arc<app::FormatSession>, UiError> {
    let format = app_kind(kind)?;
    if format.capabilities().is_none() {
        return Err(UiError::new(
            ErrorKind::Unsupported,
            "Archive format is not enabled",
        ));
    }
    let session = with_control(control, "Opening archive", None, |c| {
        app::FormatSession::open(path, format, remaining, c)
    })?;
    control.check()?;
    Ok(Arc::new(session))
}
fn metadata<T>(
    session: &app::FormatSession,
    control: &OperationControl,
    visit: impl FnOnce(app::FormatMetadata<'_>) -> Result<T, UiError>,
) -> Result<T, UiError> {
    let app_control = Control::from_cancel_flag(control.cancel_flag());
    // The nested typed UI result preserves validation/cancellation errors;
    // the outer checked callback still validates held source on both exits.
    session
        .with_metadata(&app_control, |meta| Ok(visit(meta)))
        .map_err(|e| app_error(e, control))?
}
fn row(meta: &app::FormatMetadata<'_>, id: NodeId, search: bool) -> Result<BrowserRow, UiError> {
    let index = meta.index;
    let node = index
        .node(id)
        .ok_or_else(|| internal("Missing indexed node"))?;
    let name = index
        .display_name(id)
        .ok_or_else(|| internal("Missing indexed name"))?
        .to_string();
    let detail = if search {
        index
            .raw_path(id)
            .map(|p| display_bytes(p).into_owned())
            .unwrap_or_default()
    } else {
        String::new()
    };
    if node.kind() == NodeKind::Directory {
        return Ok(BrowserRow {
            target: RowTarget::Folder(id.0.into()),
            name,
            detail,
            size: None,
            compressed_size: None,
            method: None,
            supported: true,
        });
    }
    let id = node
        .entry_id()
        .ok_or_else(|| internal("Missing indexed entry ID"))?;
    let e = meta
        .entry(id)
        .filter(|e| e.kind == app::BrowserEntryKind::Regular)
        .ok_or_else(|| internal("Missing regular archive entry"))?;
    let method = match meta.kind {
        app::AdditionalFormat::Gzip => Some("GZIP".into()),
        app::AdditionalFormat::Zstd => Some("Zstandard".into()),
        app::AdditionalFormat::Rar5 => Some(match e.rar5_method {
            Some(0) => "RAR5 Store".into(),
            Some(method @ 1..=5) => format!("RAR5 m{method}"),
            _ => return Err(internal("Invalid RAR5 method metadata")),
        }),
        // TAR members do not have their own compression method/size.
        app::AdditionalFormat::Tar
        | app::AdditionalFormat::TarGzip
        | app::AdditionalFormat::TarZstd => None,
    };
    Ok(BrowserRow {
        target: RowTarget::Entry(e.id),
        name,
        detail,
        size: e.logical_size,
        compressed_size: e.compressed_size,
        method,
        supported: true,
    })
}
fn folder_page(
    meta: &app::FormatMetadata<'_>,
    session: SessionId,
    folder: FolderId,
    offset: usize,
    limit: usize,
    control: &OperationControl,
) -> Result<BrowserPage, UiError> {
    control.check()?;
    let index = meta.index;
    let folder_id = to_node(folder)?;
    if index.node(folder_id).map(|n| n.kind()) != Some(NodeKind::Directory) {
        return Err(invalid("Unknown folder"));
    }
    let total = index
        .children(folder_id)
        .ok_or_else(|| internal("Missing indexed folder"))?
        .len();
    let end = check_page(offset, limit, total)?;
    let children = index
        .sorted_children_range(folder_id, SortOrder::NameAscending, offset..end)
        .map_err(ioerr)?;
    let mut breadcrumbs = Vec::new();
    let mut current = Some(folder_id);
    while let Some(id) = current {
        control.check()?;
        let node = index
            .node(id)
            .ok_or_else(|| internal("Invalid folder ancestry"))?;
        breadcrumbs.push(Crumb {
            folder: id.0.into(),
            label: if id == index.root() {
                "Archive".into()
            } else {
                index
                    .display_name(id)
                    .ok_or_else(|| internal("Missing crumb"))?
                    .to_string()
            },
        });
        current = node.parent();
    }
    breadcrumbs.reverse();
    let rows = children
        .iter()
        .map(|&id| {
            control.check()?;
            row(meta, id, false)
        })
        .collect::<Result<Vec<_>, UiError>>()?;
    Ok(BrowserPage {
        session,
        location: Location::Folder(folder),
        breadcrumbs,
        rows,
        offset,
        total,
    })
}
pub(super) fn additional_opened(
    session: &app::FormatSession,
    id: SessionId,
    control: &OperationControl,
) -> Result<Response, UiError> {
    let kind = archive_kind(session);
    let capabilities = session_capabilities(session)?;
    let name = session
        .source()
        .file_name()
        .map(|v| display_bytes(v.as_encoded_bytes()).into_owned())
        .unwrap_or_else(|| "Archive".into());
    metadata(session, control, |meta| {
        let root = meta.index.root().0.into();
        let entry_count = meta.entry_count();
        let page = folder_page(&meta, id, root, 0, PAGE_LIMIT, control)?;
        let archive = OpenedArchive {
            session: id,
            name,
            size: Some(meta.source_bytes),
            entry_count,
            unsupported_entries: 0,
            root,
            page,
        };
        let format = contract::FormatOpened {
            session: id,
            kind,
            source_bytes: Some(meta.source_bytes),
            entry_count,
            capabilities,
        };
        Ok(Response::AdditionalOpened { archive, format })
    })
}
pub(super) fn additional_folder(
    session: &app::FormatSession,
    id: SessionId,
    folder: FolderId,
    offset: usize,
    limit: usize,
    control: &OperationControl,
) -> Result<Response, UiError> {
    let kind = archive_kind(session);
    metadata(session, control, |meta| {
        Ok(Response::AdditionalPage {
            kind,
            page: folder_page(&meta, id, folder, offset, limit, control)?,
        })
    })
}
pub(super) fn additional_search(
    session: &app::FormatSession,
    id: SessionId,
    query: String,
    offset: usize,
    limit: usize,
    control: &OperationControl,
) -> Result<Response, UiError> {
    if query.len() > QUERY_LIMIT || limit == 0 || limit > PAGE_LIMIT {
        return Err(invalid("Invalid search bounds"));
    }
    let kind = archive_kind(session);
    metadata(session, control, |meta| {
        let index = meta.index;
        let mut cursor = 0usize;
        let mut total = 0usize;
        let mut rows = Vec::new();
        loop {
            control.check()?;
            let page = index
                .search_page(&query, cursor, 8192, PAGE_LIMIT)
                .map_err(ioerr)?;
            for node in page.nodes {
                control.check()?;
                if total >= offset && rows.len() < limit {
                    rows.push(row(&meta, node, true)?);
                }
                total = total
                    .checked_add(1)
                    .ok_or_else(|| internal("Search count overflow"))?;
            }
            match page.next_cursor {
                Some(next) if next > cursor => cursor = next,
                Some(_) => return Err(internal("Invalid search cursor")),
                None => break,
            }
        }
        check_page(offset, limit, total)?;
        Ok(Response::AdditionalPage {
            kind,
            page: BrowserPage {
                session: id,
                location: Location::Search(query),
                breadcrumbs: Vec::new(),
                rows,
                offset,
                total,
            },
        })
    })
}

struct Selected {
    ids: Option<Vec<EntryId>>,
    files: usize,
    total: Option<u64>,
}
fn selected(
    session: &app::FormatSession,
    selection: Selection,
    control: &OperationControl,
) -> Result<Selected, UiError> {
    metadata(session, control, |meta| {
        let mut ids = BTreeSet::new();
        let all = matches!(&selection, Selection::All);
        match selection {
            Selection::All => {}
            Selection::Entries(entries) => {
                if entries.len() > meta.entry_count() {
                    return Err(invalid("Selection exceeds entry limit"));
                }
                for id in entries {
                    control.check()?;
                    meta.entry(id).ok_or_else(|| invalid("Unknown entry"))?;
                    ids.insert(id);
                }
            }
            Selection::Targets(targets) => {
                let index = meta.index;
                if targets.len() > index.node_count() {
                    return Err(invalid("Selection exceeds node limit"));
                }
                let mut pending = Vec::new();
                let mut queued = HashSet::new();
                for target in targets {
                    control.check()?;
                    match target {
                        RowTarget::Entry(id) => {
                            meta.entry(id)
                                .filter(|entry| entry.kind == app::BrowserEntryKind::Regular)
                                .ok_or_else(|| invalid("Unknown regular entry"))?;
                            ids.insert(id);
                        }
                        RowTarget::Folder(id) => {
                            let node = to_node(id)?;
                            if index.node(node).map(|n| n.kind()) != Some(NodeKind::Directory) {
                                return Err(invalid("Unknown folder"));
                            }
                            if queued.insert(node) {
                                pending.push(node);
                            }
                        }
                    }
                }
                while let Some(node) = pending.pop() {
                    control.check()?;
                    let entry = index
                        .node(node)
                        .ok_or_else(|| internal("Missing indexed node"))?;
                    if let Some(id) = entry.entry_id() {
                        meta.entry(id).ok_or_else(|| invalid("Unknown entry"))?;
                        ids.insert(id);
                    }
                    if let Some(children) = index.children(node) {
                        for &child in children {
                            control.check()?;
                            if queued.insert(child) {
                                pending.push(child);
                            }
                        }
                    }
                }
            }
        }
        if !all && ids.is_empty() {
            return Err(invalid("Select at least one archive entry"));
        }
        let mut files = 0usize;
        let mut total = Some(0u64);
        let mut account = |id| {
            control.check()?;
            let entry = meta
                .entry(id)
                .ok_or_else(|| internal("Missing selected entry"))?;
            if entry.kind == app::BrowserEntryKind::Regular {
                files = files
                    .checked_add(1)
                    .ok_or_else(|| internal("Selected file count overflow"))?;
            }
            total = match (total, entry.logical_size) {
                (Some(n), Some(size)) => Some(
                    n.checked_add(size)
                        .ok_or_else(|| internal("Selected size overflow"))?,
                ),
                _ => None,
            };
            Ok::<(), UiError>(())
        };
        if all {
            for i in 0..meta.entry_count() {
                account(i as u64)?;
            }
        } else {
            for &id in &ids {
                account(id)?;
            }
        }
        Ok(Selected {
            ids: (!all).then(|| ids.into_iter().collect()),
            files,
            total,
        })
    })
}
pub(super) fn additional_verify(
    session: &app::FormatSession,
    id: SessionId,
    selection: Selection,
    control: &OperationControl,
) -> Result<Response, UiError> {
    let selection = selected(session, selection, control)?;
    let actual = with_control(control, "Verifying archive", selection.total, |c| {
        session.verify(selection.ids.as_deref(), c)
    })?;
    if actual.files != selection.files || selection.total.is_some_and(|n| n != actual.bytes) {
        return Err(internal(
            "Verification result does not match selected entries",
        ));
    }
    let kind = archive_kind(session);
    let verified = contract::FormatVerified {
        session: id,
        files: actual.files,
        bytes: actual.bytes,
        integrity: integrity(actual.integrity),
    };
    Ok(Response::AdditionalVerified { kind, verified })
}
pub(super) fn additional_preview(
    session: &app::FormatSession,
    id: SessionId,
    entry: EntryId,
    limit: usize,
    control: &OperationControl,
) -> Result<Response, UiError> {
    let caps = session_capabilities(session)?;
    if !caps.text_or_hex_preview {
        return Err(UiError::new(
            ErrorKind::Unsupported,
            "Prefix preview is not supported for this format",
        ));
    }
    let actual = with_control(control, "Reading preview", None, |c| {
        session.preview(entry, limit.min(PREVIEW_LIMIT), c)
    })?;
    let kind = archive_kind(session);
    let integrity = match actual.integrity {
        app::FormatPreviewIntegrity::TarStructureOnly { outer: value } => {
            contract::PreviewIntegrity::TarStructureOnly {
                outer: value.map(outer),
            }
        }
        app::FormatPreviewIntegrity::Rar5CrcAndSize => contract::PreviewIntegrity::Rar5CrcAndSize,
    };
    let preview = Preview {
        session: id,
        entry,
        bytes: actual.bytes,
        truncated: actual.truncated,
        crc_verified: integrity == contract::PreviewIntegrity::Rar5CrcAndSize,
    };
    Ok(Response::AdditionalPreview {
        kind,
        preview,
        integrity,
    })
}
pub(super) fn additional_extract(
    session: &app::FormatSession,
    id: SessionId,
    selection: Selection,
    parent: &Path,
    preset: ExtractionPreset,
    control: &OperationControl,
) -> Result<Response, UiError> {
    if session_capabilities(session)?.output != contract::OutputMode::NewFolder {
        return Err(UiError::new(
            ErrorKind::Unsupported,
            "Select an explicit new file for this format",
        ));
    }
    if preset != ExtractionPreset::SyncEachFile {
        return Err(invalid("This format requires strict extraction"));
    }
    let selection = selected(session, selection, control)?;
    let actual = with_control(control, "Extracting", selection.total, |c| {
        session.extract_to_parent(selection.ids.as_deref(), parent, c)
    })?;
    // Actual publication is already committed. Do not substitute requested
    // parent for published output or report a cancellation after success.
    let result = actual.publication;
    let kind = archive_kind(session);
    let extracted = contract::FormatExtracted {
        session: id,
        output: result.destination,
        mode: contract::OutputMode::NewFolder,
        bytes: result.bytes,
        integrity: integrity(actual.integrity),
    };
    Ok(Response::AdditionalExtracted {
        kind,
        extracted,
        entries: result.files + result.directories,
        warnings: vec![extraction_durability_notice(result.durability).to_owned()],
    })
}
pub(super) fn additional_extract_file(
    session: &app::FormatSession,
    id: SessionId,
    entry: EntryId,
    output: &Path,
    control: &OperationControl,
) -> Result<Response, UiError> {
    if session_capabilities(session)?.output != contract::OutputMode::NewFile {
        return Err(UiError::new(
            ErrorKind::Unsupported,
            "This format extracts to a new directory",
        ));
    }
    if entry != 0 {
        return Err(invalid("Unknown stream entry"));
    }
    let actual = with_control(control, "Extracting file", None, |c| {
        session.extract_file(entry, output, c)
    })?;
    let result = actual.publication;
    let mut warnings =
        vec![extraction_durability_notice(ExtractionDurability::SyncEachFile).to_owned()];
    warnings.extend(result.cleanup_warning);
    let kind = archive_kind(session);
    let extracted = contract::FormatExtracted {
        session: id,
        output: result.destination,
        mode: contract::OutputMode::NewFile,
        bytes: result.bytes,
        integrity: integrity(actual.integrity),
    };
    Ok(Response::AdditionalExtracted {
        kind,
        extracted,
        entries: 1,
        warnings,
    })
}
pub(super) fn additional_create(
    intent: contract::AdditionalCreateIntent,
    control: &OperationControl,
) -> Result<Response, UiError> {
    use contract::CreateKind::*;
    let app_kind = match intent.kind {
        Zip => return Err(invalid("ZIP uses the existing create request")),
        TarUstar => app::AdditionalCreate::TarUstar,
        TarPax => app::AdditionalCreate::TarPax,
        Gzip => app::AdditionalCreate::Gzip,
        Zstd => app::AdditionalCreate::Zstd,
        TarGzipUstar => app::AdditionalCreate::TarGzipUstar,
        TarGzipPax => app::AdditionalCreate::TarGzipPax,
        TarZstdUstar => app::AdditionalCreate::TarZstdUstar,
        TarZstdPax => app::AdditionalCreate::TarZstdPax,
        Rar5Store => app::AdditionalCreate::Rar5Store,
        Rar5Compressed => app::AdditionalCreate::Rar5Compressed,
    };
    if !app_kind.available() {
        return Err(UiError::new(
            ErrorKind::Unsupported,
            "Archive format is not enabled",
        ));
    }
    let result = with_control(control, "Creating archive", None, |c| {
        app::create_additional(&intent.inputs, &intent.output, app_kind, c)
    })?;
    Ok(Response::AdditionalCreated {
        kind: intent.kind,
        completed: Completed {
            output: result.destination,
            entries: result.entries,
            bytes: result.source_bytes,
            warnings: result.cleanup_warning.into_iter().collect(),
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn fresh() -> OperationControl {
        OperationControl::default()
    }

    #[test]
    fn native_catalog_rar5_read_and_store_are_independent_and_disabled_by_default() {
        let backend = DesktopBackend::default();
        let catalog = backend.format_catalog();
        assert_eq!(
            catalog.accepts(contract::ArchiveKind::Rar5),
            cfg!(feature = "experimental-rar5-read")
        );
        assert_eq!(
            catalog.accepts_create(contract::CreateKind::Rar5Store),
            cfg!(feature = "experimental-rar5-store")
        );
        assert_eq!(
            catalog.accepts_create(contract::CreateKind::Rar5Compressed),
            cfg!(feature = "experimental-rar5-compressed")
        );
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("new.rar");
        if !catalog.accepts_create(contract::CreateKind::Rar5Compressed) {
            assert!(backend
                .execute(
                    Request::CreateAdditional {
                        intent: contract::AdditionalCreateIntent {
                            kind: contract::CreateKind::Rar5Compressed,
                            inputs: vec![tmp.path().join("not-read")],
                            output: path.clone(),
                        }
                    },
                    &fresh()
                )
                .is_err());
            assert!(!path.exists());
        }
        if !catalog.accepts_create(contract::CreateKind::Rar5Store) {
            assert!(backend
                .execute(
                    Request::CreateAdditional {
                        intent: contract::AdditionalCreateIntent {
                            kind: contract::CreateKind::Rar5Store,
                            inputs: vec![tmp.path().join("not-read")],
                            output: path.clone(),
                        }
                    },
                    &fresh()
                )
                .is_err());
            assert!(!path.exists());
        }
    }

    #[cfg(feature = "experimental-rar5-store")]
    #[test]
    fn actual_backend_rar5_store_open_preview_verify_and_strict_extraction() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().canonicalize().unwrap();
        let input = base.join("sample.txt");
        let archive = base.join("new.rar");
        let payload = b"ordinary complete RAR5 payload\n".repeat(256);
        std::fs::write(&input, &payload).unwrap();
        let backend = DesktopBackend::default();
        let request = Request::CreateAdditional {
            intent: contract::AdditionalCreateIntent {
                kind: contract::CreateKind::Rar5Store,
                inputs: vec![input.clone()],
                output: archive.clone(),
            },
        };
        assert!(matches!(
            backend.execute(request.clone(), &fresh()).unwrap(),
            Response::AdditionalCreated {
                kind: contract::CreateKind::Rar5Store,
                ..
            }
        ));
        let original = std::fs::read(&archive).unwrap();
        assert!(backend.execute(request, &fresh()).is_err());
        let Response::AdditionalOpened {
            archive: opened,
            format,
        } = backend
            .execute(
                Request::Open {
                    path: archive.clone(),
                },
                &fresh(),
            )
            .unwrap()
        else {
            panic!("RAR typed open")
        };
        assert_eq!(format.kind, contract::ArchiveKind::Rar5);
        assert_eq!(opened.entry_count, 1);
        let row = &opened.page.rows[0];
        assert_eq!(row.method.as_deref(), Some("RAR5 Store"));
        assert_eq!(row.compressed_size, Some(payload.len() as u64));
        let RowTarget::Entry(entry) = row.target else {
            panic!("RAR regular member")
        };
        let session = opened.session;
        let Response::AdditionalPreview {
            preview, integrity, ..
        } = backend
            .execute(
                Request::Preview {
                    session,
                    entry,
                    limit: 17,
                },
                &fresh(),
            )
            .unwrap()
        else {
            panic!("RAR typed preview")
        };
        assert_eq!(preview.bytes, payload[..17]);
        assert!(preview.truncated && preview.crc_verified);
        assert_eq!(integrity, contract::PreviewIntegrity::Rar5CrcAndSize);
        let Response::AdditionalVerified { verified, .. } = backend
            .execute(
                Request::Verify {
                    session,
                    selection: Selection::All,
                },
                &fresh(),
            )
            .unwrap()
        else {
            panic!("RAR typed verify")
        };
        assert_eq!(
            (verified.files, verified.bytes, verified.integrity),
            (
                1,
                payload.len() as u64,
                contract::VerifiedIntegrity::Rar5CrcAndSize
            )
        );
        assert!(backend
            .execute(
                Request::Extract {
                    session,
                    selection: Selection::All,
                    destination: base.clone(),
                    preset: ExtractionPreset::OsBuffered
                },
                &fresh()
            )
            .is_err());
        let Response::AdditionalExtracted { extracted, .. } = backend
            .execute(
                Request::Extract {
                    session,
                    selection: Selection::All,
                    destination: base.clone(),
                    preset: ExtractionPreset::SyncEachFile,
                },
                &fresh(),
            )
            .unwrap()
        else {
            panic!("RAR typed strict tree")
        };
        assert_eq!(extracted.mode, contract::OutputMode::NewFolder);
        assert_eq!(
            extracted.integrity,
            contract::VerifiedIntegrity::Rar5CrcAndSize
        );
        assert_eq!(
            std::fs::read(extracted.output.join("sample.txt")).unwrap(),
            payload
        );
        assert_eq!(std::fs::read(&archive).unwrap(), original);
        assert_eq!(std::fs::read(&input).unwrap(), payload);
    }

    #[cfg(feature = "experimental-rar5-compressed")]
    #[test]
    fn actual_backend_rar5_compressed_threshold_preview_verify_extract_nooverwrite() {
        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let small = base.join("small.txt");
        let edge = base.join("edge.txt");
        let empty = base.join("empty.txt");
        let large = base.join("large.txt");
        let archive = base.join("actual.rar");
        let small_bytes = vec![b's'; 255];
        let edge_bytes = vec![b'e'; 256];
        let empty_bytes = Vec::<u8>::new();
        let large_bytes = b"ordinary compressed payload\n".repeat(4096);
        std::fs::write(&small, &small_bytes).unwrap();
        std::fs::write(&edge, &edge_bytes).unwrap();
        std::fs::write(&empty, &empty_bytes).unwrap();
        std::fs::write(&large, &large_bytes).unwrap();
        let backend = DesktopBackend::default();
        let request = Request::CreateAdditional {
            intent: contract::AdditionalCreateIntent {
                kind: contract::CreateKind::Rar5Compressed,
                inputs: vec![small.clone(), edge.clone(), empty.clone(), large.clone()],
                output: archive.clone(),
            },
        };
        let cancelled = fresh();
        cancelled.cancel();
        assert!(backend.execute(request.clone(), &cancelled).is_err());
        assert!(!archive.exists());
        assert!(matches!(
            backend.execute(request.clone(), &fresh()).unwrap(),
            Response::AdditionalCreated {
                kind: contract::CreateKind::Rar5Compressed,
                ..
            }
        ));
        let packed = std::fs::read(&archive).unwrap();
        assert!(backend.execute(request, &fresh()).is_err());
        assert_eq!(std::fs::read(&archive).unwrap(), packed);
        let Response::AdditionalOpened {
            archive: opened,
            format,
        } = backend
            .execute(
                Request::Open {
                    path: archive.clone(),
                },
                &fresh(),
            )
            .unwrap()
        else {
            panic!("RAR typed open")
        };
        assert_eq!(format.kind, contract::ArchiveKind::Rar5);
        assert_eq!(opened.entry_count, 4);
        let session = opened.session;
        for (name, data, expected_method) in [
            ("small.txt", &small_bytes, "RAR5 Store"),
            ("edge.txt", &edge_bytes, "RAR5 m1"),
            ("empty.txt", &empty_bytes, "RAR5 Store"),
            ("large.txt", &large_bytes, "RAR5 m1"),
        ] {
            let row = opened
                .page
                .rows
                .iter()
                .find(|row| row.name == name)
                .expect("ordinary member");
            assert_eq!(row.method.as_deref(), Some(expected_method));
            assert!(row.compressed_size.is_some());
            let RowTarget::Entry(entry) = row.target else {
                panic!("ordinary regular member")
            };
            let Response::AdditionalPreview {
                preview, integrity, ..
            } = backend
                .execute(
                    Request::Preview {
                        session,
                        entry,
                        limit: 17,
                    },
                    &fresh(),
                )
                .unwrap()
            else {
                panic!("RAR typed preview")
            };
            assert_eq!(preview.bytes, data[..data.len().min(17)]);
            assert!(preview.crc_verified);
            assert_eq!(preview.truncated, data.len() > 17);
            assert_eq!(integrity, contract::PreviewIntegrity::Rar5CrcAndSize);
        }
        let Response::AdditionalVerified { verified, .. } = backend
            .execute(
                Request::Verify {
                    session,
                    selection: Selection::All,
                },
                &fresh(),
            )
            .unwrap()
        else {
            panic!("RAR typed verify")
        };
        assert_eq!(
            (verified.files, verified.bytes, verified.integrity),
            (
                4,
                (small_bytes.len() + edge_bytes.len() + large_bytes.len()) as u64,
                contract::VerifiedIntegrity::Rar5CrcAndSize
            )
        );
        assert!(backend
            .execute(
                Request::Extract {
                    session,
                    selection: Selection::All,
                    destination: base.clone(),
                    preset: ExtractionPreset::OsBuffered
                },
                &fresh()
            )
            .is_err());
        let Response::AdditionalExtracted { extracted, .. } = backend
            .execute(
                Request::Extract {
                    session,
                    selection: Selection::All,
                    destination: base,
                    preset: ExtractionPreset::SyncEachFile,
                },
                &fresh(),
            )
            .unwrap()
        else {
            panic!("RAR strict extraction")
        };
        assert_eq!(extracted.mode, contract::OutputMode::NewFolder);
        assert_eq!(
            std::fs::read(extracted.output.join("small.txt")).unwrap(),
            small_bytes
        );
        assert_eq!(
            std::fs::read(extracted.output.join("edge.txt")).unwrap(),
            edge_bytes
        );
        assert_eq!(
            std::fs::read(extracted.output.join("empty.txt")).unwrap(),
            empty_bytes
        );
        assert_eq!(
            std::fs::read(extracted.output.join("large.txt")).unwrap(),
            large_bytes
        );
        assert_eq!(std::fs::read(&archive).unwrap(), packed);
    }

    // Explicit synthetic native race/checkpoint gate. The worker must exhibit
    // actual active member progress before mutation/cancellation; a missed
    // observation never counts as evidence. Run with an external test timeout.
    #[cfg(feature = "experimental-rar5-compressed")]
    #[test]
    #[ignore = "explicit native active-operation gate on owned synthetic input"]
    fn actual_backend_rar5_compressed_live_cancel_and_source_replacement() {
        use std::io::{Read, Write};
        use std::time::{Duration, Instant};
        const TOTAL: u64 = 32 * 1024 * 1024;
        fn check_original(path: &std::path::Path) {
            let mut state = 0x83cd_4417u32;
            let mut chunk = vec![0u8; 64 * 1024];
            let mut file = std::fs::File::open(path).unwrap();
            for _ in 0..TOTAL / chunk.len() as u64 {
                file.read_exact(&mut chunk).unwrap();
                for byte in &chunk {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    assert_eq!(*byte, state as u8, "synthetic source bytes changed");
                }
            }
            assert_eq!(file.read(&mut [0u8; 1]).unwrap(), 0);
        }
        struct CancelOnPanic<'a>(&'a OperationControl);
        impl Drop for CancelOnPanic<'_> {
            fn drop(&mut self) {
                if std::thread::panicking() {
                    self.0.cancel();
                }
            }
        }
        for mutation in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let base = tmp.path().canonicalize().unwrap();
            let input = base.join("active.bin");
            let replacement = base.join("moved-original.bin");
            let archive = base.join("active.rar");
            // Bounded incompressible-looking deterministic synthetic bytes.
            let mut chunk = vec![0u8; 64 * 1024];
            let mut state = 0x83cd_4417u32;
            let mut file = std::fs::File::create(&input).unwrap();
            for _ in 0..TOTAL / chunk.len() as u64 {
                for byte in &mut chunk {
                    state ^= state << 13;
                    state ^= state >> 17;
                    state ^= state << 5;
                    *byte = state as u8;
                }
                file.write_all(&chunk).unwrap();
            }
            drop(file);
            let control = fresh();
            let request = Request::CreateAdditional {
                intent: contract::AdditionalCreateIntent {
                    kind: contract::CreateKind::Rar5Compressed,
                    inputs: vec![input.clone()],
                    output: archive.clone(),
                },
            };
            let (result, changed) = std::thread::scope(|scope| {
                let _wake_on_panic = CancelOnPanic(&control);
                let worker = scope.spawn(|| DesktopBackend::default().execute(request, &control));
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut observed = false;
                while Instant::now() < deadline && !worker.is_finished() {
                    let p = control.progress();
                    if p.completed_bytes > 0
                        && p.completed_bytes < TOTAL
                        && p.active_members
                            .iter()
                            .any(|member| member.name == "active.bin" && member.completed_bytes > 0)
                    {
                        observed = control.request_pause();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(2));
                }
                if !observed || worker.is_finished() {
                    control.cancel();
                    let _ = worker.join();
                    panic!("active RAR progress was not observed before completion");
                }
                // Reporter refreshes every 25ms; ensure active work is still
                // pending after an acknowledged request and bounded checkpoints.
                std::thread::sleep(Duration::from_millis(75));
                let paused = control.progress();
                std::thread::sleep(Duration::from_millis(75));
                let stable = control.progress();
                if worker.is_finished()
                    || !control.pause_requested()
                    || stable.completed_bytes >= TOTAL
                    || paused.completed_bytes != stable.completed_bytes
                    || stable.active_members.is_empty()
                {
                    control.cancel();
                    let _ = worker.join();
                    panic!("active RAR pause did not hold pending work");
                }
                if !mutation {
                    control.cancel();
                    return (worker.join().unwrap(), false);
                }
                let changed = match std::fs::rename(&input, &replacement) {
                    Ok(()) => {
                        #[cfg(windows)]
                        {
                            control.cancel();
                            let _ = worker.join();
                            panic!("Windows held source unexpectedly allowed rename");
                        }
                        #[cfg(not(windows))]
                        {
                            // Same bytes/size, different named file identity.
                            std::fs::copy(&replacement, &input).unwrap();
                            true
                        }
                    }
                    Err(e) => {
                        #[cfg(windows)]
                        {
                            if !matches!(e.raw_os_error(), Some(5 | 32)) {
                                control.cancel();
                                let _ = worker.join();
                                panic!("unexpected held-source rename error: {e}");
                            }
                            false
                        }
                        #[cfg(not(windows))]
                        {
                            control.cancel();
                            let _ = worker.join();
                            panic!("owned synthetic source rename failed: {e}");
                        }
                    }
                };
                assert!(control.resume());
                (worker.join().unwrap(), changed)
            });
            if !mutation {
                assert_eq!(result.unwrap_err().kind, ErrorKind::Cancelled);
                assert!(!archive.exists());
            } else if changed {
                let error = result.unwrap_err();
                assert_eq!(error.kind, ErrorKind::Io);
                assert!(
                    [
                        "Input changed during RAR creation",
                        "Input changed after planning",
                        "Input changed while opening",
                        "Input identity changed during RAR creation"
                    ]
                    .iter()
                    .any(|reason| error.message.contains(*reason)),
                    "expected exact source freshness/identity failure: {error}"
                );
                assert!(!archive.exists());
                check_original(&replacement);
            } else {
                // A platform-held name refusal is a valid safety outcome;
                // no mutation happened, so normal creation must succeed.
                assert!(matches!(
                    result.unwrap(),
                    Response::AdditionalCreated {
                        kind: contract::CreateKind::Rar5Compressed,
                        ..
                    }
                ));
                assert!(archive.is_file());
            }
            check_original(&input);
            let actual: std::collections::BTreeSet<_> = std::fs::read_dir(&base)
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect();
            let expected: std::collections::BTreeSet<_> = [
                Some(input.file_name().unwrap()),
                changed.then(|| replacement.file_name().unwrap()),
                archive.exists().then(|| archive.file_name().unwrap()),
            ]
            .into_iter()
            .flatten()
            .map(std::ffi::OsStr::to_os_string)
            .collect();
            assert_eq!(actual, expected, "private staging residue");
            if mutation && !changed {
                let backend = DesktopBackend::default();
                let Response::AdditionalOpened {
                    archive: opened,
                    format,
                } = backend
                    .execute(
                        Request::Open {
                            path: archive.clone(),
                        },
                        &fresh(),
                    )
                    .unwrap()
                else {
                    panic!("held-denial actual RAR open")
                };
                assert_eq!(format.kind, contract::ArchiveKind::Rar5);
                assert_eq!(opened.entry_count, 1);
                let session = opened.session;
                let Response::AdditionalVerified { verified, .. } = backend
                    .execute(
                        Request::Verify {
                            session,
                            selection: Selection::All,
                        },
                        &fresh(),
                    )
                    .unwrap()
                else {
                    panic!("held-denial actual RAR verify")
                };
                assert_eq!(
                    (verified.files, verified.bytes, verified.integrity),
                    (1, TOTAL, contract::VerifiedIntegrity::Rar5CrcAndSize)
                );
                let Response::AdditionalExtracted { extracted, .. } = backend
                    .execute(
                        Request::Extract {
                            session,
                            selection: Selection::All,
                            destination: base.clone(),
                            preset: ExtractionPreset::SyncEachFile,
                        },
                        &fresh(),
                    )
                    .unwrap()
                else {
                    panic!("held-denial actual strict extraction")
                };
                assert_eq!(extracted.mode, contract::OutputMode::NewFolder);
                assert_eq!(
                    extracted.integrity,
                    contract::VerifiedIntegrity::Rar5CrcAndSize
                );
                check_original(&extracted.output.join("active.bin"));
                check_original(&input);
            }
        }
    }

    #[test]
    fn additional_gzip_actual_open_verify_file_save_no_preview_or_tree() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let input = root.join("ordinary.txt");
        let archive = root.join("payload.gz");
        std::fs::write(&input, b"ordinary").unwrap();
        let created = additional_create(
            contract::AdditionalCreateIntent {
                kind: contract::CreateKind::Gzip,
                inputs: vec![input],
                output: archive.clone(),
            },
            &fresh(),
        )
        .unwrap();
        assert!(matches!(
            created,
            Response::AdditionalCreated {
                kind: contract::CreateKind::Gzip,
                ..
            }
        ));
        let s = open_additional(
            &archive,
            contract::ArchiveKind::Gzip,
            app::MODELED_RETAINED_SESSION_LIMIT,
            &fresh(),
        )
        .unwrap();
        let Response::AdditionalOpened {
            archive: opened,
            format,
        } = additional_opened(&s, 7, &fresh()).unwrap()
        else {
            panic!("typed open")
        };
        assert_eq!(opened.entry_count, 1);
        assert_eq!(opened.page.rows[0].size, None);
        assert_eq!(opened.page.rows[0].compressed_size, None);
        assert_eq!(format.capabilities.output, contract::OutputMode::NewFile);
        assert!(additional_preview(&s, 7, 0, 8, &fresh()).is_err());
        assert!(additional_verify(&s, 7, Selection::Entries(vec![1]), &fresh()).is_err());
        let Response::AdditionalVerified { kind, verified } =
            additional_verify(&s, 7, Selection::All, &fresh()).unwrap()
        else {
            panic!("typed verify")
        };
        assert_eq!(kind, contract::ArchiveKind::Gzip);
        assert_eq!((verified.files, verified.bytes), (1, 8));
        assert_eq!(
            verified.integrity,
            contract::VerifiedIntegrity::StreamComplete(contract::OuterIntegrity::GzipCrcAndIsize)
        );
        assert!(additional_extract(
            &s,
            7,
            Selection::All,
            &root,
            ExtractionPreset::SyncEachFile,
            &fresh()
        )
        .is_err());
        let dest = root.join("restored.txt");
        let Response::AdditionalExtracted { extracted, .. } =
            additional_extract_file(&s, 7, 0, &dest, &fresh()).unwrap()
        else {
            panic!("typed extraction")
        };
        assert_eq!(extracted.output, dest);
        assert_eq!(std::fs::read(&dest).unwrap(), b"ordinary");
        assert!(additional_extract_file(&s, 7, 0, &dest, &fresh()).is_err());
    }

    #[test]
    fn additional_compound_actual_folder_search_selection_and_structural_status() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let folder = root.join("folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("note.txt"), b"hello").unwrap();
        std::fs::write(folder.join("other.txt"), b"second").unwrap();
        let archive = root.join("wrapped.tar.gz");
        additional_create(
            contract::AdditionalCreateIntent {
                kind: contract::CreateKind::TarGzipPax,
                inputs: vec![folder],
                output: archive.clone(),
            },
            &fresh(),
        )
        .unwrap();
        let s = open_additional(
            &archive,
            contract::ArchiveKind::TarGzip,
            app::MODELED_RETAINED_SESSION_LIMIT,
            &fresh(),
        )
        .unwrap();
        let Response::AdditionalOpened {
            archive: opened, ..
        } = additional_opened(&s, 9, &fresh()).unwrap()
        else {
            panic!("typed open")
        };
        let RowTarget::Folder(folder_id) = opened.page.rows[0].target else {
            panic!("folder")
        };
        let Response::AdditionalPage { page, .. } =
            additional_folder(&s, 9, folder_id, 0, 256, &fresh()).unwrap()
        else {
            panic!("typed page")
        };
        assert_eq!(page.rows.len(), 2);
        assert!(page.rows.iter().all(|r| r.compressed_size.is_none()));
        let Response::AdditionalPage { page, .. } =
            additional_search(&s, 9, "note".into(), 0, 16, &fresh()).unwrap()
        else {
            panic!("typed search")
        };
        assert_eq!(page.rows.len(), 1);
        let RowTarget::Entry(entry) = page.rows[0].target else {
            panic!("entry")
        };
        let Response::AdditionalPreview {
            preview, integrity, ..
        } = additional_preview(&s, 9, entry, 3, &fresh()).unwrap()
        else {
            panic!("typed preview")
        };
        assert_eq!(preview.bytes, b"hel");
        assert!(!preview.crc_verified && preview.truncated);
        assert_eq!(
            integrity,
            contract::PreviewIntegrity::TarStructureOnly {
                outer: Some(contract::OuterIntegrity::GzipCrcAndIsize)
            }
        );
        let Response::AdditionalVerified { verified, .. } = additional_verify(
            &s,
            9,
            Selection::Targets(vec![RowTarget::Folder(folder_id)]),
            &fresh(),
        )
        .unwrap() else {
            panic!("typed verify")
        };
        assert_eq!((verified.files, verified.bytes), (2, 11));
        assert_eq!(
            verified.integrity,
            contract::VerifiedIntegrity::TarStructureOnly {
                outer: Some(contract::OuterIntegrity::GzipCrcAndIsize)
            }
        );
        assert!(additional_extract(
            &s,
            9,
            Selection::All,
            &root,
            ExtractionPreset::OsBuffered,
            &fresh()
        )
        .is_err());
        assert!(additional_extract_file(&s, 9, entry, &root.join("no-save"), &fresh()).is_err());
        let Response::AdditionalExtracted { extracted, .. } = additional_extract(
            &s,
            9,
            Selection::Entries(vec![entry]),
            &root,
            ExtractionPreset::SyncEachFile,
            &fresh(),
        )
        .unwrap() else {
            panic!("typed extract")
        };
        assert_eq!(extracted.mode, contract::OutputMode::NewFolder);
        assert_eq!(
            std::fs::read(extracted.output.join("folder/note.txt")).unwrap(),
            b"hello"
        );
        assert!(!extracted.output.join("folder/other.txt").exists());
    }
}
