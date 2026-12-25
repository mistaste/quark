use crate::{ErrorKind, UiError};
use std::{ffi::OsString, path::PathBuf};

/// Startup actions for an explicitly invoked Explorer verb. Paths remain native
/// OsStrings and never pass through a command shell.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum StartupAction {
    Open(PathBuf),
    ExtractToFolder(PathBuf),
    Compress(Vec<PathBuf>),
}

pub fn startup_action(
    args: impl IntoIterator<Item = OsString>,
) -> Result<Option<StartupAction>, UiError> {
    let mut args = args.into_iter();
    let Some(verb) = args.next() else {
        return Ok(None);
    };
    let invalid = || UiError::new(ErrorKind::Invalid, "Invalid Quark startup action");
    if verb == "--open" {
        let path = args.next().filter(|p| !p.is_empty()).ok_or_else(invalid)?;
        if args.next().is_some() {
            return Err(invalid());
        }
        let path = PathBuf::from(path);
        crate::validate_input_size_paths(std::slice::from_ref(&path))?;
        return Ok(Some(StartupAction::Open(path)));
    }
    if verb != "--extract-to-folder" && verb != "--compress" {
        return Err(invalid());
    }
    let paths: Vec<PathBuf> = args
        .by_ref()
        .take(crate::INPUT_SIZE_PATH_LIMIT + 1)
        .map(PathBuf::from)
        .collect();
    if paths.is_empty() {
        return Err(invalid());
    }
    crate::validate_input_size_paths(&paths)?;
    if verb == "--extract-to-folder" && paths.len() == 1 {
        Ok(Some(StartupAction::ExtractToFolder(
            paths.into_iter().next().ok_or_else(invalid)?,
        )))
    } else if verb == "--compress" {
        Ok(Some(StartupAction::Compress(paths)))
    } else {
        Err(invalid())
    }
}

/// Accept no arguments or one literal path following --open. The program name
/// must already have been removed. Never split or interpret the supplied path.
pub fn startup_path(args: impl IntoIterator<Item = OsString>) -> Result<Option<PathBuf>, UiError> {
    let mut args = args.into_iter();
    let Some(first) = args.next() else {
        return Ok(None);
    };
    if first != "--open" {
        return Err(UiError::new(
            ErrorKind::Invalid,
            "Usage: Quark [--open <archive path>]",
        ));
    }
    let path = args.next().filter(|p| !p.is_empty());
    if path.is_none() || args.next().is_some() {
        return Err(UiError::new(
            ErrorKind::Invalid,
            "Provide exactly one archive path",
        ));
    }
    Ok(path.map(PathBuf::from))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_actions_are_literal_and_bounded() {
        let path = if cfg!(windows) {
            PathBuf::from(r"C:\a b\--literal.zip")
        } else {
            PathBuf::from("/a b/--literal.zip")
        };
        let args = |verb: &str| [OsString::from(verb), path.clone().into_os_string()];
        assert_eq!(
            startup_action(args("--extract-to-folder")).unwrap(),
            Some(StartupAction::ExtractToFolder(path.clone()))
        );
        assert_eq!(
            startup_action(args("--compress")).unwrap(),
            Some(StartupAction::Compress(vec![path]))
        );
        assert!(
            startup_action([OsString::from("--compress"), OsString::from("--literal")]).is_err()
        );
        assert!(startup_action([OsString::from("--extract-here")]).is_err());
        assert!(startup_action([OsString::from("--compress")]).is_err());
        assert!(startup_action([OsString::from("--open"), OsString::from("--literal")]).is_err());
    }

    #[test]
    fn accepts_one_literal_unicode_path_with_spaces() {
        assert_eq!(
            startup_path([OsString::from("--open"), OsString::from("a b/архив.zip")]).unwrap(),
            Some(PathBuf::from("a b/архив.zip"))
        );
        assert!(startup_path(Vec::<OsString>::new()).unwrap().is_none());
    }

    #[test]
    fn rejects_unexpected_or_ambiguous_arguments() {
        assert!(startup_path([OsString::from("x.zip")]).is_err());
        assert!(startup_path([OsString::from("--open")]).is_err());
        assert!(startup_path([
            OsString::from("--open"),
            OsString::from("a.zip"),
            OsString::from("b.zip")
        ])
        .is_err());
        assert!(startup_path([OsString::from("--open"), OsString::new()]).is_err());
    }

    #[test]
    fn path_is_not_interpreted_as_an_option_or_command() {
        assert_eq!(
            startup_path([OsString::from("--open"), OsString::from("--literal")]).unwrap(),
            Some(PathBuf::from("--literal"))
        );
    }
}
