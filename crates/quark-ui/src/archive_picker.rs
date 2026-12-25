//! Native Open-only archive filter, distinct from the unchanged Create picker.
use crate::{format_contract::FormatCatalog, ErrorKind, UiError};
use futures_channel::oneshot;
use std::path::PathBuf;

type PickResult = Result<Option<PathBuf>, UiError>;
type PickReceiver = oneshot::Receiver<PickResult>;

fn accepted(path: PathBuf, catalog: FormatCatalog) -> PickResult {
    if !path.is_absolute()
        || path.as_os_str().as_encoded_bytes().contains(&0)
        || !catalog.picker_accepts(&path)
    {
        Err(UiError::new(
            ErrorKind::Unsupported,
            crate::i18n::source(crate::i18n::Key::K371),
        ))
    } else {
        Ok(Some(path))
    }
}

#[cfg(target_os = "macos")]
pub(super) fn prompt(catalog: FormatCatalog) -> PickReceiver {
    use block2::RcBlock;
    use objc2::MainThreadMarker;
    use objc2_app_kit::{NSModalResponse, NSModalResponseCancel, NSModalResponseOK, NSOpenPanel};
    use objc2_foundation::{NSArray, NSString};
    use std::{cell::RefCell, ffi::CStr, ffi::OsString, os::unix::ffi::OsStringExt};
    let (tx, rx) = oneshot::channel();
    let Some(mtm) = MainThreadMarker::new() else {
        let _ = tx.send(Err(UiError::new(
            ErrorKind::Internal,
            crate::i18n::source(crate::i18n::Key::K372),
        )));
        return rx;
    };
    let panel = NSOpenPanel::openPanel(mtm);
    panel.setMessage(Some(&NSString::from_str(crate::i18n::tr(
        crate::i18n::Key::K371,
    ))));
    panel.setCanChooseDirectories(false);
    panel.setCanChooseFiles(true);
    panel.setAllowsMultipleSelection(false);
    panel.setResolvesAliases(false);
    let extensions: Vec<_> = catalog
        .picker_extensions()
        .into_iter()
        .map(NSString::from_str)
        .collect();
    let types = NSArray::from_retained_slice(&extensions);
    // This documented compatibility property works with the existing pinned
    // AppKit bindings and deployment targets; it enables only listed types.
    #[allow(deprecated)]
    panel.setAllowedFileTypes(Some(&types));
    let selected_panel = panel.clone();
    let tx = RefCell::new(Some(tx));
    let completion = RcBlock::new(move |response: NSModalResponse| {
        let result = if response == NSModalResponseCancel {
            Ok(None)
        } else if response == NSModalResponseOK {
            let urls = selected_panel.URLs();
            if urls.count() != 1 {
                Err(UiError::new(
                    ErrorKind::Invalid,
                    crate::i18n::source(crate::i18n::Key::K373),
                ))
            } else {
                let url = urls.objectAtIndex(0);
                if !url.isFileURL() {
                    Err(UiError::new(
                        ErrorKind::Invalid,
                        crate::i18n::source(crate::i18n::Key::K374),
                    ))
                } else {
                    // The retained NSURL owns its file-system representation,
                    // which is a native NUL-terminated C string. Copy before drop.
                    let bytes = unsafe { CStr::from_ptr(url.fileSystemRepresentation().as_ptr()) }
                        .to_bytes()
                        .to_vec();
                    accepted(PathBuf::from(OsString::from_vec(bytes)), catalog)
                }
            }
        } else {
            Err(UiError::new(
                ErrorKind::Io,
                crate::i18n::source(crate::i18n::Key::K375),
            ))
        };
        if let Some(tx) = tx.borrow_mut().take() {
            let _ = tx.send(result);
        }
    });
    panel.beginWithCompletionHandler(&completion);
    rx
}

#[cfg(target_os = "windows")]
pub(super) fn prompt(catalog: FormatCatalog) -> PickReceiver {
    let (tx, rx) = oneshot::channel();
    // The dedicated STA owns the COM dialog and its resources; no UI-thread
    // synchronous Show or filesystem scan.
    let _ = std::thread::Builder::new()
        .name("quark-archive-picker".into())
        .spawn(move || {
            let _ = tx.send(windows_pick(catalog));
        });
    rx
}

#[cfg(target_os = "windows")]
fn windows_pick(catalog: FormatCatalog) -> PickResult {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows::{
        core::{HRESULT, PCWSTR, PWSTR},
        Win32::{
            System::Com::{
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize,
                CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
            },
            UI::Shell::{
                Common::COMDLG_FILTERSPEC, FileOpenDialog, IFileOpenDialog, FOS_FILEMUSTEXIST,
                FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_NODEREFERENCELINKS, FOS_PATHMUSTEXIST,
                SIGDN_FILESYSPATH,
            },
        },
    };
    let error = |e: windows::core::Error| UiError::new(ErrorKind::Io, e.to_string());
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() }
        }
    }
    struct ShellString(PWSTR);
    impl Drop for ShellString {
        fn drop(&mut self) {
            unsafe { CoTaskMemFree(Some(self.0 .0.cast())) }
        }
    }
    // Every COM interface, UTF-16 filter buffer, and allocated result is retained
    // on this STA for its documented lifetime. FOS_FORCEFILESYSTEM refuses
    // virtual shell objects; no current-directory changes or link dereference.
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED)
            .ok()
            .map_err(error)?;
    }
    let _apartment = Apartment;
    let dialog: IFileOpenDialog =
        unsafe { CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).map_err(error)? };
    let name: Vec<u16> = crate::i18n::tr(crate::i18n::Key::K376)
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let pattern: Vec<u16> = catalog
        .picker_extensions()
        .into_iter()
        .map(|extension| format!("*.{extension}"))
        .collect::<Vec<_>>()
        .join(";")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let filters = [COMDLG_FILTERSPEC {
        pszName: PCWSTR(name.as_ptr()),
        pszSpec: PCWSTR(pattern.as_ptr()),
    }];
    unsafe {
        let options = dialog.GetOptions().map_err(error)?
            | FOS_FILEMUSTEXIST
            | FOS_PATHMUSTEXIST
            | FOS_FORCEFILESYSTEM
            | FOS_NOCHANGEDIR
            | FOS_NODEREFERENCELINKS;
        dialog.SetOptions(options).map_err(error)?;
        dialog.SetFileTypes(&filters).map_err(error)?;
        if let Err(e) = dialog.Show(None) {
            if e.code() == HRESULT::from_win32(1223) {
                return Ok(None);
            }
            return Err(error(e));
        }
        let item = dialog.GetResult().map_err(error)?;
        let value = ShellString(item.GetDisplayName(SIGDN_FILESYSPATH).map_err(error)?);
        let path = PathBuf::from(OsString::from_wide(value.0.as_wide()));
        accepted(path, catalog)
    }
}
