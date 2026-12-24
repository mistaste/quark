//! NTFS transaction. Every archive-controlled pathname is a single component
//! of an NtCreateFile call rooted to an already-open directory handle.
//! OBJ_DONT_REPARSE prohibits reparsing; FILE_OPEN_REPARSE_POINT and explicit
//! attribute/type checks are defense in depth. Handles do not share DELETE.
//! Staging has a protected owner/SYSTEM DACL, and object identities are
//! checked when reopened. Publication renames the held stage handle relative
//! to the held destination parent, without replacement. No Win32 path-based
//! recursive deletion or extraction fallback.
use crate::{identity_error, invalid_input, stage_name};
use std::{
    collections::BTreeMap,
    ffi::{c_void, OsStr},
    fs::File,
    io::{self, Read, Write},
    mem::{offset_of, size_of},
    os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Component, Path, PathBuf, Prefix},
    ptr::{null, null_mut},
};
use windows_sys::Wdk::{
    Foundation::OBJECT_ATTRIBUTES,
    Storage::FileSystem::{
        FileRenameInformation, NtCreateFile, NtSetInformationFile, FILE_CREATE,
        FILE_DIRECTORY_FILE, FILE_NON_DIRECTORY_FILE, FILE_OPEN, FILE_OPEN_REPARSE_POINT,
        FILE_RENAME_INFORMATION, FILE_SYNCHRONOUS_IO_NONALERT,
    },
};
use windows_sys::Win32::{
    Foundation::{
        LocalFree, RtlNtStatusToDosError, HANDLE, INVALID_HANDLE_VALUE, OBJ_CASE_INSENSITIVE,
        OBJ_DONT_REPARSE, UNICODE_STRING,
    },
    Security::{
        Authorization::{
            ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        },
        GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, TOKEN_QUERY, TOKEN_USER,
    },
    Storage::FileSystem::{
        CreateFileW, FileAttributeTagInfo, FileDispositionInfo, FileIdBothDirectoryInfo,
        FileIdBothDirectoryRestartInfo, FileIdInfo, FileStandardInfo, GetDriveTypeW,
        GetFileInformationByHandleEx, GetVolumeInformationByHandleW, QueryDosDeviceW,
        SetFileInformationByHandle, DELETE, FILE_ADD_FILE, FILE_ADD_SUBDIRECTORY,
        FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_ATTRIBUTE_TAG_INFO, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO, FILE_ID_INFO, FILE_LIST_DIRECTORY,
        FILE_READ_ATTRIBUTES, FILE_READ_DATA, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        FILE_STANDARD_INFO, FILE_TRAVERSE, FILE_WRITE_DATA, OPEN_EXISTING, SYNCHRONIZE,
    },
    System::{
        Threading::{GetCurrentProcess, OpenProcessToken},
        IO::IO_STATUS_BLOCK,
    },
};

const DIR_BASE: u32 = FILE_LIST_DIRECTORY | FILE_TRAVERSE | FILE_READ_ATTRIBUTES | SYNCHRONIZE;
const DIR_WRITE: u32 = DIR_BASE | FILE_ADD_FILE | FILE_ADD_SUBDIRECTORY;
const SHARE: u32 = FILE_SHARE_READ | FILE_SHARE_WRITE;

type Parts = Vec<String>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity(u64, [u8; 16]);

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}
fn handle(file: &File) -> HANDLE {
    file.as_raw_handle()
}
fn last() -> io::Error {
    io::Error::last_os_error()
}
fn nt_error(status: i32) -> io::Error {
    // SAFETY: pure NTSTATUS -> Win32 error translation.
    io::Error::from_raw_os_error(unsafe { RtlNtStatusToDosError(status) } as i32)
}
fn status_result(status: i32) -> io::Result<()> {
    if status >= 0 {
        Ok(())
    } else {
        Err(nt_error(status))
    }
}
fn owned(h: HANDLE) -> File {
    // SAFETY: callers pass an exclusively owned, valid OS handle returned by
    // CreateFileW/NtCreateFile/OpenProcessToken; File closes it exactly once.
    unsafe { File::from_raw_handle(h) }
}
fn attrs(file: &File) -> io::Result<u32> {
    let mut info = FILE_ATTRIBUTE_TAG_INFO::default();
    // SAFETY: valid file handle, correctly sized writable out-parameter.
    if unsafe {
        GetFileInformationByHandleEx(
            handle(file),
            FileAttributeTagInfo,
            (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
            size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    } == 0
    {
        return Err(last());
    }
    Ok(info.FileAttributes)
}
fn identity(file: &File, directory: bool) -> io::Result<Identity> {
    let attr = attrs(file)?;
    if attr & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (attr & FILE_ATTRIBUTE_DIRECTORY != 0) != directory
    {
        return Err(identity_error());
    }
    let mut info = FILE_ID_INFO::default();
    // SAFETY: FileIdInfo writes fixed FILE_ID_INFO into the correct buffer.
    if unsafe {
        GetFileInformationByHandleEx(
            handle(file),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            size_of::<FILE_ID_INFO>() as u32,
        )
    } == 0
    {
        return Err(last());
    }
    Ok(Identity(info.VolumeSerialNumber, info.FileId.Identifier))
}
fn assure_identity(file: &File, directory: bool, id: Identity) -> io::Result<()> {
    if identity(file, directory)? == id {
        Ok(())
    } else {
        Err(identity_error())
    }
}

/// Owns memory allocated by security conversion functions (LocalAlloc).
struct Local(*mut c_void);
impl Drop for Local {
    fn drop(&mut self) {
        // SAFETY: local security API returned this allocation; free once.
        unsafe {
            LocalFree(self.0);
        }
    }
}
fn private_descriptor() -> io::Result<Local> {
    let mut h: HANDLE = null_mut();
    // SAFETY: GetCurrentProcess pseudo handle and valid out-parameter.
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut h) } == 0 {
        return Err(last());
    }
    let token = owned(h);
    let mut length = 0;
    // SAFETY: documented size-query call with null output buffer.
    unsafe {
        GetTokenInformation(handle(&token), TokenUser, null_mut(), 0, &mut length);
    }
    if length == 0 || length > 65_536 {
        return Err(last());
    }
    // Vec<usize> provides pointer alignment for TOKEN_USER's embedded pointers.
    let mut buffer = vec![0usize; (length as usize).div_ceil(size_of::<usize>())];
    // SAFETY: buffer is writable and sufficiently sized/aligned.
    if unsafe {
        GetTokenInformation(
            handle(&token),
            TokenUser,
            buffer.as_mut_ptr().cast(),
            length,
            &mut length,
        )
    } == 0
    {
        return Err(last());
    }
    // SAFETY: successful TokenUser result contains a valid SID pointing into
    // the buffer; keep buffer alive until conversion has completed.
    let user = unsafe { &*buffer.as_ptr().cast::<TOKEN_USER>() };
    let mut sid = null_mut();
    // SAFETY: valid SID, API returns locally allocated terminated string.
    if unsafe { ConvertSidToStringSidW(user.User.Sid, &mut sid) } == 0 {
        return Err(last());
    }
    let sid_owner = Local(sid.cast());
    let mut n = 0;
    // SAFETY: the Win32 converter guarantees NUL termination; the SID has
    // bounded length well under this conservative cap.
    unsafe {
        while n < 256 && *sid.add(n) != 0 {
            n += 1;
        }
    }
    if n == 256 {
        return Err(invalid_input("unexpected SID length"));
    }
    // SAFETY: the preceding loop found the end of this allocated UTF-16 string.
    let sid_text = String::from_utf16(unsafe { std::slice::from_raw_parts(sid, n) })
        .map_err(|_| invalid_input("invalid SID string"))?;
    drop(sid_owner);
    // Protected, inheritable directory DACL. Owner's current user SID and
    // SYSTEM only; inherited output records remain confined to that identity.
    let sddl = format!("D:P(A;OICI;FA;;;{sid_text})(A;OICI;FA;;;SY)");
    let encoded = wide(OsStr::new(&sddl));
    let mut descriptor: PSECURITY_DESCRIPTOR = null_mut();
    // SAFETY: SDDL is NUL-terminated, out pointer is valid, result LocalFree.
    if unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            encoded.as_ptr(),
            1,
            &mut descriptor,
            null_mut(),
        )
    } == 0
    {
        return Err(last());
    }
    Ok(Local(descriptor))
}

fn nt_open(
    parent: &File,
    name: &OsStr,
    desired: u32,
    disposition: u32,
    directory: Option<bool>,
    share: u32,
    security: Option<&Local>,
) -> io::Result<File> {
    // Names are single checked components except our fixed provenance ADS
    // suffix. No absolute path or caller-controlled DOS namespace enters here.
    let mut utf16: Vec<u16> = name.encode_wide().collect();
    if utf16.is_empty() || utf16.contains(&0) {
        return Err(invalid_input("invalid NT component"));
    }
    let length = u16::try_from(
        utf16
            .len()
            .checked_mul(2)
            .ok_or_else(|| invalid_input("component too large"))?,
    )
    .map_err(|_| invalid_input("component too large"))?;
    let unicode = UNICODE_STRING {
        Length: length,
        MaximumLength: length,
        Buffer: utf16.as_mut_ptr(),
    };
    let object = OBJECT_ATTRIBUTES {
        Length: size_of::<OBJECT_ATTRIBUTES>() as u32,
        RootDirectory: handle(parent),
        ObjectName: &unicode,
        Attributes: OBJ_CASE_INSENSITIVE | OBJ_DONT_REPARSE,
        SecurityDescriptor: security.map_or(null(), |d| d.0.cast()),
        SecurityQualityOfService: null(),
    };
    let mut result = null_mut();
    let mut ios = IO_STATUS_BLOCK::default();
    let options = FILE_OPEN_REPARSE_POINT
        | FILE_SYNCHRONOUS_IO_NONALERT
        | match directory {
            Some(true) => FILE_DIRECTORY_FILE,
            Some(false) => FILE_NON_DIRECTORY_FILE,
            None => 0,
        };
    // SAFETY: synchronous NtCreateFile, valid parent handle, live object name
    // and optional descriptor, correctly sized status/out parameters.
    let status = unsafe {
        NtCreateFile(
            &mut result,
            desired,
            &object,
            &mut ios,
            null(),
            FILE_ATTRIBUTE_NORMAL,
            share,
            disposition,
            options,
            null(),
            0,
        )
    };
    status_result(status)?;
    if result.is_null() || result == INVALID_HANDLE_VALUE {
        return Err(io::Error::other("NtCreateFile returned an invalid handle"));
    }
    Ok(owned(result))
}

/// Validate a real local volume rather than a mapped SMB or SUBST drive.
fn verify_local_drive(letter: u8, root: &[u16]) -> io::Result<()> {
    // SAFETY: terminated drive-root string.
    let ty = unsafe { GetDriveTypeW(root.as_ptr()) };
    if ty != 2 && ty != 3 {
        return Err(invalid_input("nonlocal or unknown destination drive"));
    }
    let drive = wide(OsStr::new(&format!("{}:", char::from(letter))));
    let mut target = [0u16; 2048];
    // SAFETY: terminated drive name and writable fixed-size output buffer.
    let n = unsafe { QueryDosDeviceW(drive.as_ptr(), target.as_mut_ptr(), target.len() as u32) };
    if n == 0 {
        return Err(last());
    }
    let end = target
        .iter()
        .position(|c| *c == 0)
        .ok_or_else(identity_error)?;
    let target = String::from_utf16_lossy(&target[..end]).to_ascii_lowercase();
    // SUBST redirects through \\??\\; SMB via Mup/redirector. Only an actual
    // local HarddiskVolume device is supported.
    if !target.starts_with(r"\device\harddiskvolume") {
        return Err(invalid_input(
            "substituted or redirected drive is unsupported",
        ));
    }
    Ok(())
}
fn assure_regular_file(file: &File, expected_size: u64) -> io::Result<()> {
    let mut info = FILE_STANDARD_INFO::default();
    // SAFETY: valid file handle and fixed-size out buffer.
    if unsafe {
        GetFileInformationByHandleEx(
            handle(file),
            FileStandardInfo,
            (&mut info as *mut FILE_STANDARD_INFO).cast(),
            size_of::<FILE_STANDARD_INFO>() as u32,
        )
    } == 0
    {
        return Err(last());
    }
    if info.Directory
        || info.DeletePending
        || info.NumberOfLinks != 1
        || u64::try_from(info.EndOfFile).ok() != Some(expected_size)
    {
        return Err(identity_error());
    }
    Ok(())
}
fn enumerate_dir(
    file: &File,
    mut visit: impl FnMut(String, bool) -> io::Result<()>,
) -> io::Result<()> {
    let mut buf = vec![0u64; 8192];
    let size = buf.len() * size_of::<u64>();
    let name_offset = offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
    let attr_offset = offset_of!(FILE_ID_BOTH_DIR_INFO, FileAttributes);
    let length_offset = offset_of!(FILE_ID_BOTH_DIR_INFO, FileNameLength);
    let mut class = FileIdBothDirectoryRestartInfo;
    loop {
        buf.fill(0);
        // SAFETY: valid directory handle and aligned 64 KiB output buffer.
        if unsafe {
            GetFileInformationByHandleEx(handle(file), class, buf.as_mut_ptr().cast(), size as u32)
        } == 0
        {
            let e = last();
            if e.raw_os_error() == Some(18) {
                return Ok(());
            }
            return Err(e);
        }
        class = FileIdBothDirectoryInfo;
        // SAFETY: vector occupies size initialized bytes; view is read-only.
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), size) };
        let read_u32 = |at: usize| -> io::Result<u32> {
            let end = at.checked_add(4).ok_or_else(identity_error)?;
            Ok(u32::from_ne_bytes(
                bytes
                    .get(at..end)
                    .ok_or_else(identity_error)?
                    .try_into()
                    .map_err(|_| identity_error())?,
            ))
        };
        let mut at = 0usize;
        loop {
            let next = read_u32(at)? as usize;
            let attrs = read_u32(at + attr_offset)?;
            let name_len = read_u32(at + length_offset)? as usize;
            let begin = at.checked_add(name_offset).ok_or_else(identity_error)?;
            let end = begin.checked_add(name_len).ok_or_else(identity_error)?;
            if name_len == 0
                || name_len % 2 != 0
                || end > size
                || (next != 0
                    && (next < name_offset + name_len || next % 8 != 0 || at + next >= size))
            {
                return Err(identity_error());
            }
            let words = bytes[begin..end]
                .chunks_exact(2)
                .map(|b| u16::from_ne_bytes([b[0], b[1]]))
                .collect::<Vec<_>>();
            let name = String::from_utf16(&words).map_err(|_| identity_error())?;
            if name != "." && name != ".." {
                if attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
                    return Err(identity_error());
                }
                visit(name, attrs & FILE_ATTRIBUTE_DIRECTORY != 0)?;
            }
            if next == 0 {
                break;
            }
            at += next;
        }
    }
}

fn volume_is_ntfs(file: &File) -> io::Result<()> {
    let mut fs_name = [0u16; 32];
    // SAFETY: fixed writable buffer, optional unused parameters can be null.
    if unsafe {
        GetVolumeInformationByHandleW(
            handle(file),
            null_mut(),
            0,
            null_mut(),
            null_mut(),
            null_mut(),
            fs_name.as_mut_ptr(),
            fs_name.len() as u32,
        )
    } == 0
    {
        return Err(last());
    }
    let end = fs_name
        .iter()
        .position(|x| *x == 0)
        .unwrap_or(fs_name.len());
    if String::from_utf16_lossy(&fs_name[..end]).eq_ignore_ascii_case("NTFS") {
        Ok(())
    } else {
        Err(invalid_input(
            "only NTFS destination volumes currently supported on Windows",
        ))
    }
}

fn open_ancestry(parent: &Path) -> io::Result<Vec<File>> {
    let mut parts = parent.components();
    let letter = match parts.next() {
        Some(Component::Prefix(p)) => match p.kind() {
            Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => letter,
            _ => return Err(invalid_input("only a local drive destination is supported")),
        },
        _ => return Err(invalid_input("absolute drive destination required")),
    };
    if parts.next() != Some(Component::RootDir) {
        return Err(invalid_input("absolute drive destination required"));
    }
    let mut names = Vec::new();
    for part in parts {
        match part {
            Component::Normal(name) => names.push(name),
            _ => return Err(invalid_input("unsafe destination parent component")),
        }
    }
    let path = wide(OsStr::new(&format!("{}:\\", char::from(letter))));
    verify_local_drive(letter, &path)?;
    let desired = if names.is_empty() {
        DIR_WRITE
    } else {
        DIR_BASE
    };
    // SAFETY: absolute drive root only, terminated string. Root handle is held
    // across all handle-relative steps, never shares delete access.
    let h = unsafe {
        CreateFileW(
            path.as_ptr(),
            desired,
            SHARE,
            null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(last());
    }
    let root = owned(h);
    identity(&root, true)?;
    volume_is_ntfs(&root)?;
    let mut open = vec![root];
    for (i, name) in names.iter().enumerate() {
        let desired = if i + 1 == names.len() {
            DIR_WRITE
        } else {
            DIR_BASE
        };
        let next = nt_open(
            open.last().ok_or_else(identity_error)?,
            name,
            desired,
            FILE_OPEN,
            Some(true),
            SHARE,
            None,
        )?;
        identity(&next, true)?;
        open.push(next);
    }
    volume_is_ntfs(open.last().ok_or_else(identity_error)?)?;
    Ok(open)
}

fn dispose(file: &File) -> io::Result<()> {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    // SAFETY: correct FILE_DISPOSITION_INFO class and size, valid handle with DELETE.
    if unsafe {
        SetFileInformationByHandle(
            handle(file),
            FileDispositionInfo,
            (&info as *const FILE_DISPOSITION_INFO).cast(),
            size_of::<FILE_DISPOSITION_INFO>() as u32,
        )
    } == 0
    {
        Err(last())
    } else {
        Ok(())
    }
}
fn rename_no_replace(file: &File, parent: &File, name: &str) -> io::Result<()> {
    let name: Vec<u16> = OsStr::new(name).encode_wide().collect();
    let offset = offset_of!(FILE_RENAME_INFORMATION, FileName);
    let name_bytes = name.len() * 2;
    let size = offset
        .checked_add(name_bytes)
        .ok_or_else(|| invalid_input("rename buffer overflow"))?
        .max(size_of::<FILE_RENAME_INFORMATION>());
    let mut buf = vec![0usize; size.div_ceil(size_of::<usize>())];
    // SAFETY: buffer aligned to pointer, sized for struct and trailing UTF-16
    // name. RootDirectory is the held parent; zero union = no replacement.
    unsafe {
        let ptr = buf.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
        (*ptr).RootDirectory = handle(parent);
        (*ptr).FileNameLength =
            u32::try_from(name_bytes).map_err(|_| invalid_input("rename name too large"))?;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            buf.as_mut_ptr().cast::<u8>().add(offset).cast::<u16>(),
            name.len(),
        );
        let mut ios = IO_STATUS_BLOCK::default();
        status_result(NtSetInformationFile(
            handle(file),
            &mut ios,
            ptr.cast(),
            size as u32,
            FileRenameInformation,
        ))
    }
}

pub(crate) fn open_origin(path: &Path) -> io::Result<File> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    identity(&file, false)?;
    Ok(file)
}
pub(crate) struct Origin {
    mark: Option<Vec<u8>>,
    source: Option<(PathBuf, File, Identity)>,
}
fn read_zone(path: &Path, source_id: Identity) -> io::Result<Option<Vec<u8>>> {
    // A no-delete/no-write source guard is held throughout the extraction.
    // Compare the ADS's file ID to that same object, not just its pathname.
    let mut ads = path.as_os_str().to_os_string();
    ads.push(":Zone.Identifier:$DATA");
    let file = match std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(Path::new(&ads))
    {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    assure_identity(&file, false, source_id)?;
    let mut bytes = Vec::new();
    file.take(65_537).read_to_end(&mut bytes)?;
    if bytes.len() > 65_536 {
        return Err(invalid_input("Zone.Identifier too large"));
    }
    let text = std::str::from_utf8(&bytes)
        .map_err(|_| invalid_input("unsupported Zone.Identifier encoding"))?;
    let mut section = false;
    let mut zone = None;
    for line in text.trim_start_matches('\u{feff}').lines() {
        let line = line.trim();
        if line.starts_with('[') {
            section = line.eq_ignore_ascii_case("[ZoneTransfer]");
        } else if section {
            if let Some((key, value)) = line.split_once('=') {
                if key.trim().eq_ignore_ascii_case("ZoneId") {
                    let value: u8 = value
                        .trim()
                        .parse()
                        .map_err(|_| invalid_input("invalid ZoneId"))?;
                    if value > 4 || zone.replace(value).is_some() {
                        return Err(invalid_input("ambiguous ZoneId"));
                    }
                }
            }
        }
    }
    let zone = zone.ok_or_else(|| invalid_input("missing ZoneId"))?;
    Ok(Some(
        format!("[ZoneTransfer]\r\nZoneId={zone}\r\n").into_bytes(),
    ))
}
impl Origin {
    pub(crate) fn has_mark(&self) -> bool {
        self.mark.is_some()
    }

    pub(crate) fn read(origin: Option<(&Path, &File)>) -> io::Result<Self> {
        let Some((path, held)) = origin else {
            return Ok(Self {
                mark: None,
                source: None,
            });
        };
        let id = identity(held, false)?;
        let guard = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;
        assure_identity(&guard, false, id)?;
        let mark = read_zone(path, id)?;
        Ok(Self {
            mark,
            source: Some((path.to_owned(), guard, id)),
        })
    }
    pub(crate) fn verify(&self) -> io::Result<()> {
        if let Some((path, guard, id)) = &self.source {
            assure_identity(guard, false, *id)?;
            if read_zone(path, *id)? != self.mark {
                return Err(invalid_input("source Zone.Identifier changed"));
            }
        }
        Ok(())
    }
}

struct Record {
    parts: Parts,
    directory: bool,
    id: Identity,
    expected_size: u64,
}
pub(crate) struct Transaction {
    parent_path: PathBuf,
    ancestry: Vec<File>,
    stage: File,
    stage_name: String,
    stage_id: Identity,
    directories: BTreeMap<Parts, Identity>,
    records: Vec<Record>,
    published: bool,
    stream_pending: bool,
    stream_sealed: bool,
}

impl Transaction {
    pub(crate) fn new(parent: &Path, leaf: &str) -> io::Result<Self> {
        let ancestry = open_ancestry(parent)?;
        let parent_handle = ancestry.last().ok_or_else(identity_error)?;
        match nt_open(
            parent_handle,
            OsStr::new(leaf),
            FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_OPEN,
            None,
            SHARE,
            None,
        ) {
            Ok(_) => {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    "destination exists",
                ))
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let descriptor = private_descriptor()?;
        let mut last_error = io::Error::new(
            io::ErrorKind::AlreadyExists,
            "cannot allocate unique staging directory",
        );
        for _ in 0..8 {
            let name = stage_name()?;
            match nt_open(
                parent_handle,
                OsStr::new(&name),
                DIR_WRITE | DELETE,
                FILE_CREATE,
                Some(true),
                SHARE,
                Some(&descriptor),
            ) {
                Ok(stage) => {
                    let stage_id = match identity(&stage, true) {
                        Ok(id) => id,
                        Err(e) => {
                            dispose(&stage).map_err(|cleanup| {
                                io::Error::other(format!(
                                    "{e}; stage cleanup failed at {}: {cleanup}",
                                    parent.join(&name).display()
                                ))
                            })?;
                            return Err(e);
                        }
                    };
                    return Ok(Self {
                        parent_path: parent.to_owned(),
                        ancestry,
                        stage,
                        stage_name: name,
                        stage_id,
                        directories: BTreeMap::new(),
                        records: Vec::new(),
                        published: false,
                        stream_pending: false,
                        stream_sealed: false,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => last_error = e,
                Err(e) => return Err(e),
            }
        }
        Err(last_error)
    }
    fn open_dirs(&self, parts: &[String]) -> io::Result<Vec<File>> {
        assure_identity(&self.stage, true, self.stage_id)?;
        let mut opened = vec![self.stage.try_clone()?];
        for (i, name) in parts.iter().enumerate() {
            let id = *self
                .directories
                .get(&parts[..=i])
                .ok_or_else(identity_error)?;
            let next = nt_open(
                opened.last().ok_or_else(identity_error)?,
                OsStr::new(name),
                DIR_WRITE,
                FILE_OPEN,
                Some(true),
                SHARE,
                None,
            )?;
            assure_identity(&next, true, id)?;
            opened.push(next);
        }
        Ok(opened)
    }
    fn create_object(
        &mut self,
        parts: &[String],
        directory: bool,
        expected_size: u64,
    ) -> io::Result<File> {
        let (leaf, parents) = parts.split_last().ok_or_else(identity_error)?;
        let opened = self.open_dirs(parents)?;
        let access = if directory {
            DIR_WRITE
        } else {
            FILE_WRITE_DATA | FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE
        };
        // Any existing object is an error, including a hardlink, symlink or
        // case-insensitive lookup collision not detected by Unicode planning.
        let child = nt_open(
            opened.last().ok_or_else(identity_error)?,
            OsStr::new(leaf),
            access | DELETE,
            FILE_CREATE,
            Some(directory),
            SHARE,
            None,
        )?;
        let id = match identity(&child, directory) {
            Ok(id) => id,
            Err(e) => {
                dispose(&child).map_err(|err| {
                    io::Error::other(format!("{e}; staged object's cleanup failed: {err}"))
                })?;
                return Err(e);
            }
        };
        self.records.push(Record {
            parts: parts.to_vec(),
            directory,
            id,
            expected_size,
        });
        if directory {
            self.directories.insert(parts.to_vec(), id);
        }
        Ok(child)
    }
    pub(crate) fn mkdir(&mut self, parts: &[String]) -> io::Result<()> {
        self.create_object(parts, true, 0).map(drop)
    }
    pub(crate) fn create_file(&mut self, parts: &[String], expected_size: u64) -> io::Result<File> {
        self.create_object(parts, false, expected_size)
    }
    /// Only the single-file unknown-length extraction transaction uses this.
    pub(crate) fn create_stream_file(&mut self) -> io::Result<File> {
        if self.stream_pending || self.stream_sealed || !self.records.is_empty() {
            return Err(identity_error());
        }
        let file = self.create_file(&["payload".to_owned()], 0)?;
        self.stream_pending = true;
        Ok(file)
    }
    /// Bind the measured length to the original privately created file. No
    /// caller can seal an ordinary planned file or a second staged record.
    pub(crate) fn seal_stream_file(&mut self, file: &File, size: u64) -> io::Result<()> {
        if !self.stream_pending || self.records.len() != 1 {
            return Err(identity_error());
        }
        self.verify_membership()?;
        let record = self.records.first().ok_or_else(identity_error)?;
        if record.directory
            || record.parts.len() != 1
            || record.parts[0] != "payload"
            || record.expected_size != 0
        {
            return Err(identity_error());
        }
        assure_identity(file, false, record.id)?;
        assure_regular_file(file, size)?;
        let child = nt_open(
            &self.stage,
            OsStr::new("payload"),
            FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_OPEN,
            Some(false),
            SHARE,
            None,
        )?;
        assure_identity(&child, false, record.id)?;
        assure_regular_file(&child, size)?;
        self.records[0].expected_size = size;
        self.stream_pending = false;
        self.stream_sealed = true;
        Ok(())
    }
    pub(crate) fn mark_file(
        &self,
        parts: &[String],
        file: &File,
        origin: &Origin,
    ) -> io::Result<()> {
        let Some(mark) = &origin.mark else {
            return Ok(());
        };
        let (leaf, parents) = parts.split_last().ok_or_else(identity_error)?;
        let opened = self.open_dirs(parents)?;
        // Held file handle does not share DELETE, so its directory entry
        // cannot be exchanged while creating this one fixed named stream.
        let id = identity(file, false)?;
        let mut stream = nt_open(
            opened.last().ok_or_else(identity_error)?,
            OsStr::new(&format!("{leaf}:Zone.Identifier:$DATA")),
            FILE_WRITE_DATA | FILE_READ_DATA | FILE_READ_ATTRIBUTES | SYNCHRONIZE,
            FILE_CREATE,
            Some(false),
            SHARE | FILE_SHARE_DELETE,
            None,
        )?;
        assure_identity(&stream, false, id)?;
        stream.write_all(mark)?;
        stream.sync_all()
    }

    fn verify_membership(&self) -> io::Result<()> {
        // Borrow record keys; bound the extra map by the planned node count.
        let mut expected = BTreeMap::<&[String], BTreeMap<&str, bool>>::new();
        expected.entry(&[]).or_default();
        for record in &self.records {
            let (name, parents) = record.parts.split_last().ok_or_else(identity_error)?;
            expected
                .entry(parents)
                .or_default()
                .insert(name, record.directory);
            if record.directory {
                expected.entry(&record.parts).or_default();
            }
        }
        for (parts, mut children) in expected {
            let opened = self.open_dirs(parts)?;
            enumerate_dir(opened.last().ok_or_else(identity_error)?, |name, dir| {
                if children.remove(name.as_str()) != Some(dir) {
                    return Err(identity_error());
                }
                Ok(())
            })?;
            if !children.is_empty() {
                return Err(identity_error());
            }
        }
        Ok(())
    }

    pub(crate) fn mark_directories(&self, _origin: &Origin) -> io::Result<()> {
        // NTFS MOTW is attached directly to every extracted regular file.
        Ok(())
    }
    pub(crate) fn verify_stage(&self) -> io::Result<()> {
        if self.stream_pending {
            return Err(identity_error());
        }
        self.verify_membership()?;
        assure_identity(&self.stage, true, self.stage_id)?;
        // Check every known file/dir before publishing, including path identity.
        for record in &self.records {
            let (name, parents) = record.parts.split_last().ok_or_else(identity_error)?;
            let opened = self.open_dirs(parents)?;
            let child = nt_open(
                opened.last().ok_or_else(identity_error)?,
                OsStr::new(name),
                FILE_READ_ATTRIBUTES | SYNCHRONIZE,
                FILE_OPEN,
                Some(record.directory),
                SHARE,
                None,
            )?;
            assure_identity(&child, record.directory, record.id)?;
            if !record.directory {
                assure_regular_file(&child, record.expected_size)?;
            }
        }
        Ok(())
    }
    pub(crate) fn publish(&mut self, leaf: &str) -> io::Result<()> {
        if self.stream_pending || self.stream_sealed {
            return Err(identity_error());
        }
        assure_identity(&self.stage, true, self.stage_id)?;
        rename_no_replace(
            &self.stage,
            self.ancestry.last().ok_or_else(identity_error)?,
            leaf,
        )?;
        self.published = true;
        Ok(())
    }

    pub(crate) fn publish_file(&mut self, file: &File, leaf: &str, size: u64) -> io::Result<()> {
        if self.stream_pending {
            return Err(identity_error());
        }
        self.verify_membership()?;
        let record = self.records.first().ok_or_else(identity_error)?;
        if self.records.len() != 1 || record.directory || record.parts.len() != 1 {
            return Err(identity_error());
        }
        if self.stream_sealed && record.expected_size != size {
            return Err(identity_error());
        }
        assure_identity(file, false, record.id)?;
        assure_regular_file(file, size)?;
        rename_no_replace(file, self.ancestry.last().ok_or_else(identity_error)?, leaf)?;
        // The record has now left staging. Cleanup may remove only the empty
        // stage, never the published file.
        self.records.clear();
        Ok(())
    }

    pub(crate) fn residual(&self) -> PathBuf {
        self.parent_path.join(&self.stage_name)
    }
    pub(crate) fn cleanup(&mut self) -> io::Result<()> {
        if self.published {
            return Ok(());
        }
        let mut first = None;
        for record in self.records.iter().rev() {
            let result = (|| {
                let (name, parents) = record.parts.split_last().ok_or_else(identity_error)?;
                let opened = self.open_dirs(parents)?;
                let child = nt_open(
                    opened.last().ok_or_else(identity_error)?,
                    OsStr::new(name),
                    FILE_READ_ATTRIBUTES | DELETE | SYNCHRONIZE,
                    FILE_OPEN,
                    Some(record.directory),
                    SHARE,
                    None,
                )?;
                assure_identity(&child, record.directory, record.id)?;
                dispose(&child)
            })();
            if let Err(error) = result {
                if first.is_none() {
                    first = Some(error);
                }
            }
        }
        // Never descend into unfamiliar content. Non-empty stage returns error.
        if let Err(error) = dispose(&self.stage) {
            if first.is_none() {
                first = Some(error);
            }
        }
        first.map_or(Ok(()), Err)
    }
}
