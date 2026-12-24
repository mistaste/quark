//! Unix extraction uses descriptor-relative, single-component operations, no
//! symlink following, exclusive creation, and platform-native no-replacement
//! directory rename. All staging content is owner-only (0700/0600). A hostile
//! process executing with the same UID or elevated filesystem rights is outside
//! the privilege boundary; identity checks still detect replaced staging
//! objects. No path-based recursive cleanup and no clobbering rename fallback.
use crate::{identity_error, invalid_input, stage_name};
use std::{
    collections::BTreeMap,
    ffi::{CString, OsStr},
    fs::File,
    io,
    os::{
        fd::{AsRawFd, FromRawFd},
        unix::{
            ffi::OsStrExt,
            fs::{MetadataExt, OpenOptionsExt},
        },
    },
    path::{Component, Path, PathBuf},
};

type Parts = Vec<String>;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Identity(u64, u64);

fn cstr(name: &OsStr) -> io::Result<CString> {
    CString::new(name.as_bytes()).map_err(|_| invalid_input("embedded NUL"))
}
fn ok(result: libc::c_int) -> io::Result<()> {
    if result == -1 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}
fn open_dir_at(parent: &File, name: &OsStr) -> io::Result<File> {
    let name = cstr(name)?;
    // SAFETY: parent descriptor is held, CString is live, openat has no mode
    // argument without O_CREAT. O_NOFOLLOW checks the single leaf component.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful openat returned a new owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}
fn open_root() -> io::Result<File> {
    let name = cstr(OsStr::new("/"))?;
    // SAFETY: single trusted root, flags and live CString are valid.
    let fd = unsafe {
        libc::open(
            name.as_ptr(),
            libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful open returned a new owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}
fn identity(file: &File, directory: bool) -> io::Result<Identity> {
    let attr = file.metadata()?;
    if (directory && !attr.is_dir()) || (!directory && !attr.is_file()) {
        return Err(identity_error());
    }
    Ok(Identity(attr.dev(), attr.ino()))
}
fn at_identity(parent: &File, name: &OsStr, directory: bool) -> io::Result<Identity> {
    let name = cstr(name)?;
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: live CString, valid parent descriptor, correctly sized out param.
    ok(unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    })?;
    // SAFETY: fstatat successful, initialized struct.
    let stat = unsafe { stat.assume_init() };
    let ty = stat.st_mode & libc::S_IFMT;
    if ty
        != if directory {
            libc::S_IFDIR
        } else {
            libc::S_IFREG
        }
    {
        return Err(identity_error());
    }
    #[allow(clippy::unnecessary_cast)]
    let id = Identity(stat.st_dev as u64, stat.st_ino as u64);
    Ok(id)
}
fn assure(file: &File, directory: bool, id: Identity) -> io::Result<()> {
    if identity(file, directory)? == id {
        Ok(())
    } else {
        Err(identity_error())
    }
}
fn assure_at(parent: &File, name: &OsStr, directory: bool, id: Identity) -> io::Result<()> {
    if at_identity(parent, name, directory)? == id {
        Ok(())
    } else {
        Err(identity_error())
    }
}

#[cfg(target_os = "macos")]
fn no_extended_acl(file: &File) -> io::Result<()> {
    // Darwin's sys/acl.h defines acl_t as an opaque pointer and
    // ACL_TYPE_EXTENDED as 0x100. An absent ACL returns NULL with ENOENT.
    // A mode of 0700 is not sufficient when an extended ACL is present.
    extern "C" {
        fn acl_get_fd_np(fd: libc::c_int, acl_type: libc::c_uint) -> *mut libc::c_void;
        fn acl_free(obj: *mut libc::c_void) -> libc::c_int;
    }
    const ACL_TYPE_EXTENDED: libc::c_uint = 0x100;
    // SAFETY: held descriptor referring to the exact object; opaque result
    // owned by the caller on success and released once with acl_free.
    let acl = unsafe { acl_get_fd_np(file.as_raw_fd(), ACL_TYPE_EXTENDED) };
    if !acl.is_null() {
        // SAFETY: owned opaque ACL returned by acl_get_fd_np, free once.
        unsafe {
            acl_free(acl);
        }
        return Err(io::Error::new(io::ErrorKind::PermissionDenied,
            "extended ACL on destination or staging object is unsupported; choose a private destination folder without an extended ACL"));
    }
    let err = io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::ENOENT) {
        Ok(())
    } else {
        Err(err)
    }
}
#[cfg(not(target_os = "macos"))]
fn no_extended_acl(_file: &File) -> io::Result<()> {
    // Linux is development/test only; POSIX ACL masks reflect mode bits.
    Ok(())
}

fn open_ancestry(parent: &Path) -> io::Result<Vec<File>> {
    let mut components = parent.components();
    if components.next() != Some(Component::RootDir) {
        return Err(invalid_input("absolute destination required"));
    }
    let mut open = vec![open_root()?];
    for part in components {
        let Component::Normal(name) = part else {
            return Err(invalid_input("unsafe destination parent component"));
        };
        let child = open_dir_at(open.last().ok_or_else(identity_error)?, name)?;
        if !child.metadata()?.is_dir() {
            return Err(identity_error());
        }
        open.push(child);
    }
    let last = open.last().ok_or_else(identity_error)?;
    // Reject ACL-bearing parents before creating anything, since the stage
    // could inherit permissions not reflected in mode 0700.
    no_extended_acl(last)?;
    let meta = last.metadata()?;
    // Non-sticky directories writable by other groups/principals permit a
    // different UID to exchange source names even when child mode is 0700.
    if meta.mode() & 0o022 != 0 && meta.mode() & 0o1000 == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "destination parent permits unrelated principals to replace staging names",
        ));
    }
    // Sticky dir owners can remove entries created by others. Restrict such
    // directories to root/current owner (trusted ownership boundary).
    // SAFETY: geteuid has no preconditions.
    let uid = unsafe { libc::geteuid() };
    if meta.mode() & 0o022 != 0 && meta.uid() != 0 && meta.uid() != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "unsafe destination parent ownership",
        ));
    }
    if meta.uid() != uid && meta.uid() != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "destination parent belongs to another user",
        ));
    }
    Ok(open)
}
fn mkdir_at(parent: &File, name: &OsStr) -> io::Result<()> {
    let name = cstr(name)?;
    // SAFETY: relative single name, live CString, held parent descriptor.
    ok(unsafe { libc::mkdirat(parent.as_raw_fd(), name.as_ptr(), 0o700) })
}
fn create_file_at(parent: &File, name: &OsStr) -> io::Result<File> {
    let name = cstr(name)?;
    // SAFETY: relative single name, O_EXCL + O_CREAT + O_NOFOLLOW guarantees
    // fresh regular file; held parent; mode supplied when O_CREAT is set.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDWR | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            0o600 as libc::c_uint,
        )
    };
    if fd == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful openat returned a fresh owned descriptor.
    Ok(unsafe { File::from_raw_fd(fd) })
}
fn unlink_at(parent: &File, name: &OsStr, dir: bool) -> io::Result<()> {
    let name = cstr(name)?;
    // SAFETY: held parent, single known name, AT_REMOVEDIR only for empty dirs.
    // Does not follow symlinks, does not recursively delete unknown entries.
    ok(unsafe {
        libc::unlinkat(
            parent.as_raw_fd(),
            name.as_ptr(),
            if dir { libc::AT_REMOVEDIR } else { 0 },
        )
    })
}

fn assure_regular_at(
    parent: &File,
    name: &OsStr,
    id: Identity,
    expected_size: u64,
) -> io::Result<()> {
    let name = cstr(name)?;
    // SAFETY: held parent, checked single component, do not follow links.
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            name.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
        )
    };
    if fd == -1 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: successful openat returned new descriptor.
    let file = unsafe { File::from_raw_fd(fd) };
    assure(&file, false, id)?;
    no_extended_acl(&file)?;
    let m = file.metadata()?;
    if m.nlink() != 1 || m.len() != expected_size {
        return Err(identity_error());
    }
    Ok(())
}
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn enumerate_dir(file: &File, mut visit: impl FnMut(String) -> io::Result<()>) -> io::Result<()> {
    // A duplicated descriptor shares the original directory cursor. Use a
    // fresh open-file description anchored to the same held directory, so
    // successive verification passes each enumerate from the beginning.
    let scan = open_dir_at(file, OsStr::new("."))?;
    assure(&scan, true, identity(file, true)?)?;
    let fd = std::os::fd::IntoRawFd::into_raw_fd(scan);
    // SAFETY: fd is an independent owned directory descriptor; fdopendir
    // takes ownership on success, and closedir releases it.
    let dir = unsafe { libc::fdopendir(fd) };
    if dir.is_null() {
        let err = io::Error::last_os_error();
        // SAFETY: fdopendir failed, descriptor still ours.
        unsafe {
            libc::close(fd);
        }
        return Err(err);
    }
    let result = (|| -> io::Result<()> {
        loop {
            // SAFETY: errno is thread-local; reset to distinguish normal EOF.
            #[cfg(target_os = "macos")]
            unsafe {
                *libc::__error() = 0;
            }
            #[cfg(target_os = "linux")]
            unsafe {
                *libc::__errno_location() = 0;
            }
            // SAFETY: valid open DIR pointer; result owned by stream until next call.
            let ptr = unsafe { libc::readdir(dir) };
            if ptr.is_null() {
                let e = io::Error::last_os_error();
                return if e.raw_os_error().unwrap_or(0) == 0 {
                    Ok(())
                } else {
                    Err(e)
                };
            }
            // SAFETY: successful readdir yields initialized dirent storage.
            let c = unsafe { &(*ptr).d_name };
            let end = c.iter().position(|x| *x == 0).ok_or_else(identity_error)?;
            let name = c[..end].iter().map(|x| *x as u8).collect::<Vec<_>>();
            let name = String::from_utf8(name).map_err(|_| identity_error())?;
            if name != "." && name != ".." {
                visit(name)?;
            }
        }
    })();
    // SAFETY: dir was returned by fdopendir and has not been closed.
    let close = ok(unsafe { libc::closedir(dir) });
    result.and(close)
}
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn enumerate_dir(_file: &File, _visit: impl FnMut(String) -> io::Result<()>) -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "no directory enumeration backend",
    ))
}

fn exists_at(parent: &File, name: &OsStr) -> io::Result<bool> {
    let name = cstr(name)?;
    let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
    // SAFETY: valid parent/name/outparam; no-follow includes broken symlinks.
    match ok(unsafe {
        libc::fstatat(
            parent.as_raw_fd(),
            name.as_ptr(),
            stat.as_mut_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    }) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

fn rename_exclusive(parent: &File, from: &str, to: &str) -> io::Result<()> {
    rename_exclusive_between(parent, from, parent, to)
}
fn rename_exclusive_between(
    source_parent: &File,
    from: &str,
    parent: &File,
    to: &str,
) -> io::Result<()> {
    let from = cstr(OsStr::new(from))?;
    let to = cstr(OsStr::new(to))?;
    #[cfg(target_os = "macos")]
    {
        // SAFETY: both names are relative single components, descriptors are
        // held, RENAME_EXCL rejects any existing target atomically.
        ok(unsafe {
            libc::renameatx_np(
                source_parent.as_raw_fd(),
                from.as_ptr(),
                parent.as_raw_fd(),
                to.as_ptr(),
                libc::RENAME_EXCL,
            )
        })
    }
    #[cfg(target_os = "linux")]
    {
        // SAFETY: Linux renameat2 takes two dirfds, C strings and flags.
        // No fallback on unsupported kernels/filesystems.
        let result = unsafe {
            libc::syscall(
                libc::SYS_renameat2,
                source_parent.as_raw_fd(),
                from.as_ptr(),
                parent.as_raw_fd(),
                to.as_ptr(),
                libc::RENAME_NOREPLACE,
            )
        };
        if result == -1 {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = (source_parent, parent, from, to);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "no atomic exclusive rename backend",
        ))
    }
}

#[cfg(target_os = "macos")]
const QUARANTINE: &[u8] = b"com.apple.quarantine\0";

pub(crate) fn open_origin(path: &Path) -> io::Result<File> {
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    if !file.metadata()?.is_file() {
        return Err(invalid_input("source must be a regular file"));
    }
    Ok(file)
}
pub(crate) struct Origin {
    mark: Option<Vec<u8>>,
    source: Option<File>,
}
fn read_quarantine(file: &File) -> io::Result<Option<Vec<u8>>> {
    if !file.metadata()?.is_file() {
        return Err(invalid_input("source archive is not a regular file"));
    }
    #[cfg(target_os = "macos")]
    {
        // SAFETY: held descriptor and terminated name; null size query, then
        // read into the bounded allocation.
        let size = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                QUARANTINE.as_ptr().cast(),
                std::ptr::null_mut(),
                0,
                0,
                0,
            )
        };
        if size == -1 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ENOATTR) {
                return Ok(None);
            }
            return Err(err);
        }
        if size <= 0 || size > 65_536 {
            return Err(invalid_input("invalid quarantine mark length"));
        }
        let mut bytes = vec![0u8; size as usize];
        // SAFETY: valid live descriptor, writable allocated buffer.
        let actual = unsafe {
            libc::fgetxattr(
                file.as_raw_fd(),
                QUARANTINE.as_ptr().cast(),
                bytes.as_mut_ptr().cast(),
                bytes.len(),
                0,
                0,
            )
        };
        if actual != size {
            return Err(io::Error::other(
                "source quarantine mark changed while reading",
            ));
        }
        Ok(Some(bytes))
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = file;
        Ok(None)
    }
}
impl Origin {
    pub(crate) fn has_mark(&self) -> bool {
        self.mark.is_some()
    }

    pub(crate) fn read(origin: Option<(&Path, &File)>) -> io::Result<Self> {
        let Some((_path, held)) = origin else {
            return Ok(Self {
                mark: None,
                source: None,
            });
        };
        let file = held.try_clone()?;
        let mark = read_quarantine(&file)?;
        Ok(Self {
            mark,
            source: Some(file),
        })
    }
    pub(crate) fn verify(&self) -> io::Result<()> {
        if let Some(file) = &self.source {
            if read_quarantine(file)? != self.mark {
                return Err(invalid_input("source quarantine mark changed"));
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
        if exists_at(parent_handle, OsStr::new(leaf))? {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination exists",
            ));
        }
        let mut last_error = io::Error::new(
            io::ErrorKind::AlreadyExists,
            "cannot allocate unique staging directory",
        );
        for _ in 0..8 {
            let name = stage_name()?;
            match mkdir_at(parent_handle, OsStr::new(&name)) {
                Ok(()) => {
                    let stage = open_dir_at(parent_handle, OsStr::new(&name)).map_err(|err| {
                        io::Error::other(format!(
                            "could not open created stage {}: {err}",
                            parent.join(&name).display()
                        ))
                    })?;
                    let stage_id = identity(&stage, true)?;
                    assure_at(parent_handle, OsStr::new(&name), true, stage_id)?;
                    let meta = stage.metadata()?;
                    // SAFETY: geteuid has no preconditions.
                    if meta.uid() != unsafe { libc::geteuid() } || meta.mode() & 0o077 != 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            format!(
                                "staging directory is not private: {}",
                                parent.join(&name).display()
                            ),
                        ));
                    }
                    if let Err(error) = no_extended_acl(&stage) {
                        // No archive bytes have been written. Remove only the
                        // verified, empty object created by this transaction.
                        let cleanup = assure_at(parent_handle, OsStr::new(&name), true, stage_id)
                            .and_then(|()| unlink_at(parent_handle, OsStr::new(&name), true));
                        return match cleanup {
                            Ok(()) => Err(error),
                            Err(e) => Err(io::Error::other(format!(
                                "{error}; stage retained at {}: {e}",
                                parent.join(&name).display()
                            ))),
                        };
                    }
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
        assure(&self.stage, true, self.stage_id)?;
        no_extended_acl(&self.stage)?;
        let mut opened = vec![self.stage.try_clone()?];
        for (i, name) in parts.iter().enumerate() {
            let id = *self
                .directories
                .get(&parts[..=i])
                .ok_or_else(identity_error)?;
            let next = open_dir_at(opened.last().ok_or_else(identity_error)?, OsStr::new(name))?;
            assure(&next, true, id)?;
            no_extended_acl(&next)?;
            opened.push(next);
        }
        Ok(opened)
    }
    pub(crate) fn mkdir(&mut self, parts: &[String]) -> io::Result<()> {
        let (name, parents) = parts.split_last().ok_or_else(identity_error)?;
        let opened = self.open_dirs(parents)?;
        let parent = opened.last().ok_or_else(identity_error)?;
        mkdir_at(parent, OsStr::new(name))?;
        let child = open_dir_at(parent, OsStr::new(name))?;
        let id = identity(&child, true)?;
        assure_at(parent, OsStr::new(name), true, id)?;
        self.directories.insert(parts.to_vec(), id);
        self.records.push(Record {
            parts: parts.to_vec(),
            directory: true,
            id,
            expected_size: 0,
        });
        no_extended_acl(&child)?;
        Ok(())
    }
    pub(crate) fn create_file(&mut self, parts: &[String], expected_size: u64) -> io::Result<File> {
        let (name, parents) = parts.split_last().ok_or_else(identity_error)?;
        let opened = self.open_dirs(parents)?;
        let parent = opened.last().ok_or_else(identity_error)?;
        let file = create_file_at(parent, OsStr::new(name))?;
        let id = identity(&file, false)?;
        assure_at(parent, OsStr::new(name), false, id)?;
        if file.metadata()?.nlink() != 1 {
            return Err(identity_error());
        }
        self.records.push(Record {
            parts: parts.to_vec(),
            directory: false,
            id,
            expected_size,
        });
        no_extended_acl(&file)?;
        Ok(file)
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
        assure(file, false, record.id)?;
        no_extended_acl(file)?;
        let meta = file.metadata()?;
        if meta.nlink() != 1 || meta.len() != size {
            return Err(identity_error());
        }
        assure_at(&self.stage, OsStr::new("payload"), false, record.id)?;
        assure_regular_at(&self.stage, OsStr::new("payload"), record.id, size)?;
        self.records[0].expected_size = size;
        self.stream_pending = false;
        self.stream_sealed = true;
        Ok(())
    }
    pub(crate) fn mark_file(
        &self,
        _parts: &[String],
        file: &File,
        origin: &Origin,
    ) -> io::Result<()> {
        let Some(mark) = &origin.mark else {
            return Ok(());
        };
        #[cfg(target_os = "macos")]
        {
            // SAFETY: fsetxattr writes only bounded source mark to held output
            // descriptor, never follows paths; XATTR_CREATE prevents overwrite.
            ok(unsafe {
                libc::fsetxattr(
                    file.as_raw_fd(),
                    QUARANTINE.as_ptr().cast(),
                    mark.as_ptr().cast(),
                    mark.len(),
                    0,
                    libc::XATTR_CREATE,
                )
            })
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = (file, mark);
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unknown source provenance",
            ))
        }
    }

    fn verify_membership(&self) -> io::Result<()> {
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
            enumerate_dir(opened.last().ok_or_else(identity_error)?, |name| {
                if children.remove(name.as_str()).is_none() {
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

    pub(crate) fn mark_directories(&self, origin: &Origin) -> io::Result<()> {
        let Some(mark) = &origin.mark else {
            return Ok(());
        };
        #[cfg(target_os = "macos")]
        {
            let set = |file: &File| -> io::Result<()> {
                // SAFETY: held output dir descriptor; bounded mark, no name traversal.
                ok(unsafe {
                    libc::fsetxattr(
                        file.as_raw_fd(),
                        QUARANTINE.as_ptr().cast(),
                        mark.as_ptr().cast(),
                        mark.len(),
                        0,
                        libc::XATTR_CREATE,
                    )
                })
            };
            set(&self.stage)?;
            for parts in self.directories.keys() {
                let opened = self.open_dirs(parts)?;
                set(opened.last().ok_or_else(identity_error)?)?;
            }
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = mark;
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "unknown directory provenance",
            ))
        }
    }
    fn verify_ancestry(&self) -> io::Result<()> {
        // Verify the named user destination still denotes the held parent;
        // never rebase the transaction through a newly substituted ancestor.
        let current = open_ancestry(&self.parent_path)?;
        if current.len() != self.ancestry.len() {
            return Err(identity_error());
        }
        for (original, actual) in self.ancestry.iter().zip(current.iter()) {
            assure(actual, true, identity(original, true)?)?;
        }
        Ok(())
    }
    pub(crate) fn verify_stage(&self) -> io::Result<()> {
        if self.stream_pending {
            return Err(identity_error());
        }
        self.verify_membership()?;
        let parent = self.ancestry.last().ok_or_else(identity_error)?;
        assure_at(parent, OsStr::new(&self.stage_name), true, self.stage_id)?;
        assure(&self.stage, true, self.stage_id)?;
        for record in &self.records {
            let (name, parents) = record.parts.split_last().ok_or_else(identity_error)?;
            let opened = self.open_dirs(parents)?;
            assure_at(
                opened.last().ok_or_else(identity_error)?,
                OsStr::new(name),
                record.directory,
                record.id,
            )?;
            if !record.directory {
                assure_regular_at(
                    opened.last().ok_or_else(identity_error)?,
                    OsStr::new(name),
                    record.id,
                    record.expected_size,
                )?;
            }
        }
        assure_at(parent, OsStr::new(&self.stage_name), true, self.stage_id)?;
        Ok(())
    }
    pub(crate) fn publish(&mut self, leaf: &str) -> io::Result<()> {
        if self.stream_pending || self.stream_sealed {
            return Err(identity_error());
        }
        self.verify_ancestry()?;
        let parent = self.ancestry.last().ok_or_else(identity_error)?;
        assure_at(parent, OsStr::new(&self.stage_name), true, self.stage_id)?;
        rename_exclusive(parent, &self.stage_name, leaf)?;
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
        assure(file, false, record.id)?;
        no_extended_acl(file)?;
        let attr = file.metadata()?;
        if attr.nlink() != 1 || attr.len() != size {
            return Err(identity_error());
        }
        assure_at(&self.stage, OsStr::new(&record.parts[0]), false, record.id)?;
        let parent = self.ancestry.last().ok_or_else(identity_error)?;
        assure_at(parent, OsStr::new(&self.stage_name), true, self.stage_id)?;
        self.verify_ancestry()?;
        rename_exclusive_between(&self.stage, &record.parts[0], parent, leaf)?;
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
                let parent = opened.last().ok_or_else(identity_error)?;
                assure_at(parent, OsStr::new(name), record.directory, record.id)?;
                unlink_at(parent, OsStr::new(name), record.directory)
            })();
            if let Err(error) = result {
                if first.is_none() {
                    first = Some(error);
                }
            }
        }
        let result = (|| {
            let parent = self.ancestry.last().ok_or_else(identity_error)?;
            assure_at(parent, OsStr::new(&self.stage_name), true, self.stage_id)?;
            unlink_at(parent, OsStr::new(&self.stage_name), true)
        })();
        if let Err(error) = result {
            if first.is_none() {
                first = Some(error);
            }
        }
        first.map_or(Ok(()), Err)
    }
}
