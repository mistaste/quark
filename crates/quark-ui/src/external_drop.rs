//! Classify only paths explicitly dropped by the user. These observations are
//! informational; the normal backend still performs authoritative source checks.
use crate::{
    format_contract::{detect, Detection, FormatCatalog},
    ErrorKind, UiError,
};
use std::{fs, path::PathBuf};

#[derive(Debug, Eq, PartialEq)]
pub(crate) enum DropIntent {
    Open(PathBuf),
    Create(Vec<(PathBuf, bool)>),
}

/// At most 64 paths; no recursive scan, opening, extraction or archive creation.
pub(crate) fn classify(
    paths: Vec<PathBuf>,
    catalog: FormatCatalog,
    into_create: bool,
) -> Result<DropIntent, UiError> {
    if paths.is_empty() {
        return Err(UiError::new(
            ErrorKind::Invalid,
            "Drop files or folders to Quark",
        ));
    }
    crate::validate_input_size_paths(&paths)?;
    let mut selected = Vec::with_capacity(paths.len());
    for path in paths {
        let meta = fs::symlink_metadata(&path)
            .map_err(|_| UiError::new(ErrorKind::Io, "Could not inspect a dropped item"))?;
        #[cfg(windows)]
        let reparse = {
            use std::os::windows::fs::MetadataExt;
            meta.file_attributes() & 0x400 != 0
        };
        #[cfg(not(windows))]
        let reparse = meta.file_type().is_symlink();
        if reparse || !(meta.is_file() || meta.is_dir()) {
            return Err(UiError::new(
                ErrorKind::Invalid,
                "Dropped items must be ordinary files or folders",
            ));
        }
        selected.push((path, meta.is_dir()));
    }
    route(selected, catalog, into_create)
}

/// Check the exact combined draft without allocating a second path list.
pub(crate) fn validate_merge(
    existing: &[PathBuf],
    incoming: &[(PathBuf, bool)],
) -> Result<(), UiError> {
    crate::validate_input_size_paths(existing)?;
    let mut count = existing.len();
    let mut bytes: usize = existing
        .iter()
        .map(|p| p.as_os_str().as_encoded_bytes().len())
        .sum();
    for (path, _) in incoming {
        if !existing.contains(path) {
            count = count.checked_add(1).ok_or_else(merge_budget)?;
            bytes = bytes
                .checked_add(path.as_os_str().as_encoded_bytes().len())
                .ok_or_else(merge_budget)?;
            if count > crate::INPUT_SIZE_PATH_LIMIT || bytes > crate::INPUT_SIZE_PATH_BYTES {
                return Err(merge_budget());
            }
        }
    }
    Ok(())
}

fn merge_budget() -> UiError {
    UiError::new(ErrorKind::Invalid, "Combined selected path budget exceeded")
}

fn route(
    mut selected: Vec<(PathBuf, bool)>,
    catalog: FormatCatalog,
    into_create: bool,
) -> Result<DropIntent, UiError> {
    // Within an explicit Create surface, even an archive is an ordinary
    // input file. Never open it or change the chosen format.
    if into_create {
        return Ok(DropIntent::Create(selected));
    }
    if let [(path, false)] = selected.as_slice() {
        match detect(path) {
            Detection::Known(kind) if catalog.accepts(kind) => return Ok(DropIntent::Open(selected.remove(0).0)),
            Detection::Known(_) | Detection::UnsupportedFormat => return Err(UiError::new(ErrorKind::Invalid, "This archive format is unavailable. Use Create to include it as an ordinary input.")),
            Detection::LegacyZip => {}
        }
    }
    Ok(DropIntent::Create(selected))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn supported_archive_folder_and_mixed_routing() {
        let catalog = FormatCatalog::default();
        let input = |name: &str, folder| vec![(PathBuf::from(name), folder)];
        assert_eq!(
            route(input("a.ZIP", false), catalog, false).unwrap(),
            DropIntent::Open(PathBuf::from("a.ZIP"))
        );
        assert_eq!(
            route(input("a.zip", true), catalog, false).unwrap(),
            DropIntent::Create(input("a.zip", true))
        );
        assert_eq!(
            route(input("a.txt", false), catalog, false).unwrap(),
            DropIntent::Create(input("a.txt", false))
        );
        assert!(route(input("a.rar", false), catalog, false).is_err());
        assert!(route(input("a.zst", false), catalog, false).is_err());
        let enabled = FormatCatalog {
            additional_enabled: true,
            zstd_enabled: true,
            ..FormatCatalog::default()
        };
        assert_eq!(
            route(input("a.zst", false), enabled, false).unwrap(),
            DropIntent::Open(PathBuf::from("a.zst"))
        );
        let mixed = vec![(PathBuf::from("a.zip"), false), (PathBuf::from("b"), true)];
        assert_eq!(
            route(mixed.clone(), catalog, false).unwrap(),
            DropIntent::Create(mixed)
        );
    }
    #[test]
    fn explicit_create_surface_keeps_single_archive_as_input() {
        let catalog = FormatCatalog::default();
        for name in ["ordinary.zip", "unavailable.rar", "notes.txt"] {
            let items = vec![(PathBuf::from(name), false)];
            assert_eq!(
                route(items.clone(), catalog, true).unwrap(),
                DropIntent::Create(items)
            );
        }
    }
    #[test]
    fn rejects_empty_relative_and_duplicate_input() {
        let catalog = FormatCatalog::default();
        assert!(classify(vec![], catalog, false).is_err());
        assert!(classify(vec![PathBuf::from("relative.zip")], catalog, false).is_err());
        let path = std::env::temp_dir().join("unused.zip");
        assert!(classify(vec![path.clone(), path], catalog, false).is_err());
    }
    #[test]
    fn classifies_actual_ordinary_test_executable_and_parent() {
        let catalog = FormatCatalog::default();
        let executable = std::env::current_exe().unwrap();
        let parent = executable.parent().unwrap().to_path_buf();
        assert_eq!(
            classify(vec![executable.clone()], catalog, false).unwrap(),
            DropIntent::Create(vec![(executable, false)])
        );
        assert_eq!(
            classify(vec![parent.clone()], catalog, false).unwrap(),
            DropIntent::Create(vec![(parent, true)])
        );
    }
    #[test]
    fn merge_budget_does_not_allow_more_than_limit() {
        let mut existing = Vec::new();
        let root = std::env::temp_dir();
        for i in 0..crate::INPUT_SIZE_PATH_LIMIT {
            existing.push(root.join(i.to_string()));
        }
        assert!(validate_merge(&existing, &[(root.join("new"), false)]).is_err());
        assert!(validate_merge(&existing, &[(existing[0].clone(), false)]).is_ok());
    }
}
