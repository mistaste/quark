use crate::{ErrorKind, UiError};
use std::{ffi::OsString, path::PathBuf};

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
