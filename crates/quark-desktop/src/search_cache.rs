//! Bounded presentation-only cache for one exact query on an immutable Session.
//! No archive reads, file operations, persistent state, or validation shortcuts.
use super::*;
use std::{
    collections::BTreeMap,
    mem::size_of,
    sync::atomic::{AtomicBool, Ordering},
};

const CHECKPOINT_LIMIT: usize = 4096;
const WAIT: Duration = Duration::from_millis(5);
// Modeled retained capacities only: excludes transient opens, jobs, allocator
// overhead and OS resources. At most one extra open is allowed in flight.
const RETAINED_SESSION_BYTES: usize = 768 * 1024 * 1024;

#[derive(Clone)]
pub(super) enum RetainedSession {
    Zip(Arc<Session>),
    Additional(Arc<quark_app::format_session::FormatSession>),
}
impl RetainedSession {
    fn retained_bytes(&self) -> usize {
        match self {
            Self::Zip(s) => s.retained_bytes(),
            Self::Additional(s) => s.retained_bytes(),
        }
    }
    fn same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Zip(a), Self::Zip(b)) => Arc::ptr_eq(a, b),
            (Self::Additional(a), Self::Additional(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}

struct RetainedArchive {
    session: RetainedSession,
    max_path: usize,
    unsupported_entries: usize,
    retained_bytes: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SearchToken {
    session: SessionId,
    request: u64,
    epoch: u64,
}

#[derive(Default)]
pub(super) struct ActiveState {
    archive: Option<(SessionId, RetainedSession)>,
    retained: BTreeMap<SessionId, RetainedArchive>,
    open_generation: u64,
    request_generation: u64,
    query_epoch: u64,
    query: Option<String>,
    max_path: usize,
    cache: Option<CachedQuery>,
}

impl ActiveState {
    pub(super) fn get(&self, id: SessionId) -> Result<Arc<Session>, UiError> {
        match self
            .archive
            .as_ref()
            .filter(|(current, _)| *current == id)
            .map(|(_, s)| s)
        {
            Some(RetainedSession::Zip(session)) => Ok(Arc::clone(session)),
            _ => Err(invalid("Archive session is no longer open")),
        }
    }
    pub(super) fn get_any(&self, id: SessionId) -> Result<RetainedSession, UiError> {
        self.archive
            .as_ref()
            .filter(|(current, _)| *current == id)
            .map(|(_, session)| session.clone())
            .ok_or_else(|| invalid("Archive session is no longer open"))
    }
    pub(super) fn generation(&self) -> u64 {
        self.open_generation
    }
    pub(super) fn additional_current(
        &self,
        id: SessionId,
        generation: u64,
        session: &Arc<quark_app::format_session::FormatSession>,
    ) -> bool {
        self.open_generation == generation && self.archive.as_ref().is_some_and(|(active, handle)| *active == id && matches!(handle, RetainedSession::Additional(current) if Arc::ptr_eq(current, session)))
    }
    pub(super) fn remaining_for_open(&self, id: SessionId) -> Result<usize, UiError> {
        if self.open_generation != id {
            return Err(UiError::new(
                ErrorKind::Cancelled,
                "A newer archive transition started",
            ));
        }
        if self.retained.len() >= OPEN_ARCHIVE_LIMIT {
            return Err(invalid("Close an archive before opening another"));
        }
        let retained = self.retained.values().fold(0usize, |total, archive| {
            total.saturating_add(archive.retained_bytes)
        });
        Ok(RETAINED_SESSION_BYTES.saturating_sub(retained))
    }

    pub(super) fn invalidate_search(&mut self) -> Result<(), UiError> {
        self.cache = None;
        self.query = None;
        self.query_epoch = self
            .query_epoch
            .checked_add(1)
            .ok_or_else(|| internal("Search generation exhausted"))?;
        Ok(())
    }

    fn begin_transition(&mut self) -> Result<u64, UiError> {
        self.invalidate_search()?;
        self.open_generation = self
            .open_generation
            .checked_add(1)
            .ok_or_else(|| internal("Archive session generation exhausted"))?;
        Ok(self.open_generation)
    }

    pub(super) fn begin_open(&mut self) -> Result<SessionId, UiError> {
        if self.retained.len() >= OPEN_ARCHIVE_LIMIT {
            return Err(invalid("Close an archive before opening another"));
        }
        self.begin_transition()
    }

    pub(super) fn finish_open(
        &mut self,
        id: SessionId,
        session: Arc<Session>,
        max_path: usize,
        unsupported_entries: usize,
    ) -> Result<(), UiError> {
        self.finish_open_any(
            id,
            RetainedSession::Zip(session),
            max_path,
            unsupported_entries,
        )
    }
    pub(super) fn finish_open_any(
        &mut self,
        id: SessionId,
        session: RetainedSession,
        max_path: usize,
        unsupported_entries: usize,
    ) -> Result<(), UiError> {
        if self.open_generation != id {
            return Err(UiError::new(
                ErrorKind::Cancelled,
                "A newer archive transition started",
            ));
        }
        let retained_bytes = session.retained_bytes();
        let modeled_total = self
            .retained
            .values()
            .fold(retained_bytes, |bytes, archive| {
                bytes.saturating_add(archive.retained_bytes)
            });
        if self.retained.len() >= OPEN_ARCHIVE_LIMIT || modeled_total > RETAINED_SESSION_BYTES {
            return Err(invalid(
                "Close another archive to fit the retained-session memory budget",
            ));
        }
        self.invalidate_search()?;
        self.retained.insert(
            id,
            RetainedArchive {
                session: session.clone(),
                max_path,
                unsupported_entries,
                retained_bytes,
            },
        );
        self.archive = Some((id, session));
        self.max_path = max_path;
        Ok(())
    }

    pub(super) fn begin_activate(
        &mut self,
        id: SessionId,
    ) -> Result<(u64, RetainedSession, usize), UiError> {
        let unsupported_entries = self
            .retained
            .get(&id)
            .ok_or_else(|| invalid("Archive session is no longer open"))?
            .unsupported_entries;
        let session = self
            .retained
            .get(&id)
            .ok_or_else(|| invalid("Archive session is no longer open"))?
            .session
            .clone();
        Ok((self.begin_transition()?, session, unsupported_entries))
    }

    pub(super) fn finish_activate(
        &mut self,
        token: u64,
        id: SessionId,
        session: RetainedSession,
    ) -> Result<(), UiError> {
        if self.open_generation != token {
            return Err(UiError::new(
                ErrorKind::Cancelled,
                "A newer archive transition started",
            ));
        }
        let retained = self
            .retained
            .get(&id)
            .filter(|entry| entry.session.same(&session))
            .ok_or_else(|| invalid("Archive session is no longer open"))?;
        let max_path = retained.max_path;
        self.invalidate_search()?;
        self.archive = Some((id, session));
        self.max_path = max_path;
        Ok(())
    }

    pub(super) fn close(&mut self, id: SessionId) -> Result<(), UiError> {
        if !self.retained.contains_key(&id) {
            return Err(invalid("Archive session is no longer open"));
        }
        self.begin_transition()?;
        self.retained.remove(&id);
        if self
            .archive
            .as_ref()
            .is_some_and(|(active, _)| *active == id)
        {
            self.archive = None;
            self.max_path = 0;
        }
        Ok(())
    }

    fn register_search(
        &mut self,
        id: SessionId,
        query: &String,
        limit: usize,
        control: &OperationControl,
    ) -> Result<(Arc<Session>, SearchToken), UiError> {
        control.check()?;
        let session = self.get(id)?;
        if query.len() > QUERY_LIMIT || limit == 0 || limit > PAGE_LIMIT {
            return Err(invalid("Invalid search bounds"));
        }
        self.request_generation = self
            .request_generation
            .checked_add(1)
            .ok_or_else(|| internal("Search request generation exhausted"))?;
        let can_cache =
            permitted_capacity(&session, self.max_path, query.capacity(), CHECKPOINT_LIMIT)
                .is_some();
        if self.query.as_deref() != Some(query.as_str()) || !can_cache {
            self.invalidate_search()?;
            // One exact query copy, allocated only if optional cache headroom
            // can be proven. Drop the old query before allocating the new one.
            if can_cache {
                let mut key = String::new();
                if key.try_reserve_exact(query.len()).is_ok() && key.capacity() <= QUERY_LIMIT {
                    key.push_str(query);
                    self.query = Some(key);
                }
            }
        }
        Ok((
            session,
            SearchToken {
                session: id,
                request: self.request_generation,
                epoch: self.query_epoch,
            },
        ))
    }

    fn current(&self, token: SearchToken, session: &Arc<Session>, query: &str) -> bool {
        self.request_generation == token.request
            && self.query_epoch == token.epoch
            && self.query.as_deref() == Some(query)
            && self
                .archive
                .as_ref()
                .is_some_and(|(id, active)| *id == token.session && matches!(active, RetainedSession::Zip(current) if Arc::ptr_eq(current, session)))
    }

    fn take_cache(
        &mut self,
        token: SearchToken,
        session: &Arc<Session>,
        query: &str,
    ) -> Option<(Option<CachedQuery>, usize)> {
        if !self.current(token, session, query) {
            return None;
        }
        let cache = self.cache.take().filter(|cache| cache.valid(token));
        Some((cache, self.max_path))
    }

    fn publish(
        &mut self,
        token: SearchToken,
        session: &Arc<Session>,
        query: &str,
        cache: CachedQuery,
        control: &OperationControl,
    ) -> bool {
        if !control.is_cancelled() && self.current(token, session, query) && cache.valid(token) {
            self.cache = Some(cache);
            true
        } else {
            false
        }
    }
}

/// Sole logical search permit. Physical mutex is never held during a scan or
/// when acquiring active state. Open/Browse/other operations never wait here.
#[derive(Default)]
pub(super) struct SearchLane {
    busy: Mutex<bool>,
    available: Condvar,
}
pub(super) struct SearchPermit<'a>(&'a SearchLane);
impl SearchLane {
    pub(super) fn acquire(&self, control: &OperationControl) -> Result<SearchPermit<'_>, UiError> {
        control.check()?;
        let mut busy = self
            .busy
            .lock()
            .map_err(|_| internal("Search lane unavailable"))?;
        control.check()?;
        while *busy {
            control.check()?;
            busy = self
                .available
                .wait_timeout(busy, WAIT)
                .map_err(|_| internal("Search lane unavailable"))?
                .0;
            control.check()?;
        }
        *busy = true;
        drop(busy);
        let permit = SearchPermit(self);
        control.check()?;
        Ok(permit)
    }
}
impl Drop for SearchPermit<'_> {
    fn drop(&mut self) {
        let mut busy = self.0.busy.lock().unwrap_or_else(|e| e.into_inner());
        *busy = false;
        self.0.available.notify_one();
    }
}

// The Index's existing capacity budget measures retained storage and search
// scratch, not process RSS. Account optional cache/query plus conservatively
// bounded output row storage under that same budget, without changing other
// jobs' existing allocation behavior. The lane serializes Search scratch and
// ensures there is only one cache OR draft, including during invalidation.
fn permitted_capacity(
    session: &Session,
    max_path: usize,
    query_capacity: usize,
    points: usize,
) -> Option<usize> {
    let limits = quark_index::Limits::default();
    if query_capacity > QUERY_LIMIT || points > CHECKPOINT_LIMIT {
        return None;
    }
    let index_scratch = limits
        .max_path_bytes
        .checked_add(QUERY_LIMIT)?
        .checked_mul(32)?
        .checked_add(
            PAGE_LIMIT
                .checked_mul(size_of::<NodeId>())?
                .checked_mul(3)?,
        )?;
    // One row has an escaped basename and full path, potentially temporary
    // conversion strings and growth capacities. Account conservatively for
    // those and the normal bounded result-page vector, including growth.
    let row_scratch = max_path
        .max(16)
        .checked_mul(128)?
        .checked_add(size_of::<BrowserRow>().checked_mul(3)?)?
        .checked_add(128)?
        .checked_mul(PAGE_LIMIT)?;
    let cache_bytes = points
        .checked_mul(size_of::<usize>())?
        .checked_add(QUERY_LIMIT.checked_mul(2)?)?
        .checked_add(size_of::<CachedQuery>())?
        .checked_add(size_of::<AtomicBool>())?
        .checked_add(size_of::<usize>().checked_mul(2)?)?;
    let used = session
        .index()
        .retained_bytes()
        .checked_add(index_scratch)?
        .checked_add(row_scratch)?
        .checked_add(cache_bytes)?;
    (used <= limits.max_memory_bytes).then_some(row_scratch)
}

struct Draft {
    checkpoints: Vec<usize>,
    cap: usize,
    max_rows_bytes: usize,
}
impl Draft {
    fn new(session: &Session, max_path: usize, query_capacity: usize, cap: usize) -> Option<Self> {
        let max_rows_bytes = permitted_capacity(session, max_path, query_capacity, cap)?;
        let mut checkpoints = Vec::new();
        checkpoints.try_reserve_exact(cap).ok()?;
        permitted_capacity(session, max_path, query_capacity, checkpoints.capacity())?;
        Some(Self {
            checkpoints,
            cap,
            max_rows_bytes,
        })
    }
    fn record(&mut self, total: usize, id: NodeId) -> bool {
        if !total.is_multiple_of(PAGE_LIMIT) {
            return true;
        }
        if self.checkpoints.len() == self.cap {
            return false;
        }
        self.checkpoints.push(id.0 as usize);
        true
    }
}
struct CachedQuery {
    session: SessionId,
    epoch: u64,
    total: usize,
    checkpoints: Vec<usize>,
    max_rows_bytes: usize,
    producer_cancelled: Arc<AtomicBool>,
}
impl CachedQuery {
    fn valid(&self, token: SearchToken) -> bool {
        self.session == token.session
            && self.epoch == token.epoch
            && !self.producer_cancelled.load(Ordering::Acquire)
    }
    fn page(
        &self,
        session: &Session,
        query: &str,
        offset: usize,
        limit: usize,
        control: &OperationControl,
    ) -> Result<Vec<BrowserRow>, UiError> {
        control.check()?;
        let end = check_page(offset, limit, self.total)?;
        let mut rows = Vec::new();
        if offset < end {
            let checkpoint = offset / PAGE_LIMIT;
            let mut ordinal = checkpoint * PAGE_LIMIT;
            let mut cursor = *self
                .checkpoints
                .get(checkpoint)
                .ok_or_else(|| internal("Missing search checkpoint"))?;
            while ordinal < end {
                control.check()?;
                let page = session
                    .index()
                    .search_page(query, cursor, 8192, PAGE_LIMIT)
                    .map_err(ioerr)?;
                for node in page.nodes {
                    if ordinal >= offset && ordinal < end {
                        rows.push(row(session, node, true)?);
                    }
                    ordinal = ordinal
                        .checked_add(1)
                        .ok_or_else(|| internal("Search count overflow"))?;
                }
                if ordinal >= end {
                    break;
                }
                match page.next_cursor {
                    Some(next) if next > cursor => cursor = next,
                    _ => return Err(internal("Incomplete search checkpoint")),
                }
            }
        }
        if rows.len() != end - offset || !rows_within_budget(&rows, self.max_rows_bytes) {
            return Err(internal("Incomplete or oversized search checkpoint"));
        }
        control.check()?;
        Ok(rows)
    }
}

fn rows_within_budget(rows: &Vec<BrowserRow>, budget: usize) -> bool {
    let Some(base) = rows.capacity().checked_mul(size_of::<BrowserRow>()) else {
        return false;
    };
    rows.iter()
        .try_fold(base, |used, row| {
            used.checked_add(row.name.capacity())?
                .checked_add(row.detail.capacity())?
                .checked_add(row.method.as_ref().map_or(0, String::capacity))
        })
        .is_some_and(|used| used <= budget)
}

impl DesktopBackend {
    pub(super) fn search_session(
        &self,
        id: SessionId,
        query: String,
        offset: usize,
        limit: usize,
        control: &OperationControl,
    ) -> Result<Response, UiError> {
        let mut state = self
            .active
            .lock()
            .map_err(|_| internal("Session state unavailable"))?;
        if let Some((active, RetainedSession::Additional(session))) = &state.archive {
            if *active != id {
                return Err(invalid("Archive session is no longer open"));
            }
            control.check()?;
            let session = Arc::clone(session);
            let generation = state.generation();
            drop(state);
            let _permit = self.search_lane.acquire(control)?;
            let result = additional_dispatch::additional_search(
                &session, id, query, offset, limit, control,
            )?;
            control.check()?;
            if !self
                .active
                .lock()
                .map_err(|_| internal("Session state unavailable"))?
                .additional_current(id, generation, &session)
            {
                return Err(UiError::new(
                    ErrorKind::Cancelled,
                    "Archive session changed",
                ));
            }
            return Ok(result);
        }
        let (session, token) = state.register_search(id, &query, limit, control)?;
        drop(state);
        self.search_registered(&session, token, query, offset, limit, control)
            .map(Response::Page)
    }

    fn search_registered(
        &self,
        session: &Arc<Session>,
        token: SearchToken,
        query: String,
        offset: usize,
        limit: usize,
        control: &OperationControl,
    ) -> Result<BrowserPage, UiError> {
        let _permit = self.search_lane.acquire(control)?;
        let eligible = if let Ok(mut active) = self.active.lock() {
            control.check()?;
            active.take_cache(token, session, &query)
        } else {
            None
        };
        // A stale direct noncancelled caller still receives the original page
        // from the Session it obtained. It can never consume/publish a cache.
        let Some((cache, max_path)) = eligible else {
            return search_page(session, token.session, query, offset, limit, control);
        };
        if let Some(cache) = cache {
            let warm = cache.page(session, &query, offset, limit, control);
            control.check()?;
            match warm {
                Ok(rows) => {
                    let total = cache.total;
                    if let Ok(mut active) = self.active.lock() {
                        control.check()?;
                        // Reuse the earlier independently completed full
                        // scan, including its original producer cancel flag.
                        // A warm consumer creates no new cache; its late
                        // cancellation is handled by the existing UI job gate.
                        if active.publish(token, session, &query, cache, control) {
                            return Ok(BrowserPage {
                                session: token.session,
                                location: Location::Search(query),
                                breadcrumbs: Vec::new(),
                                rows,
                                offset,
                                total,
                            });
                        }
                    }
                    // A newer request or late producer cancellation prevents
                    // both returning the cache-derived page and republishing it.
                }
                Err(_) => drop(cache),
            }
            return search_page(session, token.session, query, offset, limit, control);
        }
        // No old cache remains before allocating a single optional draft.
        let mut draft = Draft::new(session, max_path, query.capacity(), CHECKPOINT_LIMIT);
        let (rows, total) =
            scan_search(session, &query, offset, limit, control, |ordinal, node| {
                if draft.as_mut().is_some_and(|d| !d.record(ordinal, node)) {
                    draft = None;
                }
            })?;
        if let Some(draft) = draft.filter(|d| rows_within_budget(&rows, d.max_rows_bytes)) {
            let cache = CachedQuery {
                session: token.session,
                epoch: token.epoch,
                total,
                checkpoints: draft.checkpoints,
                max_rows_bytes: draft.max_rows_bytes,
                producer_cancelled: control.cancel_flag(),
            };
            if let Ok(mut active) = self.active.lock() {
                active.publish(token, session, &query, cache, control);
            }
        }
        // A full scan always returns its original result. The existing UI
        // finish gate discards cancelled Browse jobs; a late cancellation
        // independently prevents publication or invalidates the producer flag.
        Ok(BrowserPage {
            session: token.session,
            location: Location::Search(query),
            breadcrumbs: Vec::new(),
            rows,
            offset,
            total,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        fs::File,
        io,
        path::{Path, PathBuf},
        sync::{mpsc, Barrier},
        time::Instant,
    };

    fn fixture(root: &Path) -> PathBuf {
        fixture_count(root, 1025)
    }

    fn fixture_count(root: &Path, count: usize) -> PathBuf {
        let path = root.join("listing.zip");
        let mut writer =
            quark_formats::ArchiveWriter::new(io::BufWriter::new(File::create_new(&path).unwrap()));
        for n in 0..count {
            let name = if n == count - 1 {
                "listing/café.txt".to_owned()
            } else {
                format!("listing/f{n:06}.txt")
            };
            writer
                .add_entry(&name, WriteMethod::Store, &mut io::empty(), &|_| true)
                .unwrap();
        }
        writer
            .finish()
            .unwrap()
            .into_inner()
            .unwrap()
            .sync_all()
            .unwrap();
        path
    }
    fn open(backend: &DesktopBackend, path: &Path) -> OpenedArchive {
        let Response::Opened(opened) = backend
            .execute(
                Request::Open { path: path.into() },
                &OperationControl::default(),
            )
            .unwrap()
        else {
            panic!("Expected opened archive")
        };
        opened
    }
    fn request(
        backend: &DesktopBackend,
        id: SessionId,
        query: &str,
        offset: usize,
        limit: usize,
        control: &OperationControl,
    ) -> Result<BrowserPage, UiError> {
        let Response::Page(page) = backend.execute(
            Request::Search {
                session: id,
                query: query.into(),
                offset,
                limit,
            },
            control,
        )?
        else {
            panic!("Expected page")
        };
        Ok(page)
    }
    fn reference(
        session: &Session,
        id: SessionId,
        query: &str,
        offset: usize,
        limit: usize,
        control: &OperationControl,
    ) -> Result<BrowserPage, UiError> {
        search_page(session, id, query.into(), offset, limit, control)
    }
    fn register(
        backend: &DesktopBackend,
        id: SessionId,
        query: &str,
        control: &OperationControl,
    ) -> (Arc<Session>, SearchToken) {
        backend
            .active
            .lock()
            .unwrap()
            .register_search(id, &query.to_owned(), PAGE_LIMIT, control)
            .unwrap()
    }
    fn cache_producer(backend: &DesktopBackend) -> Option<Arc<AtomicBool>> {
        backend
            .active
            .lock()
            .unwrap()
            .cache
            .as_ref()
            .map(|cache| Arc::clone(&cache.producer_cancelled))
    }

    #[test]
    fn ordinary_cached_pages_match_and_late_cancel_rebuilds() {
        let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let path = fixture(tmp.path());
        let backend = DesktopBackend::default();
        let opened = open(&backend, &path);
        let session = backend.get(opened.session).unwrap();
        let first = OperationControl::default();
        let query = "listing/";
        let initial = request(&backend, opened.session, query, 0, PAGE_LIMIT, &first).unwrap();
        assert_eq!(
            initial,
            reference(&session, opened.session, query, 0, PAGE_LIMIT, &first).unwrap()
        );
        let producer = cache_producer(&backend).unwrap();
        assert!(Arc::ptr_eq(&producer, &first.cancel_flag()));
        let current = OperationControl::default();
        for (offset, limit) in [
            (PAGE_LIMIT, PAGE_LIMIT),
            (PAGE_LIMIT + 13, 7),
            (1024, PAGE_LIMIT),
            (1025, PAGE_LIMIT),
        ] {
            assert_eq!(
                request(&backend, opened.session, query, offset, limit, &current).unwrap(),
                reference(&session, opened.session, query, offset, limit, &current).unwrap()
            );
            assert!(Arc::ptr_eq(&cache_producer(&backend).unwrap(), &producer));
        }
        // A warm consumer creates no cache: its later cancellation cannot
        // replace the independent earlier producer's flag or results.
        let consumer = OperationControl::default();
        request(
            &backend,
            opened.session,
            query,
            PAGE_LIMIT,
            PAGE_LIMIT,
            &consumer,
        )
        .unwrap();
        consumer.cancel();
        assert_eq!(
            request(
                &backend,
                opened.session,
                query,
                PAGE_LIMIT,
                PAGE_LIMIT,
                &current
            )
            .unwrap(),
            reference(
                &session,
                opened.session,
                query,
                PAGE_LIMIT,
                PAGE_LIMIT,
                &current
            )
            .unwrap()
        );
        assert!(Arc::ptr_eq(&cache_producer(&backend).unwrap(), &producer));
        // Late producer cancellation after publication and before the UI finishes.
        first.cancel();
        assert_eq!(
            request(
                &backend,
                opened.session,
                query,
                PAGE_LIMIT,
                PAGE_LIMIT,
                &current
            )
            .unwrap(),
            reference(
                &session,
                opened.session,
                query,
                PAGE_LIMIT,
                PAGE_LIMIT,
                &current
            )
            .unwrap()
        );
        assert!(Arc::ptr_eq(
            &cache_producer(&backend).unwrap(),
            &current.cancel_flag()
        ));
        // Missing checkpoint fallback retains the original successful page.
        backend
            .active
            .lock()
            .unwrap()
            .cache
            .as_mut()
            .unwrap()
            .checkpoints
            .clear();
        assert_eq!(
            request(
                &backend,
                opened.session,
                query,
                PAGE_LIMIT,
                PAGE_LIMIT,
                &current
            )
            .unwrap(),
            reference(
                &session,
                opened.session,
                query,
                PAGE_LIMIT,
                PAGE_LIMIT,
                &current
            )
            .unwrap()
        );
        assert!(cache_producer(&backend).is_none());
        // Ordinary invalid bounds retain the original error.
        assert_eq!(
            request(&backend, opened.session, query, 1026, PAGE_LIMIT, &current).unwrap_err(),
            reference(&session, opened.session, query, 1026, PAGE_LIMIT, &current).unwrap_err()
        );
        for query in ["CAFÉ", "absent"] {
            for _ in 0..2 {
                assert_eq!(
                    request(&backend, opened.session, query, 0, PAGE_LIMIT, &current).unwrap(),
                    reference(&session, opened.session, query, 0, PAGE_LIMIT, &current).unwrap()
                );
            }
        }
    }

    #[test]
    fn stale_registered_queries_and_open_or_browse_invalidation_cannot_publish() {
        let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let path = fixture(tmp.path());
        let backend = DesktopBackend::default();
        let opened = open(&backend, &path);
        let control_a = OperationControl::default();
        let control_b = OperationControl::default();
        let (a, token_a) = register(&backend, opened.session, "listing/", &control_a);
        // Register a newer query before the earlier caller obtains the lane.
        let (b, token_b) = register(&backend, opened.session, "CAFÉ", &control_b);
        assert_ne!(token_a.epoch, token_b.epoch);
        let stale = backend
            .search_registered(
                &a,
                token_a,
                "listing/".into(),
                PAGE_LIMIT,
                PAGE_LIMIT,
                &control_a,
            )
            .unwrap();
        assert_eq!(
            stale,
            reference(
                &a,
                opened.session,
                "listing/",
                PAGE_LIMIT,
                PAGE_LIMIT,
                &control_a
            )
            .unwrap()
        );
        assert!(cache_producer(&backend).is_none());
        assert_eq!(
            backend
                .search_registered(&b, token_b, "CAFÉ".into(), 0, PAGE_LIMIT, &control_b)
                .unwrap(),
            reference(&b, opened.session, "CAFÉ", 0, PAGE_LIMIT, &control_b).unwrap()
        );
        assert!(Arc::ptr_eq(
            &cache_producer(&backend).unwrap(),
            &control_b.cancel_flag()
        ));
        // Overlapping pages for the same query share epoch, but older request
        // tokens cannot consume or publish a cache after a newer registration.
        let (older, older_token) = register(&backend, opened.session, "CAFÉ", &control_a);
        let (newer, newer_token) = register(&backend, opened.session, "CAFÉ", &control_b);
        assert_eq!(older_token.epoch, newer_token.epoch);
        assert!(older_token.request < newer_token.request);
        assert_eq!(
            backend
                .search_registered(&older, older_token, "CAFÉ".into(), 0, 1, &control_a)
                .unwrap(),
            reference(&older, opened.session, "CAFÉ", 0, 1, &control_a).unwrap()
        );
        assert_eq!(
            backend
                .search_registered(&newer, newer_token, "CAFÉ".into(), 0, 1, &control_b)
                .unwrap(),
            reference(&newer, opened.session, "CAFÉ", 0, 1, &control_b).unwrap()
        );
        // Simulate a completed ordinary draft before Browse invalidates it.
        let (session, token) = register(&backend, opened.session, "listing/", &control_a);
        let mut draft = Draft::new(&session, 32, 32, CHECKPOINT_LIMIT).unwrap();
        let (_, total) = scan_search(
            &session,
            "listing/",
            0,
            PAGE_LIMIT,
            &control_a,
            |ordinal, node| {
                assert!(draft.record(ordinal, node));
            },
        )
        .unwrap();
        backend
            .execute(
                Request::Browse {
                    session: opened.session,
                    folder: opened.root,
                    offset: 0,
                    limit: PAGE_LIMIT,
                },
                &control_b,
            )
            .unwrap();
        let late = CachedQuery {
            session: token.session,
            epoch: token.epoch,
            total,
            checkpoints: draft.checkpoints,
            max_rows_bytes: draft.max_rows_bytes,
            producer_cancelled: control_a.cancel_flag(),
        };
        assert!(!backend
            .active
            .lock()
            .unwrap()
            .publish(token, &session, "listing/", late, &control_a));
        assert!(cache_producer(&backend).is_none());
        // The original active archive remains usable after a failed Open, but
        // its old query/cache is invalidated immediately when that Open starts.
        request(
            &backend,
            opened.session,
            "listing/",
            0,
            PAGE_LIMIT,
            &control_b,
        )
        .unwrap();
        assert!(cache_producer(&backend).is_some());
        assert!(backend
            .execute(
                Request::Open {
                    path: tmp.path().join("missing.zip")
                },
                &control_b
            )
            .is_err());
        assert!(cache_producer(&backend).is_none());
        assert_eq!(
            request(
                &backend,
                opened.session,
                "listing/",
                0,
                PAGE_LIMIT,
                &control_b
            )
            .unwrap(),
            reference(
                &session,
                opened.session,
                "listing/",
                0,
                PAGE_LIMIT,
                &control_b
            )
            .unwrap()
        );
        let (old, old_token) = register(&backend, opened.session, "listing/", &control_a);
        let reopened = open(&backend, &path);
        assert_ne!(reopened.session, opened.session);
        assert!(cache_producer(&backend).is_none());
        // A caller which had already acquired the old session keeps its
        // original immutable page semantics, without publishing a stale cache.
        assert_eq!(
            backend
                .search_registered(
                    &old,
                    old_token,
                    "listing/".into(),
                    0,
                    PAGE_LIMIT,
                    &control_a
                )
                .unwrap(),
            reference(&old, opened.session, "listing/", 0, PAGE_LIMIT, &control_a).unwrap()
        );
        assert!(cache_producer(&backend).is_none());
    }

    #[test]
    fn retained_memory_budget_refuses_without_eviction() {
        let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let backend = DesktopBackend::default();
        let path = fixture(tmp.path());
        let opened = open(&backend, &path);
        let old = {
            let mut state = backend.active.lock().unwrap();
            let retained = state.retained.get_mut(&opened.session).unwrap();
            let old = retained.retained_bytes;
            retained.retained_bytes = RETAINED_SESSION_BYTES;
            old
        };
        // Exercise the aggregate budget boundary without allocating a huge
        // fixture. No existing tab is evicted when the next open would exceed it.
        let control = OperationControl::default();
        assert!(backend
            .execute(Request::Open { path: path.clone() }, &control)
            .is_err());
        {
            let mut state = backend.active.lock().unwrap();
            assert_eq!(state.retained.len(), 1);
            assert!(state.get(opened.session).is_ok());
            state
                .retained
                .get_mut(&opened.session)
                .unwrap()
                .retained_bytes = old;
        }
        assert!(matches!(
            backend.execute(Request::Open { path }, &control).unwrap(),
            Response::Opened(_)
        ));
    }

    #[test]
    fn cancelled_queued_open_cannot_invalidate_newer_active_state() {
        let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let backend = DesktopBackend::default();
        let opened = open(&backend, &fixture(tmp.path()));
        let producer = OperationControl::default();
        request(
            &backend,
            opened.session,
            "listing/",
            0,
            PAGE_LIMIT,
            &producer,
        )
        .unwrap();
        let held = backend.active.lock().unwrap();
        let previous = (
            held.open_generation,
            held.query_epoch,
            held.request_generation,
        );
        let session = held.get(opened.session).unwrap();
        let producer_flag = Arc::clone(&held.cache.as_ref().unwrap().producer_cancelled);
        let earlier = OperationControl::default();
        let before_lock = Barrier::new(2);
        std::thread::scope(|scope| {
            let backend = &backend;
            let earlier = &earlier;
            let before_lock = &before_lock;
            let queued = scope.spawn(move || {
                // Simulate execute's initial check having already succeeded
                // before this Open queued on a held active mutex.
                earlier.check().unwrap();
                before_lock.wait();
                backend.begin_open(earlier)
            });
            before_lock.wait();
            earlier.cancel();
            drop(held);
            assert!(matches!(
                queued.join().unwrap(),
                Err(UiError {
                    kind: ErrorKind::Cancelled,
                    ..
                })
            ));
        });
        let active = backend.active.lock().unwrap();
        assert_eq!(
            (
                active.open_generation,
                active.query_epoch,
                active.request_generation
            ),
            previous
        );
        assert_eq!(active.query.as_deref(), Some("listing/"));
        assert!(Arc::ptr_eq(&active.get(opened.session).unwrap(), &session));
        assert!(Arc::ptr_eq(
            &active.cache.as_ref().unwrap().producer_cancelled,
            &producer_flag
        ));
    }

    #[test]
    fn cancelled_waiter_releases_lane_and_preserves_ordinary_error_order() {
        let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let backend = DesktopBackend::default();
        let opened = open(&backend, &fixture(tmp.path()));
        let control = OperationControl::default();
        let hold = backend.search_lane.acquire(&control).unwrap();
        let before = backend.active.lock().unwrap().request_generation;
        let queued = OperationControl::default();
        let barrier = Barrier::new(2);
        let (send, recv) = mpsc::channel();
        std::thread::scope(|scope| {
            let backend = &backend;
            let queued = &queued;
            let barrier = &barrier;
            scope.spawn(move || {
                barrier.wait();
                let result = request(backend, opened.session, "listing/", 0, PAGE_LIMIT, queued);
                send.send(result).unwrap();
            });
            barrier.wait();
            let start = Instant::now();
            while backend.active.lock().unwrap().request_generation == before
                && start.elapsed() < Duration::from_secs(2)
            {
                std::thread::sleep(Duration::from_millis(1));
            }
            let registered = backend.active.lock().unwrap().request_generation > before;
            queued.cancel();
            let result = recv.recv_timeout(Duration::from_secs(2));
            drop(hold); // Release even on assertion failure; no stuck test lane.
            assert!(registered);
            assert!(matches!(
                result.unwrap(),
                Err(UiError {
                    kind: ErrorKind::Cancelled,
                    ..
                })
            ));
        });
        assert!(cache_producer(&backend).is_none());
        let before = backend.active.lock().unwrap().request_generation;
        assert!(matches!(
            request(&backend, opened.session, "listing/", 0, 0, &queued),
            Err(UiError {
                kind: ErrorKind::Cancelled,
                ..
            })
        ));
        assert_eq!(backend.active.lock().unwrap().request_generation, before);
        assert_eq!(
            request(&backend, opened.session, "listing/", 0, 0, &control).unwrap_err(),
            invalid("Invalid search bounds")
        );
        assert!(request(
            &backend,
            opened.session,
            "listing/",
            0,
            PAGE_LIMIT,
            &control
        )
        .is_ok());
    }

    #[test]
    #[ignore = "actual backend warm query timing, not a one-shot or GUI frame benchmark"]
    fn actual_backend_warm_search_benchmark() {
        let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let backend = DesktopBackend::default();
        let opened = open(&backend, &fixture_count(tmp.path(), 200_000));
        let session = backend.get(opened.session).unwrap();
        let control = OperationControl::default();
        assert_eq!(session.entries().len(), 200_000);
        eprintln!(
            "entries={},index_retained_bytes={}",
            session.entries().len(),
            session.index().retained_bytes()
        );
        println!("round,operation,page,baseline_ms,actual_backend_ms");
        for round in 0..12 {
            // Reset state outside timing, just as opening a fresh search view does.
            backend
                .execute(
                    Request::Browse {
                        session: opened.session,
                        folder: opened.root,
                        offset: 0,
                        limit: PAGE_LIMIT,
                    },
                    &control,
                )
                .unwrap();
            assert!(cache_producer(&backend).is_none());
            for page in 0..12 {
                let (query, offset, operation, page_number) = if page < 10 {
                    (
                        "listing/",
                        page * PAGE_LIMIT,
                        if page == 0 { "first" } else { "warm" },
                        page + 1,
                    )
                } else {
                    (
                        "café.txt",
                        0,
                        if page == 10 {
                            "sparse-first"
                        } else {
                            "sparse-repeat"
                        },
                        page - 9,
                    )
                };
                let baseline = || {
                    let start = Instant::now();
                    let result = reference(
                        &session,
                        opened.session,
                        query,
                        offset,
                        PAGE_LIMIT,
                        &control,
                    )
                    .unwrap();
                    (result, start.elapsed())
                };
                let cached = || {
                    let start = Instant::now();
                    let result = request(
                        &backend,
                        opened.session,
                        query,
                        offset,
                        PAGE_LIMIT,
                        &control,
                    )
                    .unwrap();
                    (result, start.elapsed())
                };
                let ((expected, base_time), (actual, cache_time)) = if (round + page) % 2 == 0 {
                    (baseline(), cached())
                } else {
                    let c = cached();
                    (baseline(), c)
                };
                assert_eq!(actual, expected);
                assert_eq!(actual.total, if page < 10 { 200_000 } else { 1 });
                let active = backend.active.lock().unwrap();
                let cache = active
                    .cache
                    .as_ref()
                    .expect("ordinary fixture admitted cached query");
                assert_eq!(cache.total, actual.total);
                assert!(rows_within_budget(&actual.rows, cache.max_rows_bytes));
                if round == 0 && page == 0 {
                    eprintln!("checkpoint_count={},checkpoint_capacity_bytes={},query_capacity_bytes={},row_budget_bytes={},row_capacity_bytes={}", cache.checkpoints.len(), cache.checkpoints.capacity() * size_of::<usize>(), active.query.as_ref().unwrap().capacity(), cache.max_rows_bytes,
                        actual.rows.capacity() * size_of::<BrowserRow>() + actual.rows.iter().map(|row| row.name.capacity() + row.detail.capacity() + row.method.as_ref().map_or(0, String::capacity)).sum::<usize>());
                }
                println!(
                    "{round},{operation},{page_number},{:.6},{:.6}",
                    base_time.as_secs_f64() * 1000.,
                    cache_time.as_secs_f64() * 1000.
                );
            }
        }
        // Observe normal cancellation latency with a queued search while an
        // ordinary test-owned permit intentionally remains held. No production
        // hook or system setting. Registration proves the queued caller used
        // actual backend state before cancellation; timings include scheduling.
        println!("cancel_round,queued_cancel_ms");
        for round in 0..12 {
            let hold = backend.search_lane.acquire(&control).unwrap();
            let before = backend.active.lock().unwrap().request_generation;
            let queued = OperationControl::default();
            let barrier = Barrier::new(2);
            let (send, recv) = mpsc::channel();
            let elapsed = std::thread::scope(|scope| {
                let backend = &backend;
                let queued = &queued;
                let barrier = &barrier;
                scope.spawn(move || {
                    barrier.wait();
                    send.send(request(
                        backend,
                        opened.session,
                        "listing/",
                        0,
                        PAGE_LIMIT,
                        queued,
                    ))
                    .unwrap();
                });
                barrier.wait();
                let start = Instant::now();
                while backend.active.lock().unwrap().request_generation == before
                    && start.elapsed() < Duration::from_secs(2)
                {
                    std::thread::sleep(Duration::from_millis(1));
                }
                let registered = backend.active.lock().unwrap().request_generation > before;
                let start = Instant::now();
                queued.cancel();
                let result = recv.recv_timeout(Duration::from_secs(2));
                let elapsed = start.elapsed();
                drop(hold);
                assert!(registered);
                assert!(matches!(
                    result.unwrap(),
                    Err(UiError {
                        kind: ErrorKind::Cancelled,
                        ..
                    })
                ));
                elapsed
            });
            println!("{round},{:.6}", elapsed.as_secs_f64() * 1000.);
        }
    }

    #[test]
    fn optional_capacity_and_headroom_fallback_leave_the_full_scan_unchanged() {
        let tmp = tempfile::tempdir_in(std::env::temp_dir().canonicalize().unwrap()).unwrap();
        let session = Session::open(&fixture(tmp.path()), &Control::default()).unwrap();
        let control = OperationControl::default();
        let query = "listing/";
        assert!(Draft::new(
            &session,
            quark_index::Limits::default().max_path_bytes,
            query.len(),
            CHECKPOINT_LIMIT
        )
        .is_none());
        let mut draft = Draft::new(&session, 32, query.len(), 1);
        let (rows, total) = scan_search(
            &session,
            query,
            PAGE_LIMIT,
            PAGE_LIMIT,
            &control,
            |ordinal, node| {
                if draft.as_mut().is_some_and(|d| !d.record(ordinal, node)) {
                    draft = None;
                }
            },
        )
        .unwrap();
        let original = reference(&session, 1, query, PAGE_LIMIT, PAGE_LIMIT, &control).unwrap();
        assert!(draft.is_none());
        assert_eq!((rows, total), (original.rows, original.total));
    }
}
