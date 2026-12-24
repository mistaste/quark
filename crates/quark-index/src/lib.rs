//! Bounded archive tree. This is a presentation/index structure, not an
//! extraction path validator: never turn a displayed name into a disk path.
#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::collections::hash_map::RandomState;
use std::hash::BuildHasher;
use std::mem::size_of;

const EMPTY: u32 = u32::MAX;
const INITIAL_TABLE: usize = 16;
const MAX_QUERY_BYTES: usize = 4096;
const MAX_SEARCH_RESULTS: usize = 100_000;

/// Capacity budget includes vector storage and lookup-table storage, including
/// old plus new capacity when a vector/table grows. The allocator's internal
/// metadata and OS heap bookkeeping are not measured.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub max_entries: usize,
    pub max_nodes: usize,
    pub max_depth: usize,
    pub max_path_bytes: usize,
    pub max_memory_bytes: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: 500_000,
            max_nodes: 1_000_000,
            max_depth: 256,
            max_path_bytes: 65_535,
            max_memory_bytes: 256 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IndexError {
    Limit(&'static str),
    DuplicateEntryId(u64),
    Allocation,
    InvalidNode,
}

impl std::fmt::Display for IndexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Limit(what) => write!(f, "index limit exceeded: {what}"),
            Self::DuplicateEntryId(id) => write!(f, "duplicate archive entry ID: {id}"),
            Self::Allocation => f.write_str("index allocation failed"),
            Self::InvalidNode => f.write_str("invalid node ID"),
        }
    }
}
impl std::error::Error for IndexError {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NodeId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Directory,
    File,
}

#[derive(Clone, Copy, Debug)]
struct Span {
    start: u32,
    len: u32,
}

impl Span {
    fn bytes(self, arena: &[u8]) -> &[u8] {
        &arena[self.start as usize..(self.start as usize + self.len as usize)]
    }
}

#[derive(Debug, Clone)]
pub struct Node {
    parent: Option<NodeId>,
    name: Span,
    raw_path: Option<Span>,
    kind: NodeKind,
    entry_id: Option<u64>,
    first: u32,
    count: u32,
}

impl Node {
    pub fn parent(&self) -> Option<NodeId> {
        self.parent
    }

    pub fn kind(&self) -> NodeKind {
        self.kind
    }

    /// None means the directory is implied by paths, not present in the
    /// central directory. Explicit directory records retain their IDs.
    pub fn entry_id(&self) -> Option<u64> {
        self.entry_id
    }

    fn directory_key<'a>(&self, arena: &'a [u8]) -> &'a [u8] {
        let raw = self.raw_path.expect("directory lookup key").bytes(arena);
        if self.entry_id.is_some() && raw.ends_with(b"/") {
            &raw[..raw.len() - 1]
        } else {
            raw
        }
    }
    pub fn child_count(&self) -> usize {
        self.count as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortOrder {
    NameAscending,
    NameDescending,
    ArchiveOrder,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SearchResult {
    pub nodes: Vec<NodeId>,
    /// At least one other matching result was observed (not an estimate).
    pub truncated: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub struct SearchPage {
    pub nodes: Vec<NodeId>,
    /// Pass this cursor to the next call, or None after scanning all nodes.
    pub next_cursor: Option<usize>,
}

pub struct Index {
    nodes: Vec<Node>,
    arena: Vec<u8>,
    children: Vec<NodeId>,
    entry_table: Vec<u32>,
    sequential_entry_ids: bool,
    hashes: RandomState,
    entries: usize,
    max_memory: usize,
}

impl std::fmt::Debug for Index {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Index")
            .field("nodes", &self.nodes.len())
            .field("entries", &self.entries)
            .field("retained_bytes", &self.retained_bytes())
            .finish_non_exhaustive()
    }
}

fn size_bytes<T>(v: &Vec<T>) -> usize {
    v.capacity().saturating_mul(size_of::<T>())
}

fn sum(a: usize, b: usize) -> Result<usize, IndexError> {
    a.checked_add(b).ok_or(IndexError::Limit("memory"))
}

fn check_memory(used: usize, extra: usize, max: usize) -> Result<(), IndexError> {
    if sum(used, extra)? > max {
        return Err(IndexError::Limit("memory"));
    }
    Ok(())
}

fn reserve<T>(
    v: &mut Vec<T>,
    additional: usize,
    used: usize,
    max: usize,
) -> Result<(), IndexError> {
    let needed = sum(v.len(), additional)?;
    if needed <= v.capacity() {
        return Ok(());
    }
    let new_cap = needed
        .checked_next_power_of_two()
        .ok_or(IndexError::Limit("memory"))?;
    let new_bytes = new_cap
        .checked_mul(size_of::<T>())
        .ok_or(IndexError::Limit("memory"))?;
    check_memory(used, new_bytes, max)?;
    let old_bytes = size_bytes(v);
    v.try_reserve_exact(new_cap - v.len())
        .map_err(|_| IndexError::Allocation)?;
    check_memory(used.saturating_sub(old_bytes), size_bytes(v), max)
}

fn allocate_table(size: usize, used: usize, max: usize) -> Result<Vec<u32>, IndexError> {
    check_memory(
        used,
        size.checked_mul(size_of::<u32>())
            .ok_or(IndexError::Limit("memory"))?,
        max,
    )?;
    let mut table = Vec::new();
    table
        .try_reserve_exact(size)
        .map_err(|_| IndexError::Allocation)?;
    check_memory(used, size_bytes(&table), max)?;
    table.resize(size, EMPTY);
    Ok(table)
}

fn position(
    table: &[u32],
    hash: u64,
    mut matches: impl FnMut(NodeId) -> bool,
) -> (usize, Option<NodeId>) {
    debug_assert!(!table.is_empty() && table.len().is_power_of_two());
    let mask = table.len() - 1;
    let mut i = hash as usize & mask;
    // Load is capped below 75%, ensuring an empty slot.
    loop {
        let stored = table[i];
        if stored == EMPTY {
            return (i, None);
        }
        let id = NodeId(stored);
        if matches(id) {
            return (i, Some(id));
        }
        i = (i + 1) & mask;
    }
}

fn needs_growth(table: &[u32], count: usize) -> bool {
    table.is_empty() || count >= table.len() - table.len() / 4
}

fn new_table_len(table: &[u32]) -> Result<usize, IndexError> {
    if table.is_empty() {
        Ok(INITIAL_TABLE)
    } else {
        table
            .len()
            .checked_mul(2)
            .ok_or(IndexError::Limit("memory"))
    }
}

impl Index {
    pub fn build<'a>(
        entries: impl IntoIterator<Item = (u64, &'a [u8], bool)>,
        limits: Limits,
    ) -> Result<Self, IndexError> {
        let mut b = IndexBuilder::new(limits)?;
        for (id, raw, is_dir) in entries {
            b.push(id, raw, is_dir)?;
        }
        b.finish()
    }

    pub fn root(&self) -> NodeId {
        NodeId(0)
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.0 as usize)
    }

    pub fn node_count(&self) -> usize {
        self.nodes.len()
    }

    pub fn entry_count(&self) -> usize {
        self.entries
    }

    pub fn retained_bytes(&self) -> usize {
        size_bytes(&self.nodes)
            .saturating_add(size_bytes(&self.arena))
            .saturating_add(size_bytes(&self.children))
            .saturating_add(size_bytes(&self.entry_table))
    }

    pub fn node_for_entry(&self, entry_id: u64) -> Option<NodeId> {
        if self.sequential_entry_ids {
            let node = NodeId(*self.entry_table.get(usize::try_from(entry_id).ok()?)?);
            return self
                .node(node)
                .filter(|n| n.entry_id == Some(entry_id))
                .map(|_| node);
        }
        if self.entry_table.is_empty() {
            return None;
        }
        position(&self.entry_table, self.hashes.hash_one(entry_id), |id| {
            self.nodes[id.0 as usize].entry_id == Some(entry_id)
        })
        .1
    }

    /// Original component bytes. They may not be valid UTF-8, and they may
    /// contain unsafe filesystem names. Never use this for extraction.
    pub fn raw_name(&self, id: NodeId) -> Option<&[u8]> {
        self.node(id).map(|n| n.name.bytes(&self.arena))
    }

    /// Exact source bytes, including trailing slash for explicit directories.
    /// Synthetic directories have no record and therefore no raw_path.
    pub fn raw_path(&self, id: NodeId) -> Option<&[u8]> {
        let node = self.node(id)?;
        node.entry_id?;
        node.raw_path.map(|s| s.bytes(&self.arena))
    }

    pub fn display_name(&self, id: NodeId) -> Option<Cow<'_, str>> {
        self.raw_name(id).map(display_bytes)
    }

    /// Borrowed children, available without allocation; IDs are stable for a
    /// fixed input order. Records with equal names remain separate children.
    pub fn children(&self, id: NodeId) -> Option<&[NodeId]> {
        let n = self.node(id)?;
        let first = n.first as usize;
        Some(&self.children[first..first + n.count as usize])
    }

    fn compare_children(&self, a: &NodeId, b: &NodeId, sort: SortOrder) -> std::cmp::Ordering {
        let an = &self.nodes[a.0 as usize];
        let bn = &self.nodes[b.0 as usize];
        let by_kind = (an.kind == NodeKind::File).cmp(&(bn.kind == NodeKind::File));
        let by_name = an.name.bytes(&self.arena).cmp(bn.name.bytes(&self.arena));
        let by_name = if sort == SortOrder::NameDescending {
            by_name.reverse()
        } else {
            by_name
        };
        by_kind.then(by_name).then(a.cmp(b))
    }

    fn copy_children(&self, id: NodeId) -> Result<Vec<NodeId>, IndexError> {
        let children = self.children(id).ok_or(IndexError::InvalidNode)?;
        let mut out = Vec::new();
        reserve(
            &mut out,
            children.len(),
            self.retained_bytes(),
            self.max_memory,
        )?;
        out.extend_from_slice(children);
        Ok(out)
    }

    /// Sort only the visible folder. Directory-first, then original byte
    /// lexicographic order and NodeId tie-break. Not locale collation.
    pub fn sorted_children(&self, id: NodeId, sort: SortOrder) -> Result<Vec<NodeId>, IndexError> {
        let mut out = self.copy_children(id)?;
        if sort != SortOrder::ArchiveOrder {
            out.sort_unstable_by(|a, b| self.compare_children(a, b, sort));
        }
        Ok(out)
    }

    /// Return the same range as slicing `sorted_children`, but order only the
    /// requested rows. Uses the same temporary allocation budget as full sorting.
    pub fn sorted_children_range(
        &self,
        id: NodeId,
        sort: SortOrder,
        range: std::ops::Range<usize>,
    ) -> Result<Vec<NodeId>, IndexError> {
        let mut out = self.copy_children(id)?;
        let start = range.start;
        let end = range.end;
        if start > end || end > out.len() {
            return Err(IndexError::Limit("page bounds"));
        }
        if sort != SortOrder::ArchiveOrder && start < end {
            let compare = |a: &NodeId, b: &NodeId| self.compare_children(a, b, sort);
            if end - start >= out.len() / 2 {
                out.sort_unstable_by(compare);
            } else {
                if end < out.len() {
                    out.select_nth_unstable_by(end, compare);
                }
                if start > 0 {
                    out[..end].select_nth_unstable_by(start, compare);
                }
                out[start..end].sort_unstable_by(compare);
            }
        }
        out.copy_within(start..end, 0);
        out.truncate(end - start);
        Ok(out)
    }

    /// Use on a worker thread, not a GUI render callback. Search matches
    /// display basename or full display path for explicit entries.
    pub fn search(&self, query: &str, limit: usize) -> Result<SearchResult, IndexError> {
        if query.len() > MAX_QUERY_BYTES {
            return Err(IndexError::Limit("query bytes"));
        }
        if limit > MAX_SEARCH_RESULTS {
            return Err(IndexError::Limit("search results"));
        }
        let cursor = self.search_page(query, 1, self.nodes.len(), limit.saturating_add(1))?;
        let mut nodes = cursor.nodes;
        let truncated = nodes.len() > limit || cursor.next_cursor.is_some();
        nodes.truncate(limit);
        Ok(SearchResult { nodes, truncated })
    }

    /// Incremental search: at most scan_budget nodes are visited and at most
    /// result_limit matches returned. Reuse cursor for subsequent pages.
    /// The caller can yield between pages or discard on cancellation.
    pub fn search_page(
        &self,
        query: &str,
        cursor: usize,
        scan_budget: usize,
        result_limit: usize,
    ) -> Result<SearchPage, IndexError> {
        if query.len() > MAX_QUERY_BYTES {
            return Err(IndexError::Limit("query bytes"));
        }
        if result_limit > MAX_SEARCH_RESULTS + 1 {
            return Err(IndexError::Limit("search results"));
        }
        let start = cursor.max(1).min(self.nodes.len());
        let end = start.saturating_add(scan_budget).min(self.nodes.len());
        // Unicode lowercase may expand; a query is bounded, and matching a
        // raw name/path uses at most one bounded path's temporary display.
        // Conservative 32 bytes per input byte covers escapes and case-fold
        // expansion in this operation; enforce before allocating.
        let scratch = query
            .len()
            .checked_mul(32)
            .ok_or(IndexError::Limit("memory"))?;
        check_memory(self.retained_bytes(), scratch, self.max_memory)?;
        let lower = query.to_lowercase();
        let ascii_query = lower.is_ascii();
        let needle = lower.as_bytes();
        let used = sum(self.retained_bytes(), scratch)?;
        let mut nodes = Vec::new();
        let mut next = start;
        while next < end && nodes.len() < result_limit {
            let n = &self.nodes[next];
            let raw = if n.entry_id.is_some() {
                n.raw_path.unwrap_or(n.name)
            } else {
                n.name
            }
            .bytes(&self.arena);
            let bytes = raw
                .len()
                .checked_mul(32)
                .ok_or(IndexError::Limit("memory"))?;
            check_memory(sum(used, size_bytes(&nodes))?, bytes, self.max_memory)?;
            let matches = if raw.is_ascii()
                && ascii_query
                && !raw.iter().any(|b| *b < 32 || *b == 127 || *b == b'\\')
                && !raw.is_empty()
            {
                lower.is_empty()
                    || raw.windows(lower.len()).any(|part| {
                        part[0].eq_ignore_ascii_case(&needle[0])
                            && part.eq_ignore_ascii_case(needle)
                    })
            } else {
                display_bytes(raw).to_lowercase().contains(&lower)
            };
            if matches {
                let with_results = sum(used, size_bytes(&nodes))?;
                reserve(&mut nodes, 1, with_results, self.max_memory)?;
                nodes.push(NodeId(next as u32));
            }
            next += 1;
        }
        Ok(SearchPage {
            nodes,
            next_cursor: (next < self.nodes.len()).then_some(next),
        })
    }
}

pub struct IndexBuilder {
    index: Index,
    directories: Vec<u32>,
    last_dir: Option<(Span, NodeId)>,
    dirs: usize,
    limits: Limits,
    poisoned: bool,
}

impl IndexBuilder {
    pub fn new(limits: Limits) -> Result<Self, IndexError> {
        Self::new_with_entry_ids(limits, false)
    }

    /// For archive records whose identifiers are assigned consecutively in
    /// input order, starting at zero. Every identifier is checked; a
    /// duplicate or nonconsecutive ID invalidates the builder. Use new()
    /// for the general arbitrary-ID representation.
    pub fn new_sequential_entry_ids(limits: Limits) -> Result<Self, IndexError> {
        Self::new_with_entry_ids(limits, true)
    }

    fn new_with_entry_ids(limits: Limits, sequential_entry_ids: bool) -> Result<Self, IndexError> {
        if limits.max_nodes == 0 || limits.max_nodes > EMPTY as usize {
            return Err(IndexError::Limit("nodes"));
        }
        let mut b = Self {
            index: Index {
                nodes: Vec::new(),
                arena: Vec::new(),
                children: Vec::new(),
                entry_table: Vec::new(),
                sequential_entry_ids,
                hashes: RandomState::new(),
                entries: 0,
                max_memory: limits.max_memory_bytes,
            },
            directories: Vec::new(),
            last_dir: None,
            dirs: 0,
            limits,
            poisoned: false,
        };
        b.add_node(
            None,
            Span { start: 0, len: 0 },
            NodeKind::Directory,
            None,
            None,
        )?;
        Ok(b)
    }

    fn used(&self) -> usize {
        self.index
            .retained_bytes()
            .saturating_add(size_bytes(&self.directories))
    }

    fn add_bytes(&mut self, bytes: &[u8]) -> Result<Span, IndexError> {
        let end = sum(self.index.arena.len(), bytes.len())?;
        if end > u32::MAX as usize {
            return Err(IndexError::Limit("name arena"));
        }
        let used = self.used();
        reserve(
            &mut self.index.arena,
            bytes.len(),
            used,
            self.limits.max_memory_bytes,
        )?;
        let start = self.index.arena.len() as u32;
        self.index.arena.extend_from_slice(bytes);
        Ok(Span {
            start,
            len: bytes.len() as u32,
        })
    }

    fn add_node(
        &mut self,
        parent: Option<NodeId>,
        name: Span,
        kind: NodeKind,
        entry_id: Option<u64>,
        raw_path: Option<Span>,
    ) -> Result<NodeId, IndexError> {
        if self.index.nodes.len() >= self.limits.max_nodes {
            return Err(IndexError::Limit("nodes"));
        }
        let used = self.used();
        reserve(&mut self.index.nodes, 1, used, self.limits.max_memory_bytes)?;
        let id = NodeId(self.index.nodes.len() as u32);
        self.index.nodes.push(Node {
            parent,
            name,
            kind,
            entry_id,
            raw_path,
            first: 0,
            count: 0,
        });
        if let Some(p) = parent {
            self.index.nodes[p.0 as usize].count = self.index.nodes[p.0 as usize]
                .count
                .checked_add(1)
                .ok_or(IndexError::Limit("children"))?;
        }
        Ok(id)
    }

    fn ensure_dir_table(&mut self) -> Result<(), IndexError> {
        if !needs_growth(&self.directories, self.dirs + 1) {
            return Ok(());
        }
        let mut table = allocate_table(
            new_table_len(&self.directories)?,
            self.used(),
            self.limits.max_memory_bytes,
        )?;
        for stored in self.directories.iter().copied().filter(|&x| x != EMPTY) {
            let n = &self.index.nodes[stored as usize];
            let hash = self
                .index
                .hashes
                .hash_one(n.directory_key(&self.index.arena));
            let (i, _) = position(&table, hash, |_| false);
            table[i] = stored;
        }
        self.directories = table;
        Ok(())
    }

    fn ensure_entry_table(&mut self) -> Result<(), IndexError> {
        if !needs_growth(&self.index.entry_table, self.index.entries + 1) {
            return Ok(());
        }
        let mut table = allocate_table(
            new_table_len(&self.index.entry_table)?,
            self.used(),
            self.limits.max_memory_bytes,
        )?;
        for stored in self
            .index
            .entry_table
            .iter()
            .copied()
            .filter(|&x| x != EMPTY)
        {
            let n = &self.index.nodes[stored as usize];
            let hash = self.index.hashes.hash_one(n.entry_id.expect("entry table"));
            let (i, _) = position(&table, hash, |_| false);
            table[i] = stored;
        }
        self.index.entry_table = table;
        Ok(())
    }

    fn find_directory(&mut self, key: Span) -> Option<NodeId> {
        if let Some((previous, id)) = self.last_dir {
            if previous.bytes(&self.index.arena) == key.bytes(&self.index.arena) {
                return Some(id);
            }
        }
        if self.directories.is_empty() {
            return None;
        }
        let bytes = key.bytes(&self.index.arena);
        let hash = self.index.hashes.hash_one(bytes);
        let (_, found) = position(&self.directories, hash, |id| {
            self.index.nodes[id.0 as usize].directory_key(&self.index.arena) == bytes
        });
        if let Some(id) = found {
            self.last_dir = Some((key, id));
        }
        found
    }

    fn dir(&mut self, parent: NodeId, name: Span, key: Span) -> Result<NodeId, IndexError> {
        if let Some(found) = self.find_directory(key) {
            return Ok(found);
        }
        self.ensure_dir_table()?;
        let bytes = key.bytes(&self.index.arena);
        let hash = self.index.hashes.hash_one(bytes);
        let (slot, _) = position(&self.directories, hash, |_| false);
        // A synthetic directory's raw_path holds its path prefix internally.
        // raw_path() exposes only explicit records.
        let id = self.add_node(Some(parent), name, NodeKind::Directory, None, Some(key))?;
        self.directories[slot] = id.0;
        self.dirs += 1;
        self.last_dir = Some((key, id));
        Ok(id)
    }

    /// On any push error, the whole builder is poisoned: no caller can
    /// accidentally publish a truncated/partially indexed archive.
    pub fn push(&mut self, id: u64, raw_path: &[u8], is_dir: bool) -> Result<(), IndexError> {
        if self.poisoned {
            return Err(IndexError::Limit("builder invalidated by prior error"));
        }
        let result = self.push_inner(id, raw_path, is_dir);
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }

    fn push_inner(&mut self, id: u64, raw_path: &[u8], is_dir: bool) -> Result<(), IndexError> {
        if self.index.entries >= self.limits.max_entries {
            return Err(IndexError::Limit("entries"));
        }
        if raw_path.len() > self.limits.max_path_bytes {
            return Err(IndexError::Limit("path bytes"));
        }
        // Do not normalize components or collapse empty components. The
        // structure represents hostile paths; extraction must reject them.
        let path = if is_dir && raw_path.ends_with(b"/") {
            &raw_path[..raw_path.len() - 1]
        } else {
            raw_path
        };
        let depth = path.iter().filter(|&&c| c == b'/').count() + 1;
        if depth > self.limits.max_depth {
            return Err(IndexError::Limit("path depth"));
        }
        let slot = if self.index.sequential_entry_ids {
            let expected = self.index.entries as u64;
            if id < expected {
                return Err(IndexError::DuplicateEntryId(id));
            }
            if id != expected {
                return Err(IndexError::Limit("nonconsecutive entry IDs"));
            }
            let used = self.used();
            reserve(
                &mut self.index.entry_table,
                1,
                used,
                self.limits.max_memory_bytes,
            )?;
            self.index.entry_table.len()
        } else {
            self.ensure_entry_table()?;
            let hash = self.index.hashes.hash_one(id);
            let (slot, found) = position(&self.index.entry_table, hash, |n| {
                self.index.nodes[n.0 as usize].entry_id == Some(id)
            });
            if found.is_some() {
                return Err(IndexError::DuplicateEntryId(id));
            }
            slot
        };
        // One arena copy of the complete raw path. Directory component
        // spans borrow that stable arena range, not separate string copies.
        let full = self.add_bytes(raw_path)?;
        let mut parent = NodeId(0);
        let mut leaf_start = 0;
        if let Some(slash) = path.iter().rposition(|&c| c == b'/') {
            leaf_start = slash + 1;
            let full_parent = Span {
                start: full.start,
                len: slash as u32,
            };
            if let Some(found) = self.find_directory(full_parent) {
                parent = found;
            } else {
                let mut offset = 0;
                for (end, _) in path[..=slash]
                    .iter()
                    .enumerate()
                    .filter(|(_, c)| **c == b'/')
                {
                    let label = Span {
                        start: full.start + offset as u32,
                        len: (end - offset) as u32,
                    };
                    let key = Span {
                        start: full.start,
                        len: end as u32,
                    };
                    parent = self.dir(parent, label, key)?;
                    offset = end + 1;
                }
            }
        }
        let label = Span {
            start: full.start + leaf_start as u32,
            len: (path.len() - leaf_start) as u32,
        };
        let node = if is_dir {
            let key = Span {
                start: full.start,
                len: path.len() as u32,
            };
            let dir_id = self.dir(parent, label, key)?;
            let primary = &mut self.index.nodes[dir_id.0 as usize];
            if primary.entry_id.is_none() {
                primary.entry_id = Some(id);
                primary.raw_path = Some(full);
                dir_id
            } else {
                self.add_node(
                    Some(parent),
                    label,
                    NodeKind::Directory,
                    Some(id),
                    Some(full),
                )?
            }
        } else {
            self.add_node(Some(parent), label, NodeKind::File, Some(id), Some(full))?
        };
        if self.index.sequential_entry_ids {
            self.index.entry_table.push(node.0);
        } else {
            self.index.entry_table[slot] = node.0;
        }
        self.index.entries += 1;
        Ok(())
    }

    pub fn finish(mut self) -> Result<Index, IndexError> {
        if self.poisoned {
            return Err(IndexError::Limit("builder invalidated by prior error"));
        }
        // The directory lookup has no runtime role; free it before allocating
        // the second flat children arena. Fill ranges in two passes.
        self.directories = Vec::new();
        let mut end = 0_u32;
        for n in &mut self.index.nodes {
            n.first = end;
            end = end
                .checked_add(n.count)
                .ok_or(IndexError::Limit("children"))?;
            n.count = 0;
        }
        let used = self.used();
        reserve(
            &mut self.index.children,
            end as usize,
            used,
            self.limits.max_memory_bytes,
        )?;
        self.index.children.resize(end as usize, NodeId(0));
        for i in 1..self.index.nodes.len() {
            let parent = self.index.nodes[i].parent.expect("nonroot");
            let p = &mut self.index.nodes[parent.0 as usize];
            self.index.children[(p.first + p.count) as usize] = NodeId(i as u32);
            p.count += 1;
        }
        Ok(self.index)
    }
}

/// UTF-8 if possible, escaped invalid bytes and control characters otherwise.
/// No normalization, replacement characters or silently discarded bytes.
pub fn display_bytes(bytes: &[u8]) -> Cow<'_, str> {
    if bytes.is_empty() {
        return Cow::Borrowed("[empty]");
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        if !s.chars().any(needs_escape) {
            return Cow::Borrowed(s);
        }
    }
    use std::fmt::Write;
    let mut out = String::new();
    let mut remaining = bytes;
    while !remaining.is_empty() {
        match std::str::from_utf8(remaining) {
            Ok(s) => {
                push_escaped(&mut out, s);
                break;
            }
            Err(err) => {
                let end = err.valid_up_to();
                let valid = std::str::from_utf8(&remaining[..end]).expect("valid prefix");
                push_escaped(&mut out, valid);
                let bad = err.error_len().unwrap_or(remaining.len() - end);
                for &b in &remaining[end..end + bad] {
                    let _ = write!(out, "\\x{b:02X}");
                }
                remaining = &remaining[end + bad..];
            }
        }
    }
    Cow::Owned(out)
}

fn needs_escape(c: char) -> bool {
    c == '\\'
        || c.is_control()
        || matches!(c,
        '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' |
        '\u{2060}'..='\u{206f}' | '\u{feff}')
}

fn push_escaped(out: &mut String, s: &str) {
    use std::fmt::Write;
    for c in s.chars() {
        if c == '\\' {
            out.push_str("\\\\");
        } else if needs_escape(c) {
            let _ = write!(out, "\\u{{{:X}}}", c as u32);
        } else {
            out.push(c);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(index: &Index, ids: &[NodeId]) -> Vec<Option<u64>> {
        ids.iter()
            .map(|&n| index.node(n).unwrap().entry_id())
            .collect()
    }

    fn check_links(index: &Index) {
        let mut seen = vec![false; index.node_count()];
        for i in 0..index.node_count() {
            let parent = NodeId(i as u32);
            for &child in index.children(parent).unwrap() {
                assert_eq!(index.node(child).unwrap().parent(), Some(parent));
                assert!(!seen[child.0 as usize]);
                seen[child.0 as usize] = true;
            }
        }
        assert!(!seen[0]);
        assert!(seen[1..].iter().all(|x| *x));
    }

    #[test]
    fn interleaved_children_and_sort() {
        let index = Index::build(
            [
                (10, &b"a/one"[..], false),
                (11, &b"b/three"[..], false),
                (12, &b"a/two"[..], false),
                (13, &b"0"[..], false),
            ],
            Limits::default(),
        )
        .unwrap();
        let root = index.root();
        let root_children = index.children(root).unwrap();
        let a = root_children[0];
        assert_eq!(index.raw_name(a), Some(&b"a"[..]));
        assert_eq!(
            ids(&index, index.children(a).unwrap()),
            [Some(10), Some(12)]
        );
        assert_eq!(
            ids(
                &index,
                &index.sorted_children(a, SortOrder::NameDescending).unwrap()
            ),
            [Some(12), Some(10)]
        );
        let sorted = index
            .sorted_children(root, SortOrder::NameAscending)
            .unwrap();
        assert_eq!(index.node(sorted[0]).unwrap().kind(), NodeKind::Directory);
        assert_eq!(
            index.node(*sorted.last().unwrap()).unwrap().entry_id(),
            Some(13)
        );
        check_links(&index);
    }

    #[test]
    fn duplicates_and_file_directory_conflicts_are_records() {
        let input = [
            (8, &b"a"[..], false),
            (9, &b"a/x"[..], false),
            (10, &b"a/"[..], true),
            (11, &b"a/"[..], true),
            (12, &b"a/x"[..], false),
            (13, &b"A/X"[..], false),
        ];
        let index = Index::build(input, Limits::default()).unwrap();
        for (id, raw, _) in input {
            let node = index.node_for_entry(id).unwrap();
            assert_eq!(index.raw_path(node), Some(raw));
            assert_eq!(index.node(node).unwrap().entry_id(), Some(id));
        }
        let dir = index.node_for_entry(10).unwrap();
        let duplicate_dir = index.node_for_entry(11).unwrap();
        assert_ne!(dir, duplicate_dir);
        assert_eq!(
            ids(&index, index.children(dir).unwrap()),
            [Some(9), Some(12)]
        );
        assert!(index.children(duplicate_dir).unwrap().is_empty());
        assert_ne!(index.node_for_entry(8), index.node_for_entry(10));
        assert_ne!(index.node_for_entry(9), index.node_for_entry(13));
        check_links(&index);
    }

    #[test]
    fn raw_hostile_names_are_not_rewritten_or_conflated() {
        let input = [
            (1, &b"/a//b"[..], false),
            (2, &b"../foo"[..], false),
            (3, &b"win\\x"[..], false),
            (4, &b"bad-\xff"[..], false),
            (5, "bad-�".as_bytes(), false),
            (6, "safe\u{202e}abc".as_bytes(), false),
        ];
        let index = Index::build(input, Limits::default()).unwrap();
        for (id, raw, _) in input {
            assert_eq!(index.raw_path(index.node_for_entry(id).unwrap()), Some(raw));
        }
        assert_eq!(
            index
                .display_name(index.node_for_entry(4).unwrap())
                .unwrap(),
            r"bad-\xFF"
        );
        assert_eq!(
            index
                .display_name(index.node_for_entry(6).unwrap())
                .unwrap(),
            r"safe\u{202E}abc"
        );
        assert_eq!(display_bytes(b"\\xFF"), r"\\xFF");
        assert_eq!(display_bytes(b"x\0\r"), r"x\u{0}\u{D}");
        assert_eq!(display_bytes(&[0xe2, 0x82]), r"\xE2\x82");
        assert_eq!(display_bytes("Ñ/東京".as_bytes()), "Ñ/東京");
        check_links(&index);
    }

    #[test]
    fn search_is_paged_capped_and_case_insensitive() {
        let index = Index::build(
            [
                (1, "Dir/CAFÉ.txt".as_bytes(), false),
                (2, "Dir/café2.txt".as_bytes(), false),
                (3, "Dir/no".as_bytes(), false),
            ],
            Limits::default(),
        )
        .unwrap();
        let r = index.search("café", 1).unwrap();
        assert_eq!(r.nodes.len(), 1);
        assert!(r.truncated);
        let r = index.search("dir/", 3).unwrap();
        assert_eq!(r.nodes.len(), 3);
        assert!(!r.truncated);
        assert!(index.search("café", 0).unwrap().truncated);
        assert!(!index.search("not found", 0).unwrap().truncated);
        let mut actual = Vec::new();
        let mut cursor = Some(0);
        while let Some(c) = cursor {
            let p = index.search_page("café", c, 1, 1).unwrap();
            actual.extend(p.nodes);
            cursor = p.next_cursor;
        }
        assert_eq!(ids(&index, &actual), [Some(1), Some(2)]);
        assert_eq!(
            index.search("not found", 10).unwrap().nodes,
            Vec::<NodeId>::new()
        );
    }

    #[test]
    fn ordinary_folder_pages_equal_full_sorted_ranges() {
        let mut data: Vec<(u64, Vec<u8>, bool)> = (0..900)
            .rev()
            .map(|i| {
                let name = if i % 5 == 0 {
                    format!("Café_{i:04}.txt")
                } else {
                    format!("album_{i:04}.jpg")
                };
                (i, name.into_bytes(), false)
            })
            .collect();
        data.extend([
            (901, b"photos/".to_vec(), true),
            (902, b"docs/".to_vec(), true),
            (903, "資料/".as_bytes().to_vec(), true),
            (904, b"photos/a.jpg".to_vec(), false),
            (905, b"photos/b.jpg".to_vec(), false),
        ]);
        let index = Index::build(
            data.iter()
                .map(|(id, name, dir)| (*id, name.as_slice(), *dir)),
            Limits::default(),
        )
        .unwrap();
        for folder in [
            index.root(),
            index.node_for_entry(901).unwrap(),
            index.node_for_entry(902).unwrap(),
        ] {
            for order in [
                SortOrder::NameAscending,
                SortOrder::NameDescending,
                SortOrder::ArchiveOrder,
            ] {
                let all = index.sorted_children(folder, order).unwrap();
                let n = all.len();
                let ranges = [
                    0..0,
                    0..n.min(256),
                    n / 2..(n / 2 + 256).min(n),
                    n.saturating_sub(256)..n,
                    n..n,
                    0..n,
                ];
                for range in ranges {
                    assert_eq!(
                        index
                            .sorted_children_range(folder, order, range.clone())
                            .unwrap(),
                        &all[range]
                    );
                }
            }
        }
    }

    #[test]
    fn ordinary_filename_search_matches_display_and_page_order() {
        let index = Index::build(
            [
                (1, "photos/Album.JPG".as_bytes(), false),
                (2, "photos/album-cover.jpg".as_bytes(), false),
                (3, "notes/ALBUM.txt".as_bytes(), false),
                (4, "notes/Café.txt".as_bytes(), false),
                (5, "notes/summary.txt".as_bytes(), false),
            ],
            Limits::default(),
        )
        .unwrap();
        for query in [
            "",
            "album",
            "ALBUM",
            "a",
            ".jpg",
            "CAFÉ",
            "photos/album",
            "not found",
        ] {
            let lower = query.to_lowercase();
            let expected: Vec<NodeId> = (1..index.node_count())
                .map(|i| NodeId(i as u32))
                .filter(|&id| {
                    let raw = index.raw_path(id).or_else(|| index.raw_name(id)).unwrap();
                    display_bytes(raw).to_lowercase().contains(&lower)
                })
                .collect();
            assert_eq!(index.search(query, 100).unwrap().nodes, expected);
            let mut found = Vec::new();
            let mut cursor = 1;
            loop {
                let page = index.search_page(query, cursor, 2, 1).unwrap();
                found.extend(page.nodes);
                match page.next_cursor {
                    Some(next) => cursor = next,
                    None => break,
                }
            }
            assert_eq!(found, expected);
        }
    }
    #[test]
    fn limits_reject_and_poison_instead_of_silent_partial_index() {
        let mut limits = Limits {
            max_entries: 1,
            ..Limits::default()
        };
        let mut b = IndexBuilder::new(limits).unwrap();
        b.push(1, b"ok", false).unwrap();
        assert_eq!(
            b.push(2, b"other", false),
            Err(IndexError::Limit("entries"))
        );
        assert!(b.finish().is_err());
        limits.max_entries = 10;
        limits.max_depth = 2;
        assert!(matches!(
            Index::build([(1, &b"a/b/c"[..], false)], limits),
            Err(IndexError::Limit("path depth"))
        ));
        limits.max_path_bytes = 4;
        assert!(matches!(
            Index::build([(1, &b"12345"[..], false)], limits),
            Err(IndexError::Limit("path bytes"))
        ));
        limits.max_path_bytes = 32;
        limits.max_nodes = 2;
        assert!(matches!(
            Index::build([(1, &b"a/b"[..], false)], limits),
            Err(IndexError::Limit("nodes"))
        ));
        limits.max_nodes = 10;
        limits.max_memory_bytes = 1;
        assert!(matches!(
            IndexBuilder::new(limits),
            Err(IndexError::Limit("memory"))
        ));
        limits.max_memory_bytes = 160;
        assert!(matches!(
            Index::build([(1, &b"a/b"[..], false)], limits),
            Err(IndexError::Limit("memory"))
        ));
        assert!(matches!(
            Index::build(
                [(2, &b"a"[..], false), (2, &b"b"[..], false)],
                Limits::default()
            ),
            Err(IndexError::DuplicateEntryId(2))
        ));
    }

    #[test]
    fn deep_path_is_iterative_and_bounded() {
        let path = "a/".repeat(1000) + "file";
        let limits = Limits {
            max_depth: 1100,
            ..Limits::default()
        };
        let index = Index::build([(1, path.as_bytes(), false)], limits).unwrap();
        assert_eq!(index.node_count(), 1002);
        check_links(&index);
    }

    #[test]
    fn grouped_and_shuffled_200k_archive_entries() {
        for (dirs, shuffled) in [(2000, false), (2000, true), (100_000, true)] {
            let count = 200_000_usize;
            let mut input_order = (0..count).collect::<Vec<_>>();
            if shuffled {
                let mut seed = 12345678_u64;
                for i in (1..count).rev() {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    input_order.swap(i, (seed >> 16) as usize % (i + 1));
                }
            }
            let mut b = IndexBuilder::new(Limits::default()).unwrap();
            for i in input_order {
                let path = format!("project/src/mod_{:06}/asset_{i:06}.rs", i / (count / dirs));
                b.push(i as u64, path.as_bytes(), false).unwrap();
            }
            let index = b.finish().unwrap();
            assert_eq!(index.entry_count(), count);
            assert_eq!(index.node_count(), count + dirs + 3);
            assert!(index.retained_bytes() < 64 * 1024 * 1024);
            for id in [0, 7, 65535, 65536, 99999, 199999] {
                let n = index.node_for_entry(id).unwrap();
                assert_eq!(index.node(n).unwrap().kind(), NodeKind::File);
                let expected = format!(
                    "project/src/mod_{:06}/asset_{id:06}.rs",
                    id as usize / (count / dirs)
                );
                assert_eq!(index.raw_path(n).unwrap(), expected.as_bytes());
            }
            check_links(&index);
        }
    }

    #[test]
    fn invalid_node_ids_are_never_indexed() {
        let index = Index::build(std::iter::empty(), Limits::default()).unwrap();
        assert_eq!(index.root(), NodeId(0));
        assert!(index.node(NodeId(7)).is_none());
        assert!(index.raw_name(NodeId(7)).is_none());
        assert!(index.raw_path(NodeId(7)).is_none());
        assert!(matches!(
            index.sorted_children(NodeId(7), SortOrder::ArchiveOrder),
            Err(IndexError::InvalidNode)
        ));
        assert_eq!(index.children(index.root()).unwrap(), &[]);
    }

    #[test]
    fn exact_directory_prefix_cache_and_trailing_slash() {
        let index = Index::build(
            [
                (1, &b"x//"[..], true),
                (2, &b"x//a"[..], false),
                (3, &b"x//b"[..], false),
                (4, &b"x/"[..], true),
                (5, &b"x/c"[..], false),
                (6, &b"x//"[..], true),
                (7, &b"/"[..], true),
                (8, &b"/z"[..], false),
                (9, &b"y/q"[..], false),
            ],
            Limits::default(),
        )
        .unwrap();
        let d = index.node_for_entry(1).unwrap();
        assert_eq!(index.raw_path(d), Some(&b"x//"[..]));
        assert_eq!(ids(&index, index.children(d).unwrap()), [Some(2), Some(3)]);
        let x = index.node_for_entry(4).unwrap();
        assert_ne!(d, x);
        assert_eq!(index.node(d).unwrap().parent(), Some(x));
        assert_eq!(
            index
                .node(index.node_for_entry(5).unwrap())
                .unwrap()
                .parent(),
            Some(x)
        );
        let root_empty = index.node_for_entry(7).unwrap();
        assert_eq!(ids(&index, index.children(root_empty).unwrap()), [Some(8)]);
        let y = index
            .node(index.node_for_entry(9).unwrap())
            .unwrap()
            .parent()
            .unwrap();
        assert!(index.raw_path(y).is_none());
        assert_eq!(index.display_name(y).unwrap(), "y");
        check_links(&index);
    }
}

#[cfg(test)]
mod sequential_entry_id_tests {
    use super::*;

    fn build(records: &[(u64, &[u8], bool)], sequential: bool) -> Result<Index, IndexError> {
        let limits = Limits::default();
        let mut builder = if sequential {
            IndexBuilder::new_sequential_entry_ids(limits)?
        } else {
            IndexBuilder::new(limits)?
        };
        for &(id, name, is_dir) in records {
            builder.push(id, name, is_dir)?;
        }
        builder.finish()
    }

    #[test]
    fn ordinary_sequential_index_matches_general_index() {
        let records = [
            (0, "ordinary/café.txt".as_bytes(), false),
            (1, b"folder/".as_slice(), true),
            (2, b"folder/notes.txt".as_slice(), false),
            (3, b"ordinary/".as_slice(), true),
            (4, b"folder/sub/item.txt".as_slice(), false),
        ];
        let general = build(&records, false).unwrap();
        let sequential = build(&records, true).unwrap();
        assert_eq!(general.entry_count(), sequential.entry_count());
        assert_eq!(general.node_count(), sequential.node_count());
        assert_eq!(general.arena, sequential.arena);
        assert_eq!(general.children, sequential.children);
        for index in 0..general.node_count() {
            let id = NodeId(index as u32);
            let a = general.node(id).unwrap();
            let b = sequential.node(id).unwrap();
            assert_eq!(a.parent(), b.parent());
            assert_eq!(a.kind(), b.kind());
            assert_eq!(a.entry_id(), b.entry_id());
            assert_eq!(general.raw_name(id), sequential.raw_name(id));
            assert_eq!(general.raw_path(id), sequential.raw_path(id));
            assert_eq!(general.children(id), sequential.children(id));
        }
        for id in 0..=records.len() as u64 {
            assert_eq!(general.node_for_entry(id), sequential.node_for_entry(id));
        }
        for query in ["CAFÉ", "notes", "ordinary", "folder", "absent"] {
            assert_eq!(
                general.search(query, 1001).unwrap(),
                sequential.search(query, 1001).unwrap()
            );
        }
    }

    #[test]
    fn ordinary_arbitrary_ids_remain_supported_and_sequential_ids_are_checked() {
        let records = [
            (7, b"a.txt".as_slice(), false),
            (30, b"b.txt".as_slice(), false),
            (2, b"c.txt".as_slice(), false),
        ];
        let general = build(&records, false).unwrap();
        for id in [7, 30, 2] {
            assert!(general.node_for_entry(id).is_some());
        }
        assert!(general.node_for_entry(0).is_none());
        assert_eq!(
            build(&records, true).unwrap_err(),
            IndexError::Limit("nonconsecutive entry IDs")
        );

        for sequential in [false, true] {
            let limits = Limits::default();
            let mut builder = if sequential {
                IndexBuilder::new_sequential_entry_ids(limits).unwrap()
            } else {
                IndexBuilder::new(limits).unwrap()
            };
            builder.push(0, b"first.txt", false).unwrap();
            assert_eq!(
                builder.push(0, b"second.txt", false).unwrap_err(),
                IndexError::DuplicateEntryId(0)
            );
            assert!(builder.finish().is_err());
        }
        let mut builder = IndexBuilder::new_sequential_entry_ids(Limits::default()).unwrap();
        builder.push(0, b"first.txt", false).unwrap();
        assert_eq!(
            builder.push(2, b"third.txt", false).unwrap_err(),
            IndexError::Limit("nonconsecutive entry IDs")
        );
        assert!(builder.finish().is_err());
    }
}
