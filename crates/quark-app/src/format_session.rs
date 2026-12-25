//! Additive non-ZIP session boundary. ZIP remains on its existing Session
//! and desktop cache path. No GUI state, UI data simulation or new decoders.
use super::*;
use compound_tar_session::{create_compound_tar, CompoundTarSession};
use quark_formats::{
    compound_tar::{CompoundFormat, CompoundIntegrity},
    tar::{EntryType, TarEntry},
};
use std::ffi::OsString;
use stream_session::{create_stream, StreamEntry, StreamFormat, StreamIntegrity, StreamSession};
use tar_session::{create_tar, create_tar_pax, TarSession};
#[cfg(feature = "experimental-rar5-read")]
use {
    quark_formats::rar5_store::{EntryType as RarEntryType, RarEntry},
    rar5_session::Rar5Session,
};

/// Current desktop retained-session budget. The dispatcher must still
/// atomically recheck the aggregate budget on inserting the session; this
/// boundary refuses any one session which cannot fit its remaining allowance.
pub const MODELED_RETAINED_SESSION_LIMIT: usize = 768 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdditionalFormat {
    Tar,
    Gzip,
    Zstd,
    TarGzip,
    TarZstd,
    Rar5,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExtractionMode {
    NewFile,
    NewDirectory,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CreationInputs {
    SingleRegularFile,
    FilesAndDirectories,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FormatCapabilities {
    pub extraction: ExtractionMode,
    pub creation_inputs: CreationInputs,
    pub preview_prefix: bool,
    pub image_preview: bool,
    pub multi_member: bool,
    pub strict_only: bool,
}
impl AdditionalFormat {
    pub const ALL: [Self; 6] = [
        Self::Tar,
        Self::Gzip,
        Self::Zstd,
        Self::TarGzip,
        Self::TarZstd,
        Self::Rar5,
    ];
    pub fn capabilities(self) -> Option<FormatCapabilities> {
        let available = match self {
            Self::Tar => true,
            Self::Gzip => StreamFormat::Gzip.is_available(),
            Self::Zstd => StreamFormat::Zstd.is_available(),
            Self::TarGzip => CompoundFormat::TarGzip.available(),
            Self::TarZstd => CompoundFormat::TarZstd.available(),
            Self::Rar5 => cfg!(feature = "experimental-rar5-read"),
        };
        if !available {
            return None;
        }
        let stream = matches!(self, Self::Gzip | Self::Zstd);
        Some(FormatCapabilities {
            extraction: if stream {
                ExtractionMode::NewFile
            } else {
                ExtractionMode::NewDirectory
            },
            creation_inputs: if stream {
                CreationInputs::SingleRegularFile
            } else {
                CreationInputs::FilesAndDirectories
            },
            preview_prefix: !stream,
            image_preview: false,
            multi_member: !stream,
            strict_only: true,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AdditionalCreate {
    TarUstar,
    TarPax,
    Gzip,
    Zstd,
    TarGzipUstar,
    TarGzipPax,
    TarZstdUstar,
    TarZstdPax,
    Rar5Store,
    Rar5Compressed,
}
impl AdditionalCreate {
    pub const fn format(self) -> AdditionalFormat {
        match self {
            Self::TarUstar | Self::TarPax => AdditionalFormat::Tar,
            Self::Gzip => AdditionalFormat::Gzip,
            Self::Zstd => AdditionalFormat::Zstd,
            Self::TarGzipUstar | Self::TarGzipPax => AdditionalFormat::TarGzip,
            Self::TarZstdUstar | Self::TarZstdPax => AdditionalFormat::TarZstd,
            Self::Rar5Store | Self::Rar5Compressed => AdditionalFormat::Rar5,
        }
    }
    /// Creation is independent from read support; each mode has its own gate.
    pub fn available(self) -> bool {
        match self {
            Self::Rar5Store => cfg!(feature = "experimental-rar5-store"),
            Self::Rar5Compressed => cfg!(feature = "experimental-rar5-compressed"),
            _ => self.format().capabilities().is_some(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OuterIntegrity {
    GzipCrcAndIsize,
    ZstdFrameChecksum,
    ZstdNoFrameChecksum,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FormatIntegrity {
    /// TAR structure and actual selected payload lengths, never per-file CRC.
    TarStructureOnly { outer: Option<OuterIntegrity> },
    /// Complete exact single stream; checksum absent is not checksum verification.
    StreamComplete(OuterIntegrity),
    /// Every selected regular member reached exact compressed and decoded
    /// lengths and its own recorded CRC. Directories have no payload CRC.
    Rar5CrcAndSize,
}
impl From<StreamIntegrity> for OuterIntegrity {
    fn from(value: StreamIntegrity) -> Self {
        match value {
            StreamIntegrity::GzipChecksumAndSizeVerified => Self::GzipCrcAndIsize,
            StreamIntegrity::ZstdFrameChecksumVerified => Self::ZstdFrameChecksum,
            StreamIntegrity::ZstdCompleteFrameNoChecksum => Self::ZstdNoFrameChecksum,
        }
    }
}
impl From<CompoundIntegrity> for OuterIntegrity {
    fn from(value: CompoundIntegrity) -> Self {
        match value {
            CompoundIntegrity::GzipCrcAndSize => Self::GzipCrcAndIsize,
            CompoundIntegrity::ZstdFrameChecksum => Self::ZstdFrameChecksum,
            CompoundIntegrity::ZstdFrameNoChecksum => Self::ZstdNoFrameChecksum,
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BrowserEntryKind {
    Regular,
    Directory,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FormatEntry<'a> {
    pub id: u64,
    /// Display/index bytes only. Never use this as an output path.
    pub raw_name: &'a [u8],
    pub kind: BrowserEntryKind,
    pub logical_size: Option<u64>,
    /// Recorded packed member length, where the format has one.
    pub compressed_size: Option<u64>,
    /// Actual RAR5 compression method (0..5) for regular RAR5 members only.
    pub rar5_method: Option<u8>,
}

#[derive(Clone, Copy)]
enum MetadataEntries<'a> {
    Tar(&'a [TarEntry]),
    Stream(&'a StreamEntry),
    #[cfg(feature = "experimental-rar5-read")]
    Rar5(&'a [RarEntry]),
}
pub struct FormatMetadata<'a> {
    pub kind: AdditionalFormat,
    pub index: &'a Index,
    /// Recorded length of the held archive, within a fresh checked callback.
    pub source_bytes: u64,
    pub outer_integrity: Option<OuterIntegrity>,
    entries: MetadataEntries<'a>,
}
impl FormatMetadata<'_> {
    pub fn entry_count(&self) -> usize {
        match self.entries {
            MetadataEntries::Tar(entries) => entries.len(),
            MetadataEntries::Stream(_) => 1,
            #[cfg(feature = "experimental-rar5-read")]
            MetadataEntries::Rar5(entries) => entries.len(),
        }
    }
    pub fn entry(&self, id: u64) -> Option<FormatEntry<'_>> {
        match self.entries {
            MetadataEntries::Tar(entries) => {
                let entry = entries
                    .get(usize::try_from(id).ok()?)
                    .filter(|e| e.id.0 == id)?;
                Some(FormatEntry {
                    id,
                    raw_name: &entry.raw_name,
                    kind: match entry.kind {
                        EntryType::Regular => BrowserEntryKind::Regular,
                        EntryType::Directory => BrowserEntryKind::Directory,
                    },
                    logical_size: Some(entry.size),
                    compressed_size: None,
                    rar5_method: None,
                })
            }
            MetadataEntries::Stream(entry) if entry.id == id => Some(FormatEntry {
                id,
                raw_name: &entry.raw_name,
                kind: BrowserEntryKind::Regular,
                logical_size: entry.logical_size,
                compressed_size: None,
                rar5_method: None,
            }),
            MetadataEntries::Stream(_) => None,
            #[cfg(feature = "experimental-rar5-read")]
            MetadataEntries::Rar5(entries) => {
                let e = entries
                    .get(usize::try_from(id).ok()?)
                    .filter(|e| e.id().0 == id)?;
                let regular = e.kind() == RarEntryType::Regular;
                Some(FormatEntry {
                    id,
                    raw_name: e.raw_name(),
                    kind: if regular {
                        BrowserEntryKind::Regular
                    } else {
                        BrowserEntryKind::Directory
                    },
                    logical_size: Some(e.size()),
                    compressed_size: regular.then(|| e.packed_size()),
                    rar5_method: regular.then(|| e.method()),
                })
            }
        }
    }
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FormatPreviewIntegrity {
    TarStructureOnly {
        outer: Option<OuterIntegrity>,
    },
    /// Visible prefix may be truncated; complete member was CRC and size checked.
    Rar5CrcAndSize,
}
#[derive(Debug)]
pub struct FormatPreview {
    pub bytes: Vec<u8>,
    pub truncated: bool,
    pub integrity: FormatPreviewIntegrity,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FormatVerification {
    pub files: usize,
    pub bytes: u64,
    pub integrity: FormatIntegrity,
}
#[derive(Debug)]
pub struct FormatTreeExtraction {
    pub publication: quark_core::ExtractionResult,
    pub integrity: FormatIntegrity,
}
#[derive(Debug)]
pub struct FormatFileExtraction {
    pub publication: quark_core::FilePublication,
    pub integrity: FormatIntegrity,
}

enum InnerSession {
    Tar(TarSession),
    Stream {
        session: StreamSession,
        index: Index,
    },
    Compound(CompoundTarSession),
    #[cfg(feature = "experimental-rar5-read")]
    Rar5(Rar5Session),
}
/// A directly validated retained additional-format session. Only the typed
/// public operations below can reach the held source and accepted writers.
pub struct FormatSession {
    kind: AdditionalFormat,
    inner: InnerSession,
}
impl FormatSession {
    pub fn open(
        path: &Path,
        kind: AdditionalFormat,
        remaining_modeled_bytes: usize,
        control: &Control,
    ) -> Result<Self> {
        control.check()?;
        if kind.capabilities().is_none() {
            return Err(err("Requested archive format is not enabled"));
        }
        let remaining = remaining_modeled_bytes.min(MODELED_RETAINED_SESSION_LIMIT);
        if remaining == 0 {
            return Err(err(
                "Close another archive to fit the retained-session memory budget",
            ));
        }
        let inner = match kind {
            AdditionalFormat::Tar => InnerSession::Tar(TarSession::open(path, control)?),
            AdditionalFormat::Rar5 => {
                #[cfg(feature = "experimental-rar5-read")]
                {
                    InnerSession::Rar5(Rar5Session::open(path, control)?)
                }
                #[cfg(not(feature = "experimental-rar5-read"))]
                {
                    return Err(err("RAR5 reader is not enabled"));
                }
            }
            AdditionalFormat::Gzip | AdditionalFormat::Zstd => {
                let format = if kind == AdditionalFormat::Gzip {
                    StreamFormat::Gzip
                } else {
                    StreamFormat::Zstd
                };
                let session = StreamSession::open(path, format, control)?;
                let mut builder =
                    IndexBuilder::new_sequential_entry_ids(quark_index::Limits::default())
                        .map_err(err)?;
                control.check()?;
                builder
                    .push(session.entry().id, &session.entry().raw_name, false)
                    .map_err(err)?;
                let index = builder.finish().map_err(err)?;
                InnerSession::Stream { session, index }
            }
            AdditionalFormat::TarGzip | AdditionalFormat::TarZstd => {
                let format = if kind == AdditionalFormat::TarGzip {
                    CompoundFormat::TarGzip
                } else {
                    CompoundFormat::TarZstd
                };
                InnerSession::Compound(CompoundTarSession::open(path, format, control)?)
            }
        };
        let session = Self { kind, inner };
        session.check_source(control)?;
        if session.retained_bytes() > remaining {
            return Err(err(
                "Close another archive to fit the retained-session memory budget",
            ));
        }
        Ok(session)
    }
    pub fn kind(&self) -> AdditionalFormat {
        self.kind
    }
    pub fn source(&self) -> &Path {
        match &self.inner {
            InnerSession::Tar(s) => s.source(),
            InnerSession::Stream { session, .. } => session.source(),
            InnerSession::Compound(s) => s.source(),
            #[cfg(feature = "experimental-rar5-read")]
            InnerSession::Rar5(s) => s.source(),
        }
    }
    pub fn check_source(&self, control: &Control) -> Result<()> {
        match &self.inner {
            InnerSession::Tar(s) => s.check_source(control),
            InnerSession::Stream { session, .. } => session.check_source(control),
            InnerSession::Compound(s) => s.check_source(control),
            #[cfg(feature = "experimental-rar5-read")]
            InnerSession::Rar5(s) => s.check_source(control),
        }
    }
    /// Includes inline session value and owned heap capacities. Not an RSS
    /// estimate; allocator, OS resources and transient jobs remain separate.
    pub fn retained_bytes(&self) -> usize {
        std::mem::size_of::<Self>().saturating_add(match &self.inner {
            InnerSession::Tar(s) => s.retained_heap_bytes(),
            InnerSession::Stream { session, index } => session
                .retained_heap_bytes()
                .saturating_add(index.retained_bytes()),
            InnerSession::Compound(s) => s.retained_heap_bytes(),
            #[cfg(feature = "experimental-rar5-read")]
            InnerSession::Rar5(s) => s.retained_heap_bytes(),
        })
    }
    /// Callback is immediate; no unguarded entry/index view can be retained
    /// outside it. Source/cancellation checks run on success and failure.
    pub fn with_metadata<T>(
        &self,
        control: &Control,
        visit: impl FnOnce(FormatMetadata<'_>) -> Result<T>,
    ) -> Result<T> {
        control.check()?;
        match &self.inner {
            InnerSession::Tar(s) => {
                s.check_source(control)?;
                let result = visit(FormatMetadata {
                    kind: self.kind,
                    index: s.index(),
                    source_bytes: s.source_size(),
                    outer_integrity: None,
                    entries: MetadataEntries::Tar(s.entries()),
                });
                s.check_source(control)?;
                result
            }
            InnerSession::Stream { session, index } => {
                session.check_source(control)?;
                let result = visit(FormatMetadata {
                    kind: self.kind,
                    index,
                    source_bytes: session.entry().compressed_size,
                    outer_integrity: None,
                    entries: MetadataEntries::Stream(session.entry()),
                });
                session.check_source(control)?;
                result
            }
            #[cfg(feature = "experimental-rar5-read")]
            InnerSession::Rar5(s) => s.with_browser(control, |entries, index| {
                visit(FormatMetadata {
                    kind: self.kind,
                    index,
                    source_bytes: s.source_size(),
                    outer_integrity: None,
                    entries: MetadataEntries::Rar5(entries),
                })
            }),
            InnerSession::Compound(s) => s.with_browser(|entries, index, outer| {
                control.check()?;
                let result = visit(FormatMetadata {
                    kind: self.kind,
                    index,
                    source_bytes: s.source_size(),
                    outer_integrity: Some(outer.into()),
                    entries: MetadataEntries::Tar(entries),
                });
                control.check()?;
                result
            }),
        }
    }
    pub fn preview(&self, id: u64, limit: usize, control: &Control) -> Result<FormatPreview> {
        if !self.kind.capabilities().is_some_and(|c| c.preview_prefix) {
            return Err(err("This format has no prefix preview"));
        }
        let (size, outer) = self.with_metadata(control, |meta| {
            let entry = meta.entry(id).ok_or_else(|| err("Unknown entry"))?;
            if entry.kind != BrowserEntryKind::Regular {
                return Err(err("Select a regular file"));
            }
            Ok((
                entry
                    .logical_size
                    .ok_or_else(|| err("Unknown preview size"))?,
                meta.outer_integrity,
            ))
        })?;
        let cap = limit.min(quark_formats::PREVIEW_MAX_BYTES);
        let bytes = match &self.inner {
            InnerSession::Tar(s) => s.preview(id, cap, control)?,
            InnerSession::Compound(s) => s.preview(id, cap, control)?,
            #[cfg(feature = "experimental-rar5-read")]
            InnerSession::Rar5(s) => s.preview(id, cap, control)?,
            InnerSession::Stream { .. } => return Err(err("This format has no prefix preview")),
        };
        self.check_source(control)?;
        if bytes.len() as u64 != size.min(cap as u64) {
            return Err(err("Preview size changed"));
        }
        Ok(FormatPreview {
            truncated: (bytes.len() as u64) < size,
            bytes,
            integrity: if self.kind == AdditionalFormat::Rar5 {
                FormatPreviewIntegrity::Rar5CrcAndSize
            } else {
                FormatPreviewIntegrity::TarStructureOnly { outer }
            },
        })
    }
    pub fn verify(&self, ids: Option<&[u64]>, control: &Control) -> Result<FormatVerification> {
        control.check()?;
        let before = control.bytes();
        // An operation-scoped Control is expected, but a prior count must
        // not make the actual reported delta overflow/saturate.
        if before > u64::MAX - Limits::default().max_total_bytes {
            return Err(err("Verification progress budget exhausted"));
        }
        let (files, integrity) = match &self.inner {
            #[cfg(feature = "experimental-rar5-read")]
            InnerSession::Rar5(s) => (s.verify(ids, control)?, FormatIntegrity::Rar5CrcAndSize),
            InnerSession::Tar(s) => {
                let files = s.verify_structure(ids, control)?;
                (files, FormatIntegrity::TarStructureOnly { outer: None })
            }
            InnerSession::Compound(s) => {
                let outer = s.integrity()?.into();
                let files = s.verify_structure(ids, control)?;
                (
                    files,
                    FormatIntegrity::TarStructureOnly { outer: Some(outer) },
                )
            }
            InnerSession::Stream { session, .. } => {
                if ids.is_some_and(|selected| selected != [0]) {
                    return Err(err("Select the single stream entry 0"));
                }
                let result = session.verify(control)?;
                if control.bytes().checked_sub(before) != Some(result.bytes) {
                    return Err(err("Stream verification byte count mismatch"));
                }
                (1, FormatIntegrity::StreamComplete(result.integrity.into()))
            }
        };
        self.check_source(control)?;
        let bytes = control
            .bytes()
            .checked_sub(before)
            .ok_or_else(|| err("Verification byte count mismatch"))?;
        Ok(FormatVerification {
            files,
            bytes,
            integrity,
        })
    }
    /// Explicit existing parent. Use the existing unique-directory chooser
    /// and original strict TAR transaction; preserve the inner tree paths.
    pub fn extract_to_parent(
        &self,
        ids: Option<&[u64]>,
        parent: &Path,
        control: &Control,
    ) -> Result<FormatTreeExtraction> {
        control.check()?;
        if self
            .kind
            .capabilities()
            .is_none_or(|c| c.extraction != ExtractionMode::NewDirectory)
        {
            return Err(err("This format extracts one explicit new file"));
        }
        let base = tree_basename(self.source(), self.kind)?;
        let destination = unique_directory(parent, &base)?;
        match &self.inner {
            #[cfg(feature = "experimental-rar5-read")]
            InnerSession::Rar5(s) => Ok(FormatTreeExtraction {
                publication: s.extract(ids, &destination, control)?,
                integrity: FormatIntegrity::Rar5CrcAndSize,
            }),
            InnerSession::Tar(s) => {
                let publication = s.extract(
                    ids,
                    &destination,
                    control,
                    ExtractionDurability::SyncEachFile,
                )?;
                Ok(FormatTreeExtraction {
                    publication,
                    integrity: FormatIntegrity::TarStructureOnly { outer: None },
                })
            }
            InnerSession::Compound(s) => {
                let outer = s.integrity()?.into();
                let publication = s.extract(
                    ids,
                    &destination,
                    control,
                    ExtractionDurability::SyncEachFile,
                )?;
                Ok(FormatTreeExtraction {
                    publication,
                    integrity: FormatIntegrity::TarStructureOnly { outer: Some(outer) },
                })
            }
            InnerSession::Stream { .. } => Err(err("This format extracts one explicit new file")),
        }
    }
    /// Single stream only; no unsupported direct TAR member save capability.
    pub fn extract_file(
        &self,
        id: u64,
        output: &Path,
        control: &Control,
    ) -> Result<FormatFileExtraction> {
        control.check()?;
        let InnerSession::Stream { session, .. } = &self.inner else {
            return Err(err("This format extracts to a new directory"));
        };
        let result = session.extract_file(id, output, control)?;
        Ok(FormatFileExtraction {
            publication: result.publication,
            integrity: FormatIntegrity::StreamComplete(result.integrity.into()),
        })
    }
}
fn tree_basename(path: &Path, kind: AdditionalFormat) -> Result<OsString> {
    // Source basename only, never an archive member name or decoded metadata.
    // Strip the complete compound suffix when it is present.
    let suffixes: &[&str] = match kind {
        AdditionalFormat::TarGzip => &[".tar.gzip", ".tar.gz", ".tgz"],
        AdditionalFormat::TarZstd => &[".tar.zstd", ".tar.zst", ".tzst"],
        _ => &[],
    };
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_ascii_lowercase();
        if let Some(suffix) = suffixes.iter().find(|&&suffix| lower.ends_with(suffix)) {
            let base = &name[..name.len() - suffix.len()];
            if base.is_empty() {
                return Err(err("Archive needs a valid name"));
            }
            return Ok(base.into());
        }
    }
    path.file_stem()
        .filter(|name| !name.is_empty())
        .map(OsString::from)
        .ok_or_else(|| err("Archive needs a valid name"))
}
pub fn create_additional(
    inputs: &[PathBuf],
    output: &Path,
    kind: AdditionalCreate,
    control: &Control,
) -> Result<CreateResult> {
    control.check()?;
    if !kind.available() {
        return Err(err("Requested archive format is not enabled"));
    }
    match kind {
        AdditionalCreate::Rar5Store | AdditionalCreate::Rar5Compressed => {
            #[cfg(feature = "experimental-rar5-read")]
            {
                if !output.is_absolute()
                    || !output
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.len() > 4 && n.to_ascii_lowercase().ends_with(".rar"))
                {
                    return Err(err("Choose an absolute new .rar destination"));
                }
                #[cfg(feature = "experimental-rar5-compressed")]
                if kind == AdditionalCreate::Rar5Compressed {
                    return rar_create::create_rar_compressed(inputs, output, control);
                }
                rar_create::create_rar_store(inputs, output, control)
            }
            #[cfg(not(feature = "experimental-rar5-read"))]
            {
                Err(err("RAR5 creation is not enabled"))
            }
        }
        AdditionalCreate::TarUstar | AdditionalCreate::TarPax => {
            let valid = output
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| name.len() > 4 && name.to_ascii_lowercase().ends_with(".tar"));
            if !valid {
                return Err(err("Destination extension must be .tar"));
            }
            if kind == AdditionalCreate::TarPax {
                create_tar_pax(inputs, output, control)
            } else {
                create_tar(inputs, output, control)
            }
        }
        AdditionalCreate::Gzip | AdditionalCreate::Zstd => {
            let [input] = inputs else {
                return Err(err("Select exactly one regular input file"));
            };
            create_stream(
                input,
                output,
                if kind == AdditionalCreate::Gzip {
                    StreamFormat::Gzip
                } else {
                    StreamFormat::Zstd
                },
                control,
            )
        }
        AdditionalCreate::TarGzipUstar
        | AdditionalCreate::TarGzipPax
        | AdditionalCreate::TarZstdUstar
        | AdditionalCreate::TarZstdPax => {
            let format = if kind.format() == AdditionalFormat::TarGzip {
                CompoundFormat::TarGzip
            } else {
                CompoundFormat::TarZstd
            };
            let pax = matches!(
                kind,
                AdditionalCreate::TarGzipPax | AdditionalCreate::TarZstdPax
            );
            create_compound_tar(inputs, output, format, pax, control)
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rar5_read_and_creation_modes_are_independently_gated() {
        assert_eq!(
            AdditionalFormat::Rar5.capabilities().is_some(),
            cfg!(feature = "experimental-rar5-read")
        );
        assert_eq!(
            AdditionalCreate::Rar5Store.available(),
            cfg!(feature = "experimental-rar5-store")
        );
        if let Some(c) = AdditionalFormat::Rar5.capabilities() {
            assert!(c.strict_only && c.multi_member && c.preview_prefix && !c.image_preview);
            assert_eq!(c.extraction, ExtractionMode::NewDirectory);
        }
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("missing.rar");
        if !cfg!(feature = "experimental-rar5-read") {
            assert!(FormatSession::open(
                &missing,
                AdditionalFormat::Rar5,
                MODELED_RETAINED_SESSION_LIMIT,
                &Control::default()
            )
            .err()
            .unwrap()
            .to_string()
            .contains("not enabled"));
        }
        assert_eq!(
            AdditionalCreate::Rar5Compressed.available(),
            cfg!(feature = "experimental-rar5-compressed")
        );
        for mode in [
            AdditionalCreate::Rar5Store,
            AdditionalCreate::Rar5Compressed,
        ] {
            if !mode.available() {
                assert!(create_additional(&[], &missing, mode, &Control::default())
                    .unwrap_err()
                    .to_string()
                    .contains("not enabled"));
                assert!(!missing.exists());
            }
        }
    }

    #[cfg(feature = "experimental-rar5-read")]
    #[test]
    fn gated_typed_rar5_metadata_full_preview_and_strict_tree() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let original = root.join("original");
        fs::create_dir(&original).unwrap();
        fs::create_dir(original.join("empty")).unwrap();
        let payload = b"ordinary verified RAR5 member\n".repeat(4096);
        fs::write(original.join("sample.txt"), &payload).unwrap();
        for (name, mode, method) in [
            ("store.rar", AdditionalCreate::Rar5Store, 0),
            ("compressed.rar", AdditionalCreate::Rar5Compressed, 1),
        ] {
            if method == 1 && !mode.available() {
                continue;
            }
            let archive = root.join(name);
            if method == 0 {
                // Reader-only fixture does not advertise creation.
                rar_create::create_rar_store(
                    std::slice::from_ref(&original),
                    &archive,
                    &Control::default(),
                )
                .unwrap();
            } else {
                let control = Control::default();
                let created =
                    create_additional(std::slice::from_ref(&original), &archive, mode, &control)
                        .unwrap();
                assert_eq!(created.source_bytes, payload.len() as u64);
                assert_eq!(control.bytes(), payload.len() as u64);
                assert!(create_additional(
                    std::slice::from_ref(&original),
                    &archive,
                    mode,
                    &Control::default(),
                )
                .is_err());
                let wrong = root.join("wrong.zip");
                assert!(create_additional(
                    std::slice::from_ref(&original),
                    &wrong,
                    mode,
                    &Control::default(),
                )
                .is_err());
                assert!(!wrong.exists());
            }
            let original_archive = fs::read(&archive).unwrap();
            let session = FormatSession::open(
                &archive,
                AdditionalFormat::Rar5,
                MODELED_RETAINED_SESSION_LIMIT,
                &Control::default(),
            )
            .unwrap();
            assert!(session.retained_bytes() > 0);
            assert!(
                FormatSession::open(&archive, AdditionalFormat::Rar5, 1, &Control::default())
                    .is_err()
            );
            let id = session
                .with_metadata(&Control::default(), |meta| {
                    assert_eq!(meta.source_bytes, original_archive.len() as u64);
                    assert_eq!(meta.entry_count(), 3);
                    let e = (0..3)
                        .filter_map(|id| meta.entry(id))
                        .find(|entry| entry.kind == BrowserEntryKind::Regular)
                        .unwrap();
                    assert_eq!(e.rar5_method, Some(method));
                    assert_eq!(e.logical_size, Some(payload.len() as u64));
                    assert!(e.compressed_size.unwrap() > 0);
                    Ok(e.id)
                })
                .unwrap();
            let preview = session.preview(id, 257, &Control::default()).unwrap();
            assert_eq!(preview.bytes, payload[..257]);
            assert!(preview.truncated);
            assert_eq!(preview.integrity, FormatPreviewIntegrity::Rar5CrcAndSize);
            let verified = session.verify(Some(&[id]), &Control::default()).unwrap();
            assert_eq!(
                (verified.files, verified.bytes, verified.integrity),
                (1, payload.len() as u64, FormatIntegrity::Rar5CrcAndSize)
            );
            let parent = root.join(format!("parent-{name}"));
            fs::create_dir(&parent).unwrap();
            let first = session
                .extract_to_parent(None, &parent, &Control::default())
                .unwrap();
            assert_eq!(first.integrity, FormatIntegrity::Rar5CrcAndSize);
            let first_output = first.publication.destination;
            assert_eq!(
                fs::read(first_output.join("original/sample.txt")).unwrap(),
                payload
            );
            assert!(first_output.join("original/empty").is_dir());
            assert!(session
                .extract_file(id, &root.join("not-saved"), &Control::default())
                .is_err());
            assert!(!root.join("not-saved").exists());
            let cancelled = Control::default();
            cancelled.cancel();
            assert!(session.verify(None, &cancelled).is_err());
            assert_eq!(fs::read(&archive).unwrap(), original_archive);
        }
    }

    use super::*;

    fn fresh() -> Control {
        Control::default()
    }

    #[test]
    fn genuine_gzip_session_has_unknown_size_single_file_capability_and_guarded_bytes() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let input = root.join("note.txt");
        let archive = root.join("ordinary.gz");
        let payload = b"ordinary stream bytes\n";
        fs::write(&input, payload).unwrap();
        create_additional(&[input], &archive, AdditionalCreate::Gzip, &fresh()).unwrap();
        assert!(FormatSession::open(&archive, AdditionalFormat::Gzip, 0, &fresh()).is_err());
        assert!(FormatSession::open(&archive, AdditionalFormat::Gzip, 1, &fresh()).is_err());
        let session = FormatSession::open(
            &archive,
            AdditionalFormat::Gzip,
            MODELED_RETAINED_SESSION_LIMIT,
            &fresh(),
        )
        .unwrap();
        assert!(session.retained_bytes() > 1);
        let caps = session.kind().capabilities().unwrap();
        assert_eq!(caps.extraction, ExtractionMode::NewFile);
        assert!(
            !caps.multi_member && !caps.preview_prefix && !caps.image_preview && caps.strict_only
        );
        session
            .with_metadata(&fresh(), |meta| {
                assert_eq!(meta.entry_count(), 1);
                assert_eq!(meta.source_bytes, fs::metadata(&archive).unwrap().len());
                let entry = meta.entry(0).unwrap();
                assert_eq!(entry.raw_name, b"ordinary");
                assert_eq!(entry.logical_size, None);
                assert_eq!(entry.compressed_size, None);
                assert_eq!(meta.outer_integrity, None);
                assert!(meta.index.node_for_entry(0).is_some());
                assert!(meta.entry(1).is_none());
                Ok(())
            })
            .unwrap();
        let cancelled = fresh();
        cancelled.cancel();
        let result = session.with_metadata(&cancelled, |_| -> Result<()> {
            panic!("cancelled callback must not run")
        });
        assert!(result.is_err());
        assert!(session.preview(0, 4, &fresh()).is_err());
        assert!(session.verify(Some(&[1]), &fresh()).is_err());
        assert!(session.verify(Some(&[]), &fresh()).is_err());
        let verified = session.verify(Some(&[0]), &fresh()).unwrap();
        assert_eq!(verified.files, 1);
        assert_eq!(verified.bytes, payload.len() as u64);
        assert_eq!(
            verified.integrity,
            FormatIntegrity::StreamComplete(OuterIntegrity::GzipCrcAndIsize)
        );
        assert!(session.extract_to_parent(None, &root, &fresh()).is_err());
        let output = root.join("new-file.txt");
        let extracted = session.extract_file(0, &output, &fresh()).unwrap();
        assert_eq!(extracted.integrity, verified.integrity);
        assert_eq!(fs::read(&output).unwrap(), payload);
        assert!(session.extract_file(0, &output, &fresh()).is_err());
        assert_eq!(fs::read(&output).unwrap(), payload);
        assert!(session
            .extract_file(1, &root.join("unknown"), &fresh())
            .is_err());
        assert!(!root.join("unknown").exists());
    }

    #[test]
    fn tar_and_compound_boundaries_keep_tree_layout_and_outer_integrity_distinct() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let folder = root.join("folder");
        fs::create_dir(&folder).unwrap();
        fs::write(folder.join("note.txt"), b"hello").unwrap();
        fs::write(folder.join("other.txt"), b"world!").unwrap();
        let parent = root.join("selected");
        fs::create_dir(&parent).unwrap();
        for (name, create, format, outer) in [
            (
                "plain.tar",
                AdditionalCreate::TarPax,
                AdditionalFormat::Tar,
                None,
            ),
            (
                "wrapped.tar.gz",
                AdditionalCreate::TarGzipPax,
                AdditionalFormat::TarGzip,
                Some(OuterIntegrity::GzipCrcAndIsize),
            ),
        ] {
            let archive = root.join(name);
            create_additional(std::slice::from_ref(&folder), &archive, create, &fresh()).unwrap();
            let session =
                FormatSession::open(&archive, format, MODELED_RETAINED_SESSION_LIMIT, &fresh())
                    .unwrap();
            let caps = format.capabilities().unwrap();
            assert_eq!(caps.extraction, ExtractionMode::NewDirectory);
            assert!(
                caps.multi_member && caps.preview_prefix && !caps.image_preview && caps.strict_only
            );
            let id = session
                .with_metadata(&fresh(), |meta| {
                    assert_eq!(meta.entry_count(), 3);
                    assert_eq!(meta.outer_integrity, outer);
                    assert_eq!(meta.source_bytes, fs::metadata(&archive).unwrap().len());
                    let entry = (0..meta.entry_count() as u64)
                        .filter_map(|id| meta.entry(id))
                        .find(|e| e.raw_name == b"folder/note.txt")
                        .unwrap();
                    assert_eq!(entry.logical_size, Some(5));
                    assert_eq!(entry.compressed_size, None);
                    assert_eq!(entry.kind, BrowserEntryKind::Regular);
                    assert!(meta.index.node_for_entry(entry.id).is_some());
                    Ok(entry.id)
                })
                .unwrap();
            let preview = session.preview(id, 3, &fresh()).unwrap();
            assert_eq!(preview.bytes, b"hel");
            assert!(preview.truncated);
            assert_eq!(
                preview.integrity,
                FormatPreviewIntegrity::TarStructureOnly { outer }
            );
            let verified = session.verify(Some(&[id]), &fresh()).unwrap();
            assert_eq!((verified.files, verified.bytes), (1, 5));
            assert_eq!(
                verified.integrity,
                FormatIntegrity::TarStructureOnly { outer }
            );
            assert!(session
                .extract_file(id, &root.join("unsupported-save"), &fresh())
                .is_err());
            assert!(!root.join("unsupported-save").exists());
            let extracted = session
                .extract_to_parent(Some(&[id]), &parent, &fresh())
                .unwrap();
            assert_eq!(extracted.integrity, verified.integrity);
            assert_eq!(
                extracted.publication.durability,
                ExtractionDurability::SyncEachFile
            );
            let expected_leaf = if format == AdditionalFormat::Tar {
                "plain"
            } else {
                "wrapped"
            };
            assert_eq!(
                extracted.publication.destination,
                parent.join(expected_leaf)
            );
            assert_eq!(
                fs::read(extracted.publication.destination.join("folder/note.txt")).unwrap(),
                b"hello"
            );
            assert!(!extracted
                .publication
                .destination
                .join("folder/other.txt")
                .exists());
            let second = session
                .extract_to_parent(Some(&[id]), &parent, &fresh())
                .unwrap();
            assert_ne!(
                second.publication.destination,
                extracted.publication.destination
            );
            assert_eq!(
                fs::read(extracted.publication.destination.join("folder/note.txt")).unwrap(),
                b"hello"
            );
        }
    }

    #[test]
    fn compound_retained_budget_includes_actual_decoded_tar_capacity() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let input = root.join("ordinary.bin");
        let archive = root.join("large.tar.gz");
        let bytes = vec![b'A'; 1024 * 1024];
        fs::write(&input, &bytes).unwrap();
        create_additional(&[input], &archive, AdditionalCreate::TarGzipUstar, &fresh()).unwrap();
        assert!(fs::metadata(&archive).unwrap().len() < 512 * 1024);
        assert!(
            FormatSession::open(&archive, AdditionalFormat::TarGzip, 512 * 1024, &fresh()).is_err()
        );
        let s = FormatSession::open(
            &archive,
            AdditionalFormat::TarGzip,
            MODELED_RETAINED_SESSION_LIMIT,
            &fresh(),
        )
        .unwrap();
        assert!(s.retained_bytes() > bytes.len());
        let result = s.verify(None, &fresh()).unwrap();
        assert_eq!(result.bytes, bytes.len() as u64);
    }

    #[cfg(feature = "zstd-streams")]
    #[test]
    fn zstandard_feature_enables_actual_single_and_compound_services() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let input = root.join("ordinary.txt");
        fs::write(&input, b"ordinary Zstandard service").unwrap();
        for (name, create, format, expected) in [
            (
                "ordinary.zst",
                AdditionalCreate::Zstd,
                AdditionalFormat::Zstd,
                FormatIntegrity::StreamComplete(OuterIntegrity::ZstdFrameChecksum),
            ),
            (
                "ordinary.tar.zst",
                AdditionalCreate::TarZstdUstar,
                AdditionalFormat::TarZstd,
                FormatIntegrity::TarStructureOnly {
                    outer: Some(OuterIntegrity::ZstdFrameChecksum),
                },
            ),
        ] {
            let archive = root.join(name);
            create_additional(std::slice::from_ref(&input), &archive, create, &fresh()).unwrap();
            let session =
                FormatSession::open(&archive, format, MODELED_RETAINED_SESSION_LIMIT, &fresh())
                    .unwrap();
            assert_eq!(session.verify(None, &fresh()).unwrap().integrity, expected);
        }
    }

    #[cfg(not(feature = "zstd-streams"))]
    #[test]
    fn disabled_zstandard_formats_never_open_or_create() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let missing = root.join("missing.zst");
        for kind in [AdditionalFormat::Zstd, AdditionalFormat::TarZstd] {
            assert!(kind.capabilities().is_none());
            let error =
                FormatSession::open(&missing, kind, MODELED_RETAINED_SESSION_LIMIT, &fresh())
                    .err()
                    .unwrap();
            assert!(error.to_string().contains("not enabled"));
        }
        let output = root.join("new.zst");
        let error =
            create_additional(&[missing], &output, AdditionalCreate::Zstd, &fresh()).unwrap_err();
        assert!(error.to_string().contains("not enabled"));
        assert!(!output.exists());
    }
}
