//! Additive typed format contract; not yet connected to the current UI model.
//! No backend work or unsupported preview/write route is performed here.
use std::path::Path;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ArchiveKind {
    Zip,
    Tar,
    Gzip,
    Zstd,
    TarGzip,
    TarZstd,
    Rar5,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Detection {
    Known(ArchiveKind),
    LegacyZip,
    UnsupportedFormat,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CreateKind {
    Zip,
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
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OutputMode {
    NewFile,
    NewFolder,
    Both,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CreationInputs {
    OneRegularFile,
    FilesAndFolders,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OuterIntegrity {
    GzipCrcAndIsize,
    ZstdFrameChecksum,
    ZstdNoFrameChecksum,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum VerifiedIntegrity {
    ZipCrcAndSize,
    TarStructureOnly { outer: Option<OuterIntegrity> },
    StreamComplete(OuterIntegrity),
    Rar5CrcAndSize,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PreviewIntegrity {
    UnverifiedZipPrefix,
    ZipCrcAndSize,
    TarStructureOnly { outer: Option<OuterIntegrity> },
    Rar5CrcAndSize,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Capabilities {
    pub multi_member_selection: bool,
    pub output: OutputMode,
    pub creation_inputs: CreationInputs,
    pub text_or_hex_preview: bool,
    pub verified_static_image: bool,
    pub zip_presets: bool,
    pub strict_only: bool,
    pub logical_size_at_open: bool,
    pub per_member_compressed_size: bool,
}

pub fn detect(path: &Path) -> Detection {
    use ArchiveKind::*;
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return Detection::LegacyZip;
    };
    let name = name.to_ascii_lowercase();
    // Longest known compound suffix is authoritative; never retry other
    // decoders after parse failure. Unknown suffix retains old ZIP behavior.
    for (suffix, kind) in [
        (".tar.gzip", TarGzip),
        (".tar.zstd", TarZstd),
        (".tar.gz", TarGzip),
        (".tar.zst", TarZstd),
        (".tgz", TarGzip),
        (".tzst", TarZstd),
        (".gzip", Gzip),
        (".zstd", Zstd),
        (".gz", Gzip),
        (".zst", Zstd),
        (".tar", Tar),
        (".rar", Rar5),
        (".zip64", Zip),
        (".zip", Zip),
    ] {
        if name.ends_with(suffix) {
            return Detection::Known(kind);
        }
    }
    if name.ends_with(".7z") {
        Detection::UnsupportedFormat
    } else {
        Detection::LegacyZip
    }
}
pub fn capabilities(kind: ArchiveKind, zstd_enabled: bool) -> Option<Capabilities> {
    use ArchiveKind::*;
    if matches!(kind, Zstd | TarZstd) && !zstd_enabled {
        return None;
    }
    Some(match kind {
        Zip => Capabilities {
            multi_member_selection: true,
            output: OutputMode::Both,
            creation_inputs: CreationInputs::FilesAndFolders,
            text_or_hex_preview: true,
            verified_static_image: true,
            zip_presets: true,
            strict_only: false,
            logical_size_at_open: true,
            per_member_compressed_size: true,
        },
        Tar | TarGzip | TarZstd | Rar5 => Capabilities {
            multi_member_selection: true,
            output: OutputMode::NewFolder,
            creation_inputs: CreationInputs::FilesAndFolders,
            text_or_hex_preview: true,
            verified_static_image: false,
            zip_presets: false,
            strict_only: true,
            logical_size_at_open: true,
            per_member_compressed_size: kind == Rar5,
        },
        Gzip | Zstd => Capabilities {
            multi_member_selection: false,
            output: OutputMode::NewFile,
            creation_inputs: CreationInputs::OneRegularFile,
            text_or_hex_preview: false,
            verified_static_image: false,
            zip_presets: false,
            strict_only: true,
            logical_size_at_open: false,
            per_member_compressed_size: false,
        },
    })
}
pub fn creation_archive_kind(kind: CreateKind) -> ArchiveKind {
    use CreateKind::*;
    match kind {
        Zip => ArchiveKind::Zip,
        TarUstar | TarPax => ArchiveKind::Tar,
        Gzip => ArchiveKind::Gzip,
        Zstd => ArchiveKind::Zstd,
        TarGzipUstar | TarGzipPax => ArchiveKind::TarGzip,
        TarZstdUstar | TarZstdPax => ArchiveKind::TarZstd,
        Rar5Store | Rar5Compressed => ArchiveKind::Rar5,
    }
}
pub fn verification_label(status: VerifiedIntegrity) -> &'static str {
    use OuterIntegrity::*;
    use VerifiedIntegrity::*;
    match status {
        ZipCrcAndSize => crate::i18n::tr(crate::i18n::Key::K431),
        Rar5CrcAndSize => crate::i18n::tr(crate::i18n::Key::K432),
        TarStructureOnly { outer: None } => crate::i18n::tr(crate::i18n::Key::K433),
        TarStructureOnly {
            outer: Some(GzipCrcAndIsize),
        } => crate::i18n::tr(crate::i18n::Key::K350),
        TarStructureOnly {
            outer: Some(ZstdFrameChecksum),
        } => crate::i18n::tr(crate::i18n::Key::K351),
        TarStructureOnly {
            outer: Some(ZstdNoFrameChecksum),
        } => crate::i18n::tr(crate::i18n::Key::K352),
        StreamComplete(GzipCrcAndIsize) => crate::i18n::tr(crate::i18n::Key::K434),
        StreamComplete(ZstdFrameChecksum) => crate::i18n::tr(crate::i18n::Key::K353),
        StreamComplete(ZstdNoFrameChecksum) => crate::i18n::tr(crate::i18n::Key::K354),
    }
}

pub fn archive_label(kind: ArchiveKind) -> &'static str {
    match kind {
        ArchiveKind::Zip => "ZIP / ZIP64",
        ArchiveKind::Tar => "TAR",
        ArchiveKind::Gzip => "GZIP",
        ArchiveKind::Zstd => "Zstandard",
        ArchiveKind::TarGzip => "TAR.GZ",
        ArchiveKind::TarZstd => "TAR.ZST",
        ArchiveKind::Rar5 => "RAR5",
    }
}
pub fn create_label(kind: CreateKind) -> &'static str {
    match kind {
        CreateKind::Zip => "ZIP / ZIP64",
        CreateKind::TarUstar => "TAR (USTAR)",
        CreateKind::TarPax => "TAR (PAX)",
        CreateKind::Gzip => "GZIP",
        CreateKind::Zstd => "Zstandard",
        CreateKind::TarGzipUstar => "TAR.GZ (USTAR)",
        CreateKind::TarGzipPax => "TAR.GZ (PAX)",
        CreateKind::TarZstdUstar => "TAR.ZST (USTAR)",
        CreateKind::TarZstdPax => "TAR.ZST (PAX)",
        CreateKind::Rar5Store => crate::i18n::tr(crate::i18n::Key::K049),
        CreateKind::Rar5Compressed => crate::i18n::tr(crate::i18n::Key::K456),
    }
}
pub fn create_suffix(kind: CreateKind) -> &'static str {
    match creation_archive_kind(kind) {
        ArchiveKind::Zip => ".zip",
        ArchiveKind::Tar => ".tar",
        ArchiveKind::Gzip => ".gz",
        ArchiveKind::Zstd => ".zst",
        ArchiveKind::TarGzip => ".tar.gz",
        ArchiveKind::TarZstd => ".tar.zst",
        ArchiveKind::Rar5 => ".rar",
    }
}
pub fn verification_status_ru(integrity: VerifiedIntegrity) -> &'static str {
    use OuterIntegrity::*;
    use VerifiedIntegrity::*;
    match integrity {
        ZipCrcAndSize => crate::i18n::tr(crate::i18n::Key::K355),
        Rar5CrcAndSize => crate::i18n::tr(crate::i18n::Key::K356),
        TarStructureOnly { outer: None } => crate::i18n::tr(crate::i18n::Key::K357),
        TarStructureOnly {
            outer: Some(GzipCrcAndIsize),
        } => crate::i18n::tr(crate::i18n::Key::K358),
        TarStructureOnly {
            outer: Some(ZstdFrameChecksum),
        } => crate::i18n::tr(crate::i18n::Key::K359),
        TarStructureOnly {
            outer: Some(ZstdNoFrameChecksum),
        } => crate::i18n::tr(crate::i18n::Key::K360),
        StreamComplete(GzipCrcAndIsize) => crate::i18n::tr(crate::i18n::Key::K361),
        StreamComplete(ZstdFrameChecksum) => crate::i18n::tr(crate::i18n::Key::K362),
        StreamComplete(ZstdNoFrameChecksum) => crate::i18n::tr(crate::i18n::Key::K363),
    }
}
pub fn preview_status_ru(integrity: PreviewIntegrity) -> &'static str {
    match integrity {
        PreviewIntegrity::UnverifiedZipPrefix => crate::i18n::tr(crate::i18n::Key::K364),
        PreviewIntegrity::ZipCrcAndSize => crate::i18n::tr(crate::i18n::Key::K365),
        PreviewIntegrity::Rar5CrcAndSize => crate::i18n::tr(crate::i18n::Key::K366),
        PreviewIntegrity::TarStructureOnly { outer: None } => {
            crate::i18n::tr(crate::i18n::Key::K367)
        }
        PreviewIntegrity::TarStructureOnly {
            outer: Some(OuterIntegrity::GzipCrcAndIsize),
        } => crate::i18n::tr(crate::i18n::Key::K368),
        PreviewIntegrity::TarStructureOnly {
            outer: Some(OuterIntegrity::ZstdFrameChecksum),
        } => crate::i18n::tr(crate::i18n::Key::K369),
        PreviewIntegrity::TarStructureOnly {
            outer: Some(OuterIntegrity::ZstdNoFrameChecksum),
        } => crate::i18n::tr(crate::i18n::Key::K370),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn longest_suffix_and_legacy_zip_fallback() {
        use ArchiveKind::*;
        for (path, kind) in [
            ("backup.TAR.GZ", TarGzip),
            ("x.tar.GZIP", TarGzip),
            ("x.TGZ", TarGzip),
            ("x.tar.ZST", TarZstd),
            ("x.TAR.ZSTD", TarZstd),
            ("x.tzst", TarZstd),
            ("data.gz", Gzip),
            ("data.GZIP", Gzip),
            ("data.zst", Zstd),
            ("data.zstd", Zstd),
            ("data.tar", Tar),
            ("data.zip", Zip),
            ("data.zip64", Zip),
        ] {
            assert_eq!(detect(Path::new(path)), Detection::Known(kind));
        }
        assert_eq!(detect(Path::new("archive.noext")), Detection::LegacyZip);
        assert_eq!(detect(Path::new("archive.rar")), Detection::Known(Rar5));
        assert_eq!(
            detect(Path::new("archive.7z")),
            Detection::UnsupportedFormat
        );
    }
    #[test]
    fn no_false_ui_options() {
        use ArchiveKind::*;
        for kind in [Zstd, TarZstd] {
            assert!(capabilities(kind, false).is_none());
        }
        for kind in [Gzip, Zstd] {
            let c = capabilities(kind, true).unwrap();
            assert_eq!(c.output, OutputMode::NewFile);
            assert_eq!(c.creation_inputs, CreationInputs::OneRegularFile);
            assert!(
                !c.multi_member_selection
                    && !c.text_or_hex_preview
                    && !c.verified_static_image
                    && !c.zip_presets
            );
            assert!(c.strict_only && !c.logical_size_at_open && !c.per_member_compressed_size);
        }
        for kind in [Tar, TarGzip, TarZstd] {
            let c = capabilities(kind, true).unwrap();
            assert_eq!(c.output, OutputMode::NewFolder);
            assert!(c.multi_member_selection && c.text_or_hex_preview && c.strict_only);
            assert!(!c.verified_static_image && !c.zip_presets && !c.per_member_compressed_size);
        }
        let c = capabilities(Zip, false).unwrap();
        assert_eq!(c.output, OutputMode::Both);
        assert!(
            c.zip_presets
                && c.verified_static_image
                && c.per_member_compressed_size
                && !c.strict_only
        );
    }
    #[test]
    fn integrity_labels_never_fabricate_checksum() {
        use OuterIntegrity::*;
        use VerifiedIntegrity::*;
        let plain = verification_label(TarStructureOnly { outer: None });
        assert!(plain.contains("no per-file checksum"));
        assert!(!plain.contains("CRC"));
        let missing = verification_label(TarStructureOnly {
            outer: Some(ZstdNoFrameChecksum),
        });
        assert!(missing.contains("without checksum") && missing.contains("no per-file checksum"));
        assert!(!missing.contains("verified"));
        let stream = verification_label(StreamComplete(ZstdNoFrameChecksum));
        assert!(stream.contains("no checksum present"));
        assert!(!stream.contains("verified"));
        assert!(verification_label(TarStructureOnly {
            outer: Some(GzipCrcAndIsize)
        })
        .contains("Outer GZIP"));
    }
}

use std::path::PathBuf;

/// Model-independent typed event contract for the future dispatcher.
/// Existing ZIP Request and cache continue to use their existing paths.
/// Availability is supplied by the actual backend, not the UI build.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct FormatCatalog {
    pub additional_enabled: bool,
    pub zstd_enabled: bool,
    pub rar5_read_enabled: bool,
    pub rar5_store_enabled: bool,
    pub rar5_compressed_enabled: bool,
}
impl FormatCatalog {
    pub fn accepts(&self, kind: ArchiveKind) -> bool {
        (kind == ArchiveKind::Zip || self.additional_enabled)
            && (kind != ArchiveKind::Rar5 || self.rar5_read_enabled)
            && capabilities(kind, self.zstd_enabled).is_some()
    }
    pub fn accepts_create(self, kind: CreateKind) -> bool {
        self.accepts(creation_archive_kind(kind))
            && match kind {
                CreateKind::Rar5Store => self.rar5_store_enabled,
                CreateKind::Rar5Compressed => {
                    self.rar5_store_enabled && self.rar5_compressed_enabled
                }
                _ => true,
            }
    }
    pub fn capabilities(self, kind: ArchiveKind) -> Option<Capabilities> {
        self.accepts(kind)
            .then(|| capabilities(kind, self.zstd_enabled))
            .flatten()
    }
    /// Native archive chooser filters only currently enabled filename types.
    /// This is presentation, not a format/identity authority; the backend
    /// still performs its full independent open and validation.
    pub fn picker_extensions(self) -> Vec<&'static str> {
        let mut extensions = vec!["zip", "zip64"];
        if self.additional_enabled {
            extensions.extend(["tar", "gz", "gzip", "tgz"]);
            if self.zstd_enabled {
                extensions.extend(["zst", "zstd", "tzst"]);
            }
            if self.rar5_read_enabled {
                extensions.push("rar");
            }
        }
        extensions
    }
    pub fn picker_accepts(self, path: &Path) -> bool {
        matches!(detect(path), Detection::Known(kind) if self.accepts(kind))
    }
    pub fn open_kind(self, path: &Path) -> Option<ArchiveKind> {
        let kind = match detect(path) {
            Detection::Known(kind) => kind,
            Detection::LegacyZip => ArchiveKind::Zip,
            Detection::UnsupportedFormat => return None,
        };
        self.accepts(kind).then_some(kind)
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FormatOpened {
    pub session: u64,
    pub kind: ArchiveKind,
    pub source_bytes: Option<u64>,
    pub entry_count: usize,
    pub capabilities: Capabilities,
}
impl FormatOpened {
    pub fn valid_for(&self, catalog: FormatCatalog) -> bool {
        self.session != 0
            && self.entry_count
                <= if self.kind == ArchiveKind::Rar5 {
                    100_000
                } else {
                    1_000_000
                }
            && (self.kind == ArchiveKind::Zip || self.source_bytes.is_some())
            && catalog.capabilities(self.kind) == Some(self.capabilities)
            && (!matches!(self.kind, ArchiveKind::Gzip | ArchiveKind::Zstd)
                || self.entry_count == 1)
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdditionalCreateIntent {
    pub kind: CreateKind,
    pub inputs: Vec<PathBuf>,
    pub output: PathBuf,
}
impl AdditionalCreateIntent {
    pub fn valid_for(&self, catalog: FormatCatalog) -> bool {
        if self.kind == CreateKind::Zip
            || !catalog.accepts_create(self.kind)
            || self.output.as_os_str().is_empty()
            || self.inputs.is_empty()
        {
            return false;
        }
        let archive_kind = creation_archive_kind(self.kind);
        if detect(&self.output) != Detection::Known(archive_kind)
            || !self.output.is_absolute()
            || self
                .inputs
                .iter()
                .any(|path| !path.is_absolute() || path == &self.output)
        {
            return false;
        }
        let Some(caps) = catalog.capabilities(archive_kind) else {
            return false;
        };
        caps.creation_inputs != CreationInputs::OneRegularFile || self.inputs.len() == 1
    }
}
pub fn integrity_matches(kind: ArchiveKind, integrity: VerifiedIntegrity) -> bool {
    use ArchiveKind::*;
    use OuterIntegrity::*;
    use VerifiedIntegrity::*;
    matches!(
        (kind, integrity),
        (Zip, ZipCrcAndSize)
            | (Rar5, Rar5CrcAndSize)
            | (Tar, TarStructureOnly { outer: None })
            | (
                TarGzip,
                TarStructureOnly {
                    outer: Some(GzipCrcAndIsize)
                }
            )
            | (
                TarZstd,
                TarStructureOnly {
                    outer: Some(ZstdFrameChecksum | ZstdNoFrameChecksum)
                }
            )
            | (Gzip, StreamComplete(GzipCrcAndIsize))
            | (
                Zstd,
                StreamComplete(ZstdFrameChecksum | ZstdNoFrameChecksum)
            )
    )
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct FormatVerified {
    pub session: u64,
    pub files: usize,
    pub bytes: u64,
    pub integrity: VerifiedIntegrity,
}
impl FormatVerified {
    pub fn valid_for(self, opened: &FormatOpened) -> bool {
        self.session == opened.session
            && self.files <= opened.entry_count
            && (!matches!(opened.kind, ArchiveKind::Gzip | ArchiveKind::Zstd) || self.files == 1)
            && integrity_matches(opened.kind, self.integrity)
    }
}
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FormatExtracted {
    pub session: u64,
    pub output: PathBuf,
    pub mode: OutputMode,
    pub bytes: u64,
    pub integrity: VerifiedIntegrity,
}
impl FormatExtracted {
    pub fn valid_for(&self, opened: &FormatOpened) -> bool {
        let mode_ok = matches!(
            (opened.capabilities.output, self.mode),
            (
                OutputMode::Both,
                OutputMode::NewFile | OutputMode::NewFolder
            ) | (OutputMode::NewFile, OutputMode::NewFile)
                | (OutputMode::NewFolder, OutputMode::NewFolder)
        );
        self.session == opened.session
            && !self.output.as_os_str().is_empty()
            && mode_ok
            && integrity_matches(opened.kind, self.integrity)
    }
}

#[cfg(test)]
mod event_tests {
    use super::*;
    #[test]
    fn typed_events_reject_stale_session_wrong_checksum_and_unsupported_output() {
        let catalog = FormatCatalog {
            additional_enabled: true,
            zstd_enabled: true,
            ..FormatCatalog::default()
        };
        let opened = FormatOpened {
            session: 7,
            kind: ArchiveKind::TarZstd,
            source_bytes: Some(123),
            entry_count: 2,
            capabilities: capabilities(ArchiveKind::TarZstd, true).unwrap(),
        };
        assert!(opened.valid_for(catalog));
        assert!(!opened.valid_for(FormatCatalog {
            additional_enabled: true,
            zstd_enabled: false,
            ..FormatCatalog::default()
        }));
        let mut verified = FormatVerified {
            session: 7,
            files: 1,
            bytes: 5,
            integrity: VerifiedIntegrity::TarStructureOnly {
                outer: Some(OuterIntegrity::ZstdNoFrameChecksum),
            },
        };
        assert!(verified.valid_for(&opened));
        verified.session = 8;
        assert!(!verified.valid_for(&opened));
        verified.session = 7;
        verified.integrity = VerifiedIntegrity::ZipCrcAndSize;
        assert!(!verified.valid_for(&opened));
        let mut extracted = FormatExtracted {
            session: 7,
            output: "selected".into(),
            mode: OutputMode::NewFolder,
            bytes: 5,
            integrity: VerifiedIntegrity::TarStructureOnly {
                outer: Some(OuterIntegrity::ZstdNoFrameChecksum),
            },
        };
        assert!(extracted.valid_for(&opened));
        extracted.mode = OutputMode::NewFile;
        assert!(!extracted.valid_for(&opened));
    }
    #[test]
    fn stream_create_intent_rejects_multiple_and_disabled_formats() {
        let mut request = AdditionalCreateIntent {
            kind: CreateKind::Zstd,
            inputs: vec![
                std::env::temp_dir().join("one"),
                std::env::temp_dir().join("two"),
            ],
            output: std::env::temp_dir().join("new.zst"),
        };
        assert!(!request.valid_for(FormatCatalog {
            additional_enabled: true,
            zstd_enabled: true,
            ..FormatCatalog::default()
        }));
        request.inputs.pop();
        assert!(request.valid_for(FormatCatalog {
            additional_enabled: true,
            zstd_enabled: true,
            ..FormatCatalog::default()
        }));
        assert!(!request.valid_for(FormatCatalog {
            additional_enabled: true,
            zstd_enabled: false,
            ..FormatCatalog::default()
        }));
        request.kind = CreateKind::Zip;
        assert!(!request.valid_for(FormatCatalog {
            additional_enabled: true,
            zstd_enabled: true,
            ..FormatCatalog::default()
        }));
    }
}

#[cfg(test)]
mod picker_filter_tests {
    use super::*;
    #[test]
    fn rar5_reader_picker_and_store_gate_are_independent() {
        let mut catalog = FormatCatalog {
            additional_enabled: true,
            ..FormatCatalog::default()
        };
        let path = Path::new("ordinary.RAR");
        assert_eq!(detect(path), Detection::Known(ArchiveKind::Rar5));
        assert!(!catalog.picker_accepts(path));
        assert!(!catalog.accepts_create(CreateKind::Rar5Store));
        catalog.rar5_store_enabled = true;
        assert!(!catalog.accepts_create(CreateKind::Rar5Store));
        catalog.rar5_read_enabled = true;
        assert!(catalog.picker_accepts(path));
        assert!(catalog.accepts_create(CreateKind::Rar5Store));
        let caps = catalog.capabilities(ArchiveKind::Rar5).unwrap();
        assert!(caps.strict_only && caps.multi_member_selection && caps.per_member_compressed_size);
        assert!(!caps.verified_static_image && !caps.zip_presets);
        catalog.rar5_store_enabled = false;
        assert!(catalog.picker_accepts(path));
        assert!(!catalog.accepts_create(CreateKind::Rar5Store));
    }
    #[test]
    fn rar5_compressed_creation_requires_all_gates_and_exact_rar_suffix() {
        let mut catalog = FormatCatalog {
            additional_enabled: true,
            ..FormatCatalog::default()
        };
        catalog.rar5_compressed_enabled = true;
        assert!(!catalog.accepts_create(CreateKind::Rar5Compressed));
        catalog.rar5_read_enabled = true;
        assert!(!catalog.accepts_create(CreateKind::Rar5Compressed));
        catalog.rar5_store_enabled = true;
        assert!(catalog.accepts_create(CreateKind::Rar5Compressed));
        assert!(catalog.accepts_create(CreateKind::Rar5Store));
        let mut intent = AdditionalCreateIntent {
            kind: CreateKind::Rar5Compressed,
            inputs: vec![std::env::temp_dir().join("ordinary.txt")],
            output: std::env::temp_dir().join("new.rar"),
        };
        assert!(intent.valid_for(catalog));
        intent.output.set_extension("zip");
        assert!(!intent.valid_for(catalog));
        catalog.rar5_compressed_enabled = false;
        assert!(catalog.accepts_create(CreateKind::Rar5Store));
        assert!(!catalog.accepts_create(CreateKind::Rar5Compressed));
    }
    #[test]
    fn native_picker_exposes_only_enabled_archive_suffixes() {
        let zip = FormatCatalog::default();
        assert_eq!(zip.picker_extensions(), vec!["zip", "zip64"]);
        assert!(zip.picker_accepts(Path::new("Sample.ZIP")));
        assert!(!zip.picker_accepts(Path::new("ordinary.txt")));
        assert!(!zip.picker_accepts(Path::new("sample.rar")));
        let expanded = FormatCatalog {
            additional_enabled: true,
            zstd_enabled: false,
            ..FormatCatalog::default()
        };
        assert!(expanded.picker_accepts(Path::new("A.TAR.GZ")));
        assert!(!expanded.picker_accepts(Path::new("A.tar.zst")));
        let zstd = FormatCatalog {
            additional_enabled: true,
            zstd_enabled: true,
            ..FormatCatalog::default()
        };
        assert!(zstd.picker_accepts(Path::new("A.tar.zst")));
    }
}
