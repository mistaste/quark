//! Production backend for the GPUI interface. All filesystem operations go
//! through the same application service used by the command-line interface.
use quark_app::{
    create_zip, create_zip_mixed, create_zip_parallel, extraction_durability_notice,
    extraction_supported, Control, ExtractionDurability, MixedInputCompression, Session,
};
use quark_formats::WriteMethod;
use quark_index::{display_bytes, NodeId, NodeKind, SortOrder};
use quark_ui::*;
use std::{
    collections::{BTreeSet, HashSet},
    sync::{Arc, Condvar, Mutex},
    time::Duration,
};

mod additional_dispatch;
mod image_preview;
mod search_cache;
use quark_ui::format_contract::{ArchiveKind, FormatCatalog};
use search_cache::{ActiveState, RetainedSession, SearchLane};

#[derive(Default)]
pub struct DesktopBackend {
    active: Mutex<ActiveState>,
    search_lane: SearchLane,
    open_lane: SearchLane,
    image_lane: SearchLane,
}
fn invalid(message: impl Into<String>) -> UiError {
    UiError::new(ErrorKind::Invalid, message)
}
/// Match the exact lexical shape used by the app before any publication.
/// The output is compared to the admitted request later; don't publish to a
/// different normalized path and then report a false protocol failure.
fn additional_destination_shape(path: &std::path::Path) -> Result<(), UiError> {
    if !path.is_absolute() || std::path::absolute(path).map_err(ioerr)? != path {
        return Err(invalid(
            "Choose an absolute destination without path normalization",
        ));
    }
    Ok(())
}
fn internal(message: impl Into<String>) -> UiError {
    UiError::new(ErrorKind::Internal, message)
}
fn ioerr(e: impl std::fmt::Display) -> UiError {
    UiError::new(ErrorKind::Io, e.to_string())
}
fn app_error(e: quark_app::AppError, control: &OperationControl) -> UiError {
    if control.is_cancelled() {
        UiError::new(ErrorKind::Cancelled, "Operation cancelled")
    } else {
        let source_changed = e.source_failure().is_some();
        ioerr(e).with_source_change(source_changed)
    }
}
struct Stop<'a>(&'a (Mutex<bool>, Condvar));
impl Drop for Stop<'_> {
    fn drop(&mut self) {
        let (done, cv) = self.0;
        *done.lock().unwrap_or_else(|e| e.into_inner()) = true;
        cv.notify_all();
    }
}
fn observed_progress(control: &Control, phase: &str, total: Option<u64>) -> Progress {
    let detail = control.progress_detail().unwrap_or_default();
    Progress {
        phase: phase.into(),
        completed_bytes: control.bytes(),
        total_bytes: total.or(detail.total_bytes),
        files_processed: detail.files_processed,
        files_total: detail.files_total,
        active_members: detail
            .active
            .into_iter()
            .map(|member| quark_ui::MemberProgress {
                name: member.name,
                completed_bytes: member.completed_bytes,
                total_bytes: member.total_bytes,
            })
            .collect(),
    }
}
fn with_control<T>(
    operation: &OperationControl,
    phase: &str,
    total: Option<u64>,
    action: impl FnOnce(&Control) -> quark_app::Result<T>,
) -> Result<T, UiError> {
    operation.check()?;
    let app_control = Control::from_pause_flags(operation.cancel_flag(), operation.pause_signal());
    operation.report(observed_progress(&app_control, phase, total));
    let stopped = (Mutex::new(false), Condvar::new());
    let result = std::thread::scope(|scope| {
        let app_control = &app_control;
        let stopped = &stopped;
        scope.spawn(move || {
            let (done, cv) = stopped;
            let mut guard = done.lock().unwrap_or_else(|e| e.into_inner());
            while !*guard {
                operation.report(observed_progress(app_control, phase, total));
                let (next, _) = cv
                    .wait_timeout(guard, Duration::from_millis(25))
                    .unwrap_or_else(|e| e.into_inner());
                guard = next;
            }
        });
        let guard = Stop(stopped);
        let result = action(app_control);
        drop(guard);
        result
    });
    operation.report(observed_progress(&app_control, phase, total));
    // A successful publication is reported even if cancellation arrived afterward.
    result.map_err(|e| app_error(e, operation))
}
fn to_node(id: FolderId) -> Result<NodeId, UiError> {
    Ok(NodeId(
        u32::try_from(id).map_err(|_| invalid("Unknown folder"))?,
    ))
}
fn entry(session: &Session, id: EntryId) -> Result<&quark_formats::Entry, UiError> {
    session
        .entries()
        .get(usize::try_from(id).map_err(|_| invalid("Unknown entry"))?)
        .filter(|entry| entry.id.0 == id)
        .ok_or_else(|| invalid("Unknown entry"))
}
fn row(session: &Session, id: NodeId, search: bool) -> Result<BrowserRow, UiError> {
    let index = session.index();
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
        Ok(BrowserRow {
            target: RowTarget::Folder(id.0.into()),
            name,
            detail,
            size: None,
            compressed_size: None,
            method: None,
            supported: true,
        })
    } else {
        let e = entry(
            session,
            node.entry_id()
                .ok_or_else(|| internal("Missing archive entry ID"))?,
        )?;

        Ok(BrowserRow {
            target: RowTarget::Entry(e.id.0),
            name,
            detail,
            size: Some(e.uncompressed_size),
            compressed_size: Some(e.compressed_size),
            method: Some(match e.method {
                0 => "Store".into(),
                8 => "Deflate".into(),
                n => format!("Method {n}"),
            }),
            supported: extraction_supported(e),
        })
    }
}
fn check_page(offset: usize, limit: usize, total: usize) -> Result<usize, UiError> {
    if limit == 0 || limit > PAGE_LIMIT || offset > total {
        return Err(invalid("Invalid page bounds"));
    }
    Ok(offset.saturating_add(limit).min(total))
}
fn folder_page(
    session: &Session,
    id: SessionId,
    folder: FolderId,
    offset: usize,
    limit: usize,
    control: &OperationControl,
) -> Result<BrowserPage, UiError> {
    control.check()?;
    let index = session.index();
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
    while let Some(node) = current {
        control.check()?;
        let n = index
            .node(node)
            .ok_or_else(|| internal("Invalid folder ancestry"))?;
        breadcrumbs.push(Crumb {
            folder: node.0.into(),
            label: if node == index.root() {
                "Archive".into()
            } else {
                index
                    .display_name(node)
                    .ok_or_else(|| internal("Missing crumb"))?
                    .to_string()
            },
        });
        current = n.parent();
    }
    breadcrumbs.reverse();
    let rows = children
        .iter()
        .map(|&n| {
            control.check()?;
            row(session, n, false)
        })
        .collect::<Result<_, UiError>>()?;
    Ok(BrowserPage {
        session: id,
        location: Location::Folder(folder),
        breadcrumbs,
        rows,
        offset,
        total,
    })
}
fn search_page(
    session: &Session,
    id: SessionId,
    query: String,
    offset: usize,
    limit: usize,
    control: &OperationControl,
) -> Result<BrowserPage, UiError> {
    let (rows, total) = scan_search(session, &query, offset, limit, control, |_, _| {})?;
    Ok(BrowserPage {
        session: id,
        location: Location::Search(query),
        breadcrumbs: Vec::new(),
        rows,
        offset,
        total,
    })
}

fn scan_search(
    session: &Session,
    query: &str,
    offset: usize,
    limit: usize,
    control: &OperationControl,
    mut observe_match: impl FnMut(usize, NodeId),
) -> Result<(Vec<BrowserRow>, usize), UiError> {
    if query.len() > QUERY_LIMIT || limit == 0 || limit > PAGE_LIMIT {
        return Err(invalid("Invalid search bounds"));
    }
    let mut cursor = 0usize;
    let mut total = 0usize;
    let mut rows = Vec::new();
    loop {
        control.check()?;
        let page = session
            .index()
            .search_page(query, cursor, 8192, PAGE_LIMIT)
            .map_err(ioerr)?;
        for n in page.nodes {
            if total >= offset && rows.len() < limit {
                rows.push(row(session, n, true)?);
            }
            observe_match(total, n);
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
    Ok((rows, total))
}
fn resolve_selection(
    session: &Session,
    selection: Selection,
    control: &OperationControl,
) -> Result<Option<Vec<EntryId>>, UiError> {
    let mut ids = BTreeSet::new();
    match selection {
        Selection::All => return Ok(None),
        Selection::Entries(entries) => {
            for id in entries {
                control.check()?;
                entry(session, id)?;
                ids.insert(id);
            }
        }
        Selection::Targets(targets) => {
            let mut visited = HashSet::new();
            let mut pending = Vec::new();
            for target in targets {
                control.check()?;
                match target {
                    RowTarget::Entry(id) => {
                        entry(session, id)?;
                        ids.insert(id);
                    }
                    RowTarget::Folder(id) => {
                        let node = to_node(id)?;
                        if session.index().node(node).map(|n| n.kind()) != Some(NodeKind::Directory)
                        {
                            return Err(invalid("Unknown folder"));
                        }
                        pending.push(node);
                    }
                }
            }
            while let Some(node_id) = pending.pop() {
                control.check()?;
                if !visited.insert(node_id) {
                    continue;
                }
                let node = session
                    .index()
                    .node(node_id)
                    .ok_or_else(|| internal("Missing indexed node"))?;
                if let Some(id) = node.entry_id() {
                    entry(session, id)?;
                    ids.insert(id);
                }
                if let Some(children) = session.index().children(node_id) {
                    pending.extend_from_slice(children);
                }
            }
        }
    }
    if ids.is_empty() {
        return Err(invalid("Select at least one archive entry"));
    }
    Ok(Some(ids.into_iter().collect()))
}
impl DesktopBackend {
    fn begin_open(&self, control: &OperationControl) -> Result<SessionId, UiError> {
        let mut active = self
            .active
            .lock()
            .map_err(|_| internal("Session state unavailable"))?;
        // A previously accepted Open may have been cancelled while queued on
        // the active lock. Do not invalidate a newer session or search in that case.
        control.check()?;
        active.begin_open()
    }

    fn get_session(&self, id: SessionId) -> Result<(RetainedSession, u64), UiError> {
        let state = self
            .active
            .lock()
            .map_err(|_| internal("Session state unavailable"))?;
        Ok((state.get_any(id)?, state.generation()))
    }
    fn check_additional_current(
        &self,
        id: SessionId,
        generation: u64,
        session: &Arc<quark_app::format_session::FormatSession>,
        control: &OperationControl,
    ) -> Result<(), UiError> {
        control.check()?;
        if self
            .active
            .lock()
            .map_err(|_| internal("Session state unavailable"))?
            .additional_current(id, generation, session)
        {
            Ok(())
        } else {
            Err(UiError::new(
                ErrorKind::Cancelled,
                "Archive session changed",
            ))
        }
    }

    fn get(&self, id: SessionId) -> Result<Arc<Session>, UiError> {
        self.active
            .lock()
            .map_err(|_| internal("Session state unavailable"))?
            .get(id)
    }
}
impl Backend for DesktopBackend {
    fn format_catalog(&self) -> FormatCatalog {
        FormatCatalog {
            additional_enabled: true,
            zstd_enabled: additional_dispatch::additional_available(ArchiveKind::Zstd)
                && additional_dispatch::additional_available(ArchiveKind::TarZstd),
            rar5_read_enabled: cfg!(feature = "experimental-rar5-read")
                && additional_dispatch::additional_available(ArchiveKind::Rar5),
            rar5_store_enabled: cfg!(feature = "experimental-rar5-store")
                && quark_app::format_session::AdditionalCreate::Rar5Store.available(),
            rar5_compressed_enabled: cfg!(feature = "experimental-rar5-compressed")
                && additional_dispatch::additional_available(ArchiveKind::Rar5)
                && quark_app::format_session::AdditionalCreate::Rar5Store.available()
                && quark_app::format_session::AdditionalCreate::Rar5Compressed.available(),
        }
    }

    fn inspect_selected_inputs(
        &self,
        paths: &[std::path::PathBuf],
        control: &OperationControl,
    ) -> Result<Vec<SelectedInputSize>, UiError> {
        control.check()?;
        validate_input_size_paths(paths)?;
        let app_control = Control::from_cancel_flag(control.cancel_flag());
        let mut result = Vec::with_capacity(paths.len());
        for path in paths {
            control.check()?;
            let bytes = quark_app::selected_regular_file_size(path, &app_control)
                .map_err(|error| app_error(error, control))?;
            result.push(SelectedInputSize {
                path: path.clone(),
                bytes,
            });
        }
        control.check()?;
        Ok(result)
    }

    fn execute(&self, request: Request, control: &OperationControl) -> Result<Response, UiError> {
        control.check()?;
        match request {
            Request::Open { path } => {
                let kind = self.format_catalog().open_kind(&path).ok_or_else(|| {
                    UiError::new(
                        ErrorKind::Unsupported,
                        "The requested archive format is unavailable",
                    )
                })?;
                let id = self.begin_open(control)?;
                let _permit = self.open_lane.acquire(control)?;
                control.check()?;
                if kind != ArchiveKind::Zip {
                    let remaining = self
                        .active
                        .lock()
                        .map_err(|_| internal("Session state unavailable"))?
                        .remaining_for_open(id)?;
                    let s = additional_dispatch::open_additional(&path, kind, remaining, control)?;
                    let result = additional_dispatch::additional_opened(&s, id, control)?;
                    let check = Control::from_cancel_flag(control.cancel_flag());
                    s.check_source(&check).map_err(|e| app_error(e, control))?;
                    let mut state = self
                        .active
                        .lock()
                        .map_err(|_| internal("Session state unavailable"))?;
                    control.check()?;
                    state.finish_open_any(id, RetainedSession::Additional(s), 0, 0)?;
                    return Ok(result);
                }
                let s = Arc::new(with_control(control, "Opening archive", None, |c| {
                    Session::open(&path, c)
                })?);
                let root = s.index().root().0.into();
                let page = folder_page(&s, id, root, 0, PAGE_LIMIT, control)?;
                let name = path
                    .file_name()
                    .map(|v| v.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Archive".into());
                // Reuse the existing entry accounting pass for a conservative
                // presentation-only cache row allocation estimate.
                let (unsupported_entries, max_path) =
                    s.entries()
                        .iter()
                        .fold((0usize, 0usize), |(unsupported, max_path), entry| {
                            (
                                unsupported + usize::from(!extraction_supported(entry)),
                                max_path.max(entry.raw_name.len()),
                            )
                        });
                let result = Response::Opened(OpenedArchive {
                    session: id,
                    name,
                    size: Some(s.stored_size()),
                    root,
                    entry_count: s.entries().len(),
                    unsupported_entries,
                    page,
                });
                let check = Control::from_cancel_flag(control.cancel_flag());
                s.check_source(&check).map_err(|e| app_error(e, control))?;
                let mut state = self
                    .active
                    .lock()
                    .map_err(|_| internal("Session state unavailable"))?;
                control.check()?;
                state.finish_open(id, s, max_path, unsupported_entries)?;
                Ok(result)
            }
            Request::Activate { session: id } => {
                let (token, s, unsupported_entries) = {
                    let mut state = self
                        .active
                        .lock()
                        .map_err(|_| internal("Session state unavailable"))?;
                    control.check()?;
                    state.begin_activate(id)?
                };
                let s = match s {
                    RetainedSession::Zip(s) => s,
                    RetainedSession::Additional(s) => {
                        let result = additional_dispatch::additional_opened(&s, id, control)?;
                        let check = Control::from_cancel_flag(control.cancel_flag());
                        s.check_source(&check).map_err(|e| app_error(e, control))?;
                        let mut state = self
                            .active
                            .lock()
                            .map_err(|_| internal("Session state unavailable"))?;
                        control.check()?;
                        state.finish_activate(token, id, RetainedSession::Additional(s))?;
                        return Ok(result);
                    }
                };
                let check = Control::from_cancel_flag(control.cancel_flag());
                s.check_source(&check).map_err(|e| app_error(e, control))?;
                let root = s.index().root().0.into();
                let page = folder_page(&s, id, root, 0, PAGE_LIMIT, control)?;
                s.check_source(&check).map_err(|e| app_error(e, control))?;
                let name = s
                    .source()
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "Archive".into());
                let entry_count = s.entries().len();
                let size = Some(s.stored_size());
                let mut state = self
                    .active
                    .lock()
                    .map_err(|_| internal("Session state unavailable"))?;
                control.check()?;
                state.finish_activate(token, id, RetainedSession::Zip(s))?;
                Ok(Response::Opened(OpenedArchive {
                    session: id,
                    name,
                    size,
                    entry_count,
                    unsupported_entries,
                    root,
                    page,
                }))
            }
            Request::Close { session } => {
                let mut state = self
                    .active
                    .lock()
                    .map_err(|_| internal("Session state unavailable"))?;
                control.check()?;
                state.close(session)?;
                Ok(Response::Closed { session })
            }
            Request::Browse {
                session,
                folder,
                offset,
                limit,
            } => {
                let (s, generation) = {
                    let mut state = self
                        .active
                        .lock()
                        .map_err(|_| internal("Session state unavailable"))?;
                    let s = state.get_any(session)?;
                    control.check()?;
                    state.invalidate_search()?;
                    (s, state.generation())
                };
                match s {
                    RetainedSession::Zip(s) => Ok(Response::Page(folder_page(
                        &s, session, folder, offset, limit, control,
                    )?)),
                    RetainedSession::Additional(s) => {
                        let result = additional_dispatch::additional_folder(
                            &s, session, folder, offset, limit, control,
                        )?;
                        self.check_additional_current(session, generation, &s, control)?;
                        Ok(result)
                    }
                }
            }
            Request::Search {
                session,
                query,
                offset,
                limit,
            } => self.search_session(session, query, offset, limit, control),
            Request::Preview {
                session,
                entry: id,
                limit,
            } => {
                let (handle, generation) = self.get_session(session)?;
                let s = match handle {
                    RetainedSession::Zip(s) => s,
                    RetainedSession::Additional(s) => {
                        let result = additional_dispatch::additional_preview(
                            &s, session, id, limit, control,
                        )?;
                        self.check_additional_current(session, generation, &s, control)?;
                        return Ok(result);
                    }
                };
                let e = entry(&s, id)?;
                let p = with_control(control, "Reading preview", None, |c| {
                    s.preview(id, limit.min(PREVIEW_LIMIT), c)
                })?;
                let truncated = (p.bytes.len() as u64) < e.uncompressed_size;
                Ok(Response::Preview(quark_ui::Preview {
                    session,
                    entry: id,
                    bytes: p.bytes,
                    truncated,
                    crc_verified: p.verified,
                }))
            }
            Request::ImagePreview { session, entry: id } => {
                let _permit = self.image_lane.acquire(control)?;
                let s = self.get(session)?;
                let e = entry(&s, id)?;
                if !image_preview::supported_name(&e.raw_name) {
                    return Err(UiError::new(
                        ErrorKind::Unsupported,
                        "Only static PNG and JPEG image previews are supported",
                    ));
                }
                if e.uncompressed_size == 0
                    || e.uncompressed_size > IMAGE_INPUT_LIMIT as u64
                    || e.compressed_size > IMAGE_INPUT_LIMIT as u64
                {
                    return Err(UiError::new(
                        ErrorKind::Unsupported,
                        "Complete image exceeds the preview byte budget",
                    ));
                }
                let data =
                    with_control(control, "Verifying image", Some(e.uncompressed_size), |c| {
                        s.verified_preview_bytes(id, IMAGE_INPUT_LIMIT, c)
                    })?;
                control.check()?;
                let image = image_preview::decode(session, id, &e.raw_name, &data, control)?;
                let check = Control::from_cancel_flag(control.cancel_flag());
                s.check_source(&check).map_err(|e| app_error(e, control))?;
                control.check()?;
                Ok(Response::ImagePreview(image))
            }
            Request::Verify { session, selection } => {
                let (handle, generation) = self.get_session(session)?;
                let s = match handle {
                    RetainedSession::Zip(s) => s,
                    RetainedSession::Additional(s) => {
                        self.check_additional_current(session, generation, &s, control)?;
                        let result = additional_dispatch::additional_verify(
                            &s, session, selection, control,
                        )?;
                        self.check_additional_current(session, generation, &s, control)?;
                        return Ok(result);
                    }
                };
                let selected = resolve_selection(&s, selection, control)?;
                let ids = selected.as_deref();
                let total = match ids {
                    None => s
                        .entries()
                        .iter()
                        .try_fold(0u64, |a, e| a.checked_add(e.uncompressed_size)),
                    Some(ids) => ids.iter().try_fold(0u64, |a, &id| {
                        a.checked_add(entry(&s, id).ok()?.uncompressed_size)
                    }),
                };
                let (files, bytes) = with_control(control, "Verifying archive", total, |c| {
                    let files = s.verify(ids, c)?;
                    Ok((files, c.bytes()))
                })?;
                Ok(Response::Verified(Verification {
                    session,
                    files,
                    bytes,
                }))
            }
            Request::Extract {
                session,
                selection,
                destination,
                preset,
            } => {
                let (handle, generation) = self.get_session(session)?;
                let s = match handle {
                    RetainedSession::Zip(s) => s,
                    RetainedSession::Additional(s) => {
                        self.check_additional_current(session, generation, &s, control)?;
                        additional_destination_shape(&destination)?;
                        return additional_dispatch::additional_extract(
                            &s,
                            session,
                            selection,
                            &destination,
                            preset,
                            control,
                        );
                    }
                };
                let selected = resolve_selection(&s, selection, control)?;
                let ids = selected.as_deref();
                let total = match ids {
                    None => s
                        .entries()
                        .iter()
                        .try_fold(0u64, |a, e| a.checked_add(e.uncompressed_size)),
                    Some(ids) => ids.iter().try_fold(0u64, |a, &id| {
                        a.checked_add(entry(&s, id).ok()?.uncompressed_size)
                    }),
                };
                let durability = match preset {
                    ExtractionPreset::OsBuffered => ExtractionDurability::OsBuffered,
                    ExtractionPreset::SyncEachFile => ExtractionDurability::SyncEachFile,
                };
                let result = with_control(control, "Extracting", total, |c| {
                    s.extract_to_parent_with_durability(ids, &destination, c, durability)
                })?;
                Ok(Response::Completed(Completed {
                    output: result.destination,
                    entries: result.files + result.directories,
                    bytes: result.bytes,
                    warnings: vec![extraction_durability_notice(result.durability).to_owned()],
                }))
            }
            Request::ExtractFile {
                session,
                entry: id,
                output,
            } => {
                let (handle, generation) = self.get_session(session)?;
                let s = match handle {
                    RetainedSession::Zip(s) => s,
                    RetainedSession::Additional(s) => {
                        self.check_additional_current(session, generation, &s, control)?;
                        additional_destination_shape(&output)?;
                        return additional_dispatch::additional_extract_file(
                            &s, session, id, &output, control,
                        );
                    }
                };
                let total = entry(&s, id)?.uncompressed_size;
                let result = with_control(control, "Extracting file", Some(total), |c| {
                    s.extract_file(id, &output, c)
                })?;
                Ok(Response::Completed(Completed {
                    output: result.destination,
                    entries: 1,
                    bytes: result.bytes,
                    warnings: result.cleanup_warning.into_iter().collect(),
                }))
            }
            Request::CreateAdditional { intent } => {
                if !intent.valid_for(self.format_catalog()) {
                    return Err(invalid("Invalid additional-format creation request"));
                }
                additional_destination_shape(&intent.output)?;
                additional_dispatch::additional_create(intent, control)
            }
            Request::CreateMixed {
                balanced,
                stored,
                output,
            } => {
                if balanced.is_empty() || stored.is_empty() {
                    return Err(invalid("Mixed ZIP creation requires both input groups"));
                }
                let mut methods = vec![MixedInputCompression::Balanced; balanced.len()];
                methods.resize(
                    balanced.len() + stored.len(),
                    MixedInputCompression::StoreAlreadyCompressed,
                );
                let mut inputs = balanced;
                inputs.extend(stored);
                let result = with_control(control, "Creating mixed archive", None, |c| {
                    create_zip_mixed(&inputs, &methods, &output, c)
                })?;
                Ok(Response::Completed(Completed {
                    output: result.destination,
                    entries: result.entries,
                    bytes: result.source_bytes,
                    warnings: result.cleanup_warning.into_iter().collect(),
                }))
            }
            Request::Create {
                inputs,
                output,
                preset,
            } => {
                if preset == CreatePreset::Parallel {
                    let result =
                        with_control(control, "Creating archive in parallel", None, |c| {
                            create_zip_parallel(&inputs, &output, c)
                        })?;
                    return Ok(Response::Completed(Completed {
                        output: result.destination,
                        entries: result.entries,
                        bytes: result.source_bytes,
                        warnings: result.cleanup_warning.into_iter().collect(),
                    }));
                }
                let method = match preset {
                    CreatePreset::Parallel => unreachable!("parallel dispatched separately"),
                    CreatePreset::Standard => WriteMethod::Deflate,
                    CreatePreset::Fast => WriteMethod::DeflateFast,
                    CreatePreset::ExperimentalFast => WriteMethod::DeflateFastExperimental,
                    CreatePreset::Store => WriteMethod::Store,
                };
                let result = with_control(control, "Creating archive", None, |c| {
                    create_zip(&inputs, &output, method, c)
                })?;
                Ok(Response::Completed(Completed {
                    output: result.destination,
                    entries: result.entries,
                    bytes: result.source_bytes,
                    warnings: result.cleanup_warning.into_iter().collect(),
                }))
            }
        }
    }
}
