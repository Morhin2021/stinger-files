//! Stable identity of files and folders on a local NTFS/ReFS volume (SF-027-C.1).
//!
//! Existence of a path is not proof that the object at it is the one an operation made. An undo
//! or a resume therefore records the volume serial, file index and creation time from an open
//! handle, and changes an object only through a handle whose identity still matches that record.
//! The operation and the check use the same handle, so swapping the path after the check cannot
//! redirect a delete or rename to another object.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::Path;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX, FILE_DISPOSITION_INFO_EX_FLAGS,
    FILE_RENAME_INFO, FileDispositionInfo, FileDispositionInfoEx, FileRenameInfo, GetFileInformationByHandle,
    GetVolumeInformationW, GetVolumePathNameW, SetFileInformationByHandle,
};
use windows::core::PCWSTR;

use crate::wide::{long_path, wide};

const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
const FILE_SHARE_ALL: u32 = 7;
/// `DELETE` access right: enough for disposition and rename through a handle.
pub const DELETE: u32 = 0x0001_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;

/// The identity of one object on one volume. `created` separates a recreated file from an older
/// one that happens to reuse the same file index.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FileId {
    pub volume: u32,
    pub index: u64,
    pub created: u64,
}

impl FileId {
    pub fn parse(s: &str) -> Option<Self> {
        let mut it = s.split(':');
        let volume = it.next()?.parse().ok()?;
        let index = it.next()?.parse().ok()?;
        let created = it.next()?.parse().ok()?;
        (it.next().is_none()).then_some(Self { volume, index, created })
    }
}

impl std::fmt::Display for FileId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}:{}:{}", self.volume, self.index, self.created)
    }
}

/// How far the file system can prove an object's identity. Only a local NTFS/ReFS volume with a
/// non-zero file index gives a proof that an undo or resume may act on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Strength {
    Strong,
    Weak,
}

/// A handle's identity, if the handle exposes one.
pub fn id_of_handle(handle: HANDLE) -> Option<FileId> {
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    unsafe { GetFileInformationByHandle(handle, &mut info) }.ok()?;
    let index = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    let created = (u64::from(info.ftCreationTime.dwHighDateTime) << 32) | u64::from(info.ftCreationTime.dwLowDateTime);
    Some(FileId { volume: info.dwVolumeSerialNumber, index, created })
}

/// A `File`'s identity, if the handle exposes one.
pub fn id_of_file(file: &File) -> Option<FileId> {
    id_of_handle(HANDLE(file.as_raw_handle()))
}

fn open_raw(path: &Path, access: u32) -> io::Result<File> {
    OpenOptions::new()
        .access_mode(access)
        .share_mode(FILE_SHARE_ALL)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
}

/// The raw identity at `path` (even on a weak file system: callers that need proof must also
/// check [`proof_of_path`]). Links and junctions are opened themselves, never followed.
pub fn id_of_path(path: &Path) -> Option<FileId> {
    let f = open_raw(path, 0).ok()?;
    id_of_file(&f)
}

/// The mount point of the volume `path` is on. `GetVolumePathNameW` resolves drive letters,
/// mounted folders (`C:\mnt\fat\`), `subst` and shares alike, so a weak file system mounted
/// inside an NTFS folder is not mistaken for the NTFS volume that holds the mount point.
fn volume_root(path: &Path) -> Option<String> {
    let w = crate::wide::wide(path.as_os_str());
    let mut buf = [0u16; 1024];
    unsafe { GetVolumePathNameW(PCWSTR(w.as_ptr()), &mut buf) }.ok()?;
    let root = crate::wide::from_wide(&buf);
    (!root.is_empty()).then_some(root)
}

/// Whether a volume mount point is a network share: `\\server\share\`, `\\?\UNC\server\share\`
/// or the same written with a drive letter, which `GetVolumePathNameW` resolves. A share mounted
/// into a local folder is weak even when the server calls its file system NTFS (SF-027-C.1).
fn unc_root(root: &str) -> bool {
    if root.get(..8).is_some_and(|p| p.eq_ignore_ascii_case(r"\\?\UNC\")) {
        return true;
    }
    root.strip_prefix(r"\\?\").unwrap_or(root).starts_with(r"\\")
}

/// The drive-letter root of a path as written (`C:\...`, `\\?\C:\...`), without asking the
/// system where the volume is mounted.
fn letter_root(path: &Path) -> Option<String> {
    let s = path.to_string_lossy();
    let rest = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let mut c = rest.chars();
    match (c.next(), c.next()) {
        (Some(l), Some(':')) if l.is_ascii_alphabetic() => Some(format!("{}:\\", l.to_ascii_uppercase())),
        _ => None,
    }
}

/// Strength of the file system at a volume mount point and the volume serial Windows reports for
/// it. `None` when the volume cannot be asked (treated as weak by callers).
fn query_volume(root: &str) -> Option<(u32, Strength)> {
    let w = wide(root);
    let mut fs = [0u16; 32];
    let mut serial = 0u32;
    if unsafe { GetVolumeInformationW(PCWSTR(w.as_ptr()), None, Some(&mut serial), None, None, Some(&mut fs)) }.is_err() {
        return None;
    }
    let len = fs.iter().position(|&c| c == 0).unwrap_or(fs.len());
    let name = String::from_utf16_lossy(&fs[..len]);
    let s = if name.eq_ignore_ascii_case("NTFS") || name.eq_ignore_ascii_case("ReFS") {
        Strength::Strong
    } else {
        Strength::Weak
    };
    Some((serial, s))
}

/// Whether the file system of `path` gives a durable object identity. A network path is weak
/// even if the server calls itself NTFS: a share can be remounted or point somewhere else.
/// Strong answers are cached per volume mount point together with the volume serial: a path
/// whose handle reports the same serial as its drive root is on that root's volume (the common
/// case, no `GetVolumePathNameW` per file); a different serial means a volume is mounted in a
/// folder, `subst` or a remapped drive, and the real mount point is asked and cached instead.
/// A weak answer is not cached, so a transient failure does not disable proofs until the app
/// restarts (SF-027-C.1).
fn strength_of(path: &Path, serial: Option<u32>) -> Option<Strength> {
    static ROOTS: std::sync::OnceLock<std::sync::Mutex<std::collections::HashMap<String, (u32, Strength)>>> = std::sync::OnceLock::new();
    let roots = ROOTS.get_or_init(Default::default);
    let cached = |root: &str, want: Option<u32>| -> Option<Strength> {
        let known = *roots.lock().unwrap().get(&root.to_lowercase())?;
        // The cached answer belongs to the volume the handle is on: another serial means the
        // letter or mount point now leads to a different volume.
        match want {
            Some(s) if known.0 != s => None,
            _ => Some(known.1),
        }
    };
    let query = |root: &str| -> Option<(u32, Strength)> {
        let v = query_volume(root)?;
        if v.1 == Strength::Strong {
            roots.lock().unwrap().insert(root.to_lowercase(), v);
        }
        Some(v)
    };
    // A cached strong answer for the drive letter that matches the handle's volume serial is
    // returned before asking Windows anything: `is_network_path` alone calls `GetDriveTypeW` per
    // file, which was most of the cost of a small-file copy (SF-027-C.1). A cached letter cannot
    // silently turn into a share: a remapped letter has another serial and misses here.
    if let (Some(root), Some(want)) = (letter_root(path), serial) {
        if let Some(s) = cached(&root, Some(want)) {
            return Some(s);
        }
    }
    if crate::drives::is_network_path(path) {
        return Some(Strength::Weak);
    }
    if let (Some(root), Some(want)) = (letter_root(path), serial) {
        if let Some((root_serial, s)) = query(&root) {
            if root_serial == want {
                return Some(s);
            }
        }
    }
    let root = volume_root(path)?;
    if unc_root(&root) {
        return Some(Strength::Weak);
    }
    if let Some(s) = cached(&root, serial) {
        return Some(s);
    }
    if crate::drives::is_network_path(Path::new(&root)) {
        return Some(Strength::Weak);
    }
    query(&root).map(|(_, s)| s)
}

/// Strength of the file system at `path`; `None` when the volume cannot be asked (treated as
/// weak by identity checks, never as a confirmed weak file system).
pub fn strength(path: &Path) -> Option<Strength> {
    strength_of(path, None)
}

/// Whether `path` is on a file system confirmed to give no durable object identity (FAT/exFAT,
/// a network share). `false` when the volume cannot be asked: an unknown answer must not enable
/// name-based fallback on a volume that may be strong (SF-027-C.1).
pub fn is_weak(path: &Path) -> bool {
    strength_of(path, None) == Some(Strength::Weak)
}

/// Strength of the volume a handle with `serial` is on, for checks that already hold a handle.
/// The file system is asked once per volume serial and mount point instead of once per file
/// copied or undone; a network path (by spelling or by its volume root) is weak and never
/// cached (SF-027-C.1).
fn strength_of_volume(path: &Path, serial: u32) -> Option<Strength> {
    strength_of(path, Some(serial))
}

/// Identity that is strong enough to prove ownership later. `None` on a weak file system or when
/// no identity can be read.
pub fn proof_of_path(path: &Path) -> Option<FileId> {
    let f = open_raw(path, 0).ok()?;
    let id = id_of_file(&f)?;
    (id.index != 0 && strength_of_volume(path, id.volume) == Some(Strength::Strong)).then_some(id)
}

/// Why an identity check could not be used.
#[derive(Debug)]
pub enum VerifyError {
    /// The path no longer exists.
    Missing,
    /// There is no recorded strong identity to compare with (or the file system cannot give one).
    Unproven,
    /// The object at the path is not the recorded one.
    Mismatch,
    Io(io::Error),
}

impl From<io::Error> for VerifyError {
    fn from(e: io::Error) -> Self {
        if e.kind() == io::ErrorKind::NotFound { Self::Missing } else { Self::Io(e) }
    }
}

/// Opens `path` with `access` and returns the handle only if it is still the recorded object.
/// The check and the later operation share this handle.
pub fn open_verified(path: &Path, expected: Option<FileId>, access: u32) -> Result<File, VerifyError> {
    let expected = expected.ok_or(VerifyError::Unproven)?;
    let f = open_raw(path, access)?;
    let id = id_of_file(&f).ok_or(VerifyError::Unproven)?;
    if id.index == 0 || strength_of_volume(path, id.volume) != Some(Strength::Strong) {
        return Err(VerifyError::Unproven);
    }
    if id != expected {
        return Err(VerifyError::Mismatch);
    }
    Ok(f)
}

/// Opens `path` with `DELETE` access while denying delete sharing, so the name cannot be swapped
/// while the handle is held, and checks the opened object's identity against `expected` when one
/// is given. With `expected = None` it opens whatever is at `path` (a fresh replace, or a file on
/// a file system without identities) and returns the identity it could read, if any (SF-027-C.1).
pub fn open_exclusive(path: &Path, expected: Option<FileId>) -> Result<(File, Option<FileId>), VerifyError> {
    let f = OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(1 | 2)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let strong = id_of_file(&f).filter(|i| i.index != 0 && strength_of_volume(path, i.volume) == Some(Strength::Strong));
    match expected {
        Some(want) => {
            let id = strong.ok_or(VerifyError::Unproven)?;
            if id != want {
                return Err(VerifyError::Mismatch);
            }
            Ok((f, Some(id)))
        }
        None => Ok((f, strong)),
    }
}

/// Opens `path` for deletion and verifies its identity while denying delete sharing, so nobody
/// can swap the name between the check and the removal. Used to replace a destination only when
/// it is still the object recorded at planning (SF-027-C.1).
pub fn open_verified_exclusive(path: &Path, expected: Option<FileId>) -> Result<File, VerifyError> {
    let expected = expected.ok_or(VerifyError::Unproven)?;
    let (f, _) = open_exclusive(path, Some(expected))?;
    Ok(f)
}

/// Creates a new file at `path` (never overwriting an existing object) and returns a write
/// handle that denies delete sharing while it is held, so the name cannot be swapped while the
/// file is written, plus its identity on a strong file system (SF-027-C.1). The handle has no
/// `DELETE` access: `CopyFile2` refuses to write into a file someone else may delete.
pub fn create_exclusive(path: &Path) -> io::Result<(File, Option<FileId>)> {
    let f = OpenOptions::new()
        .access_mode(GENERIC_WRITE)
        .share_mode(1 | 2)
        .create_new(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let id = id_of_file(&f).filter(|i| i.index != 0 && strength_of_volume(path, i.volume) == Some(Strength::Strong));
    Ok((f, id))
}

/// Opens an existing file for writing while denying delete sharing (used to carry on a
/// restartable temporary copy), with its identity on a strong file system (SF-027-C.1).
pub fn open_for_write(path: &Path) -> io::Result<(File, Option<FileId>)> {
    let f = OpenOptions::new()
        .access_mode(GENERIC_WRITE)
        .share_mode(1 | 2)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let id = id_of_file(&f).filter(|i| i.index != 0 && strength_of_volume(path, i.volume) == Some(Strength::Strong));
    Ok((f, id))
}

/// NT's own status for a directory that still holds something: the NT form of
/// `ERROR_DIR_NOT_EMPTY` (145), which the caller uses to keep foreign content.
const STATUS_DIRECTORY_NOT_EMPTY: i32 = 0xC0000103u32 as i32;

fn raw_os_error(e: &windows::core::Error) -> i32 {
    let h = e.code().0;
    if h == STATUS_DIRECTORY_NOT_EMPTY {
        return 145;
    }
    h & 0xFFFF
}

/// Deletes the object the handle refers to. A directory that is not empty fails (POSIX semantics
/// on NTFS/ReFS), so no recursive deletion happens by accident.
pub fn delete_handle(file: File) -> io::Result<()> {
    let handle = HANDLE(file.as_raw_handle());
    let info = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0 | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0 | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0,
        ),
    };
    let r = unsafe {
        SetFileInformationByHandle(
            handle,
            FileDispositionInfoEx,
            &info as *const _ as *const core::ffi::c_void,
            std::mem::size_of::<FILE_DISPOSITION_INFO_EX>() as u32,
        )
    };
    match r {
        Ok(()) => {}
        Err(e) => {
            let code = raw_os_error(&e);
            // Older file systems (or a filter driver) may not know the Ex class. Only fall back
            // when the class itself is refused, never when the directory is non-empty.
            if matches!(code, 1 | 50 | 87) {
                let basic = FILE_DISPOSITION_INFO { DeleteFile: true };
                unsafe {
                    SetFileInformationByHandle(
                        handle,
                        FileDispositionInfo,
                        &basic as *const _ as *const core::ffi::c_void,
                        std::mem::size_of::<FILE_DISPOSITION_INFO>() as u32,
                    )
                }
                .map_err(|e| io::Error::from_raw_os_error(raw_os_error(&e)))?;
            } else {
                return Err(io::Error::from_raw_os_error(code));
            }
        }
    }
    // Close the handle before reporting success: without POSIX semantics deletion happens on close.
    drop(file);
    Ok(())
}

/// Renames the object the handle refers to, keeping the handle open on it (so a later rename
/// back or delete acts on the same verified object). With `replace = false` an existing
/// destination makes the call fail instead of being overwritten.
pub fn rename_handle_keep(file: &File, to: &Path, replace: bool) -> io::Result<()> {
    let w = long_path(to);
    let name = &w[..w.len().saturating_sub(1)];
    let name_bytes = name.len() * 2;
    let offset = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    // Windows reads the name as a counted string but still expects a NUL after it; a buffer of
    // exactly `offset + name_bytes` made the new name pick up bytes past the buffer (SF-027-C.1).
    let total = offset + name_bytes + 2;
    let mut buf = vec![0u64; total.div_ceil(8)];
    let info = buf.as_mut_ptr() as *mut FILE_RENAME_INFO;
    unsafe {
        (*info).Anonymous.ReplaceIfExists = replace;
        (*info).RootDirectory = HANDLE(std::ptr::null_mut());
        (*info).FileNameLength = name_bytes as u32;
        std::ptr::copy_nonoverlapping(name.as_ptr(), (*info).FileName.as_mut_ptr(), name.len());
    }
    let handle = HANDLE(file.as_raw_handle());
    unsafe {
        SetFileInformationByHandle(
            handle,
            FileRenameInfo,
            buf.as_ptr() as *const core::ffi::c_void,
            total as u32,
        )
    }
    .map_err(|e| io::Error::from_raw_os_error(raw_os_error(&e)))
}

/// Renames the object the handle refers to. With `replace = false` an existing destination makes
/// the call fail instead of being overwritten.
pub fn rename_handle(file: File, to: &Path, replace: bool) -> io::Result<()> {
    rename_handle_keep(&file, to, replace)?;
    drop(file);
    Ok(())
}

/// Whether an I/O error from [`rename_handle`] means the destination name is taken. Access
/// denied (5) is not included: callers that need it check whether the path exists (SF-027-C.1).
pub fn is_destination_occupied(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(80) | Some(183))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rf-fileid-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn id_is_stable_across_rename_and_changes_when_recreated() {
        let d = tmp("stable");
        let a = d.join("a.txt");
        std::fs::write(&a, b"one").unwrap();
        let id1 = id_of_path(&a).expect("identity");
        let b = d.join("b.txt");
        std::fs::rename(&a, &b).unwrap();
        assert_eq!(id_of_path(&b), Some(id1), "rename keeps the identity");
        std::fs::remove_file(&b).unwrap();
        std::fs::write(&b, b"two").unwrap();
        let id2 = id_of_path(&b).expect("identity");
        assert_ne!(id2, id1, "a recreated file is a different object");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn open_verified_rejects_a_swapped_path() {
        let d = tmp("swap");
        let a = d.join("a.txt");
        let b = d.join("b.txt");
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        let id = id_of_path(&a).expect("identity");
        std::fs::remove_file(&a).unwrap();
        std::fs::rename(&b, &a).unwrap();
        let err = open_verified(&a, Some(id), DELETE).expect_err("another object");
        assert!(matches!(err, VerifyError::Mismatch), "{err:?}");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn create_exclusive_never_overwrites_and_keeps_its_identity_while_written() {
        let d = tmp("exclusive-create");
        let dst = d.join("dst.txt");
        let (file, id) = create_exclusive(&dst).expect("created");
        assert!(id.is_some(), "a strong file system gives an identity");
        assert!(matches!(create_exclusive(&dst), Err(e) if e.kind() == io::ErrorKind::AlreadyExists), "an existing object is never overwritten");
        // Nobody can swap or delete the name while the handle is held.
        assert!(std::fs::remove_file(&dst).is_err(), "delete sharing is denied");
        let src = d.join("src.txt");
        std::fs::write(&src, b"data").unwrap();
        let (s, t) = (crate::wide::long_path(&src), crate::wide::long_path(&dst));
        let r = unsafe {
            windows::Win32::Storage::FileSystem::CopyFile2(
                windows::core::PCWSTR(s.as_ptr()),
                windows::core::PCWSTR(t.as_ptr()),
                None,
            )
        };
        assert!(r.is_ok(), "CopyFile2 writes into the file we created: {r:?}");
        assert_eq!(id_of_file(&file), id, "the identity recorded before the copy is the copied object");
        assert_eq!(std::fs::read(&dst).unwrap(), b"data");
        drop(file);
        let opened = open_for_write(&dst).expect("reopened");
        assert_eq!(opened.1, id);
        drop(opened);
        std::fs::remove_file(&dst).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn open_verified_exclusive_blocks_a_swap_and_rejects_other_objects() {
        let d = tmp("exclusive");
        let a = d.join("a.txt");
        let b = d.join("b.txt");
        std::fs::write(&a, b"planned").unwrap();
        let id = proof_of_path(&a).expect("identity");
        assert!(matches!(open_verified_exclusive(&a, None), Err(VerifyError::Unproven)), "no recorded proof");
        let handle = open_verified_exclusive(&a, Some(id)).expect("verified handle");
        // While the handle is open nobody can delete or replace the name.
        assert!(std::fs::remove_file(&a).is_err(), "delete sharing is denied");
        std::fs::write(&b, b"other").unwrap();
        assert!(std::fs::rename(&b, &a).is_err(), "the name cannot be swapped while the handle is open");
        assert_eq!(std::fs::read(&a).unwrap(), b"planned");
        drop(handle);
        std::fs::remove_file(&a).unwrap();
        std::fs::rename(&b, &a).unwrap();
        assert!(matches!(open_verified_exclusive(&a, Some(id)), Err(VerifyError::Mismatch)), "another object at the path");
        assert!(matches!(open_verified_exclusive(&d.join("missing"), Some(id)), Err(VerifyError::Missing)));
        // A read-only destination is still removed through its verified handle.
        let ro = d.join("ro.txt");
        std::fs::write(&ro, b"ro").unwrap();
        let ro_id = proof_of_path(&ro).expect("identity");
        let mut perms = std::fs::metadata(&ro).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&ro, perms).unwrap();
        let handle = open_verified_exclusive(&ro, Some(ro_id)).expect("verified handle");
        delete_handle(handle).expect("read-only destination removed");
        assert!(!ro.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn handle_operations_act_on_the_opened_object_not_the_path() {
        let d = tmp("handle");
        let a = d.join("a.txt");
        let moved = d.join("moved.txt");
        std::fs::write(&a, b"opened").unwrap();
        let id = id_of_path(&a).expect("identity");
        let handle = open_verified(&a, Some(id), DELETE).expect("verified handle");
        std::fs::rename(&a, &moved).unwrap();
        std::fs::write(&a, b"new file at the old path").unwrap();
        delete_handle(handle).unwrap();
        assert!(!moved.exists(), "the opened object was deleted");
        assert_eq!(std::fs::read(&a).unwrap(), b"new file at the old path", "the swapped path was not touched");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn rename_handle_without_replace_refuses_an_occupied_destination() {
        let d = tmp("rename");
        let a = d.join("a.txt");
        let b = d.join("b.txt");
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        let id = id_of_path(&a).expect("identity");
        let handle = open_verified(&a, Some(id), DELETE).expect("verified handle");
        let err = rename_handle(handle, &b, false).expect_err("destination exists");
        assert!(is_destination_occupied(&err) || std::fs::symlink_metadata(&b).is_ok(), "{err:?}");
        assert_eq!(std::fs::read(&a).unwrap(), b"a");
        assert_eq!(std::fs::read(&b).unwrap(), b"b");
        let handle = open_verified(&a, Some(id), DELETE).expect("verified handle");
        rename_handle(handle, &b, true).unwrap();
        assert!(!a.exists());
        assert_eq!(std::fs::read(&b).unwrap(), b"a");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn open_exclusive_pins_files_and_folders_and_checks_identity_when_asked() {
        let d = tmp("open-exclusive");
        let a = d.join("a.txt");
        let b = d.join("b.txt");
        std::fs::write(&a, b"planned").unwrap();
        std::fs::write(&b, b"other").unwrap();
        let id = proof_of_path(&a).expect("identity");
        let other = proof_of_path(&b).expect("identity");
        let (handle, seen) = open_exclusive(&a, Some(id)).expect("verified handle");
        assert_eq!(seen, Some(id));
        assert!(std::fs::remove_file(&a).is_err(), "delete sharing is denied");
        drop(handle);
        assert!(matches!(open_exclusive(&a, Some(other)), Err(VerifyError::Mismatch)));
        assert!(matches!(open_exclusive(&d.join("missing"), Some(id)), Err(VerifyError::Missing)));
        // Without an expected identity the handle still pins the object that is opened.
        let (handle, seen) = open_exclusive(&a, None).expect("opened");
        assert_eq!(seen, Some(id));
        assert!(std::fs::rename(&a, d.join("moved.txt")).is_err(), "the name cannot be swapped while the handle is held");
        drop(handle);
        // Folders can be opened the same way for a handle-based move or delete.
        let sub = d.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let sub_id = proof_of_path(&sub).expect("folder identity");
        let (handle, seen) = open_exclusive(&sub, Some(sub_id)).expect("folder handle");
        assert_eq!(seen, Some(sub_id));
        let moved = d.join("moved-sub");
        rename_handle_keep(&handle, &moved, false).expect("folder moved through its handle");
        drop(handle);
        assert!(!sub.exists() && moved.is_dir());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_verified_handle_can_move_an_object_aside_and_delete_it() {
        let d = tmp("aside");
        let a = d.join("a.txt");
        let old = d.join("old.rfpart");
        std::fs::write(&a, b"original").unwrap();
        let id = proof_of_path(&a).expect("identity");
        let handle = open_verified_exclusive(&a, Some(id)).expect("verified handle");
        rename_handle_keep(&handle, &old, false).expect("moved aside");
        assert!(!a.exists());
        assert_eq!(std::fs::read(&old).unwrap(), b"original");
        // The name cannot be swapped while the handle is still held on the object.
        let other = d.join("other.txt");
        std::fs::write(&other, b"new").unwrap();
        std::fs::rename(&other, &old).unwrap_err();
        // Putting it back and deleting it both go through the same handle.
        rename_handle_keep(&handle, &a, false).expect("moved back");
        assert_eq!(std::fs::read(&a).unwrap(), b"original");
        delete_handle(handle).expect("deleted through the same handle");
        assert!(!a.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn network_roots_are_never_taken_for_a_local_volume() {
        assert!(unc_root(r"\\server\share\"));
        assert!(unc_root(r"\\?\UNC\server\share\"));
        assert!(!unc_root(r"C:\"));
        assert!(!unc_root(r"\\?\C:\"));
        assert_eq!(strength(Path::new(r"\\server\share\x")), Some(Strength::Weak));
        assert_eq!(strength(Path::new(r"\\?\UNC\server\share\x")), Some(Strength::Weak));
        assert!(is_weak(Path::new(r"\\server\share\x")));
    }

    #[test]
    fn proof_is_only_offered_on_a_strong_file_system() {
        let d = tmp("proof");
        let a = d.join("a.txt");
        std::fs::write(&a, b"x").unwrap();
        let id = id_of_path(&a).expect("identity");
        assert_eq!(proof_of_path(&a), (strength(&a) == Some(Strength::Strong)).then_some(id));
        assert_eq!(proof_of_path(&d.join("missing")), None);
        let _ = std::fs::remove_dir_all(&d);
    }
}
