//! Handle-based Undo of copies and moves (SF-027-C.1).
//!
//! An undo never deletes or moves an object because a path exists: it opens the path, checks the
//! handle's identity against the recorded one, and acts through that same handle. A folder tree
//! is removed entry by entry (only proven files, then only empty proven folders), so foreign
//! files that appeared in it are never deleted and a recreated folder is left alone.

use std::io;
use std::path::Path;

use crate::fileid::{self, FileId, VerifyError};
use crate::fileops::{TreeProof, UndoExclusion, UndoItem, UndoReport};

/// Only `ERROR_DIR_NOT_EMPTY` (145) means foreign content is left in a folder. Access denied (5)
/// or any other failure is reported as unsupported instead of being mistaken for content (SF-027-C.1).
fn dir_not_empty(e: &io::Error) -> bool {
    e.raw_os_error() == Some(145)
}

/// Whether an error means the destination name is taken: Windows says so, or something is at the
/// path (access denied on an occupied name is still an occupied name; SF-027-C.1).
fn occupied(e: &io::Error, path: &Path) -> bool {
    fileid::is_destination_occupied(e) || std::fs::symlink_metadata(path).is_ok()
}

fn exclusion(err: VerifyError) -> UndoExclusion {
    match err {
        VerifyError::Unproven => UndoExclusion::Unproven,
        VerifyError::Mismatch => UndoExclusion::IdentityMismatch,
        VerifyError::Missing => UndoExclusion::Unsupported,
        VerifyError::Io(_) => UndoExclusion::Unsupported,
    }
}

/// Records an exclusion once: a folder tree can hit the same reason at several levels and the
/// report counts each kind once (SF-027-C.1).
fn exclude(report: &mut UndoReport, why: UndoExclusion) {
    if !report.excluded.contains(&why) {
        report.excluded.push(why);
    }
}

/// What removing one proven object did.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Removed {
    /// The object was removed.
    Yes,
    /// It was already gone.
    Gone,
    /// It was left because the object is not ours or something foreign is inside it.
    Foreign,
    /// It could not be removed for another reason (reported).
    Failed,
}

/// Deletes one object at `path` if its handle still has `expected` identity. Returns what
/// happened so a folder can tell foreign content from another failure (SF-027-C.1).
fn remove_verified(path: &Path, expected: FileId, report: &mut UndoReport) -> Removed {
    match fileid::open_verified(path, Some(expected), fileid::DELETE) {
        Ok(handle) => match fileid::delete_handle(handle) {
            Ok(()) => Removed::Yes,
            Err(e) if dir_not_empty(&e) => {
                exclude(report, UndoExclusion::ForeignContentKept);
                Removed::Foreign
            }
            Err(e) => {
                log::warn!("undo: could not remove {}: {e}", path.display());
                exclude(report, UndoExclusion::Unsupported);
                Removed::Failed
            }
        },
        Err(VerifyError::Missing) => Removed::Gone,
        Err(e) => {
            let foreign = matches!(e, VerifyError::Mismatch | VerifyError::Unproven);
            exclude(report, exclusion(e));
            if foreign { Removed::Foreign } else { Removed::Failed }
        }
    }
}

/// Removes a new folder tree: proven files first, then proven folders deepest first, then the
/// root. A folder that still holds anything not proven to be ours stays.
fn remove_tree(item: &UndoItem, tree: &TreeProof, cancel: &dyn Fn() -> bool, report: &mut UndoReport) {
    let Some(root_id) = item.proof else {
        exclude(report, UndoExclusion::Unproven);
        return;
    };
    let root = if tree.root.as_os_str().is_empty() { item.dst.as_path() } else { tree.root.as_path() };
    let root_handle = match fileid::open_verified(root, Some(root_id), fileid::DELETE) {
        Ok(h) => h,
        Err(VerifyError::Missing) => return,
        Err(e) => {
            exclude(report, exclusion(e));
            return;
        }
    };
    let mut left_foreign = false;
    // A proven entry that could not be removed for another reason leaves the cause of a
    // non-empty folder unknown. An entry that was already gone (Gone) does not: a folder that
    // still holds something after the planned removals holds foreign content (SF-027-C.1).
    let mut left_unexplained = false;
    for e in tree.entries.iter().filter(|e| !e.is_dir) {
        if cancel() {
            return;
        }
        match remove_verified(&root.join(&e.rel), e.id, report) {
            Removed::Yes => {}
            Removed::Foreign => left_foreign = true,
            Removed::Failed => left_unexplained = true,
            Removed::Gone => {}
        }
    }
    let mut dirs: Vec<_> = tree.entries.iter().filter(|e| e.is_dir).collect();
    dirs.sort_by(|a, b| b.rel.components().count().cmp(&a.rel.components().count()).then_with(|| b.rel.cmp(&a.rel)));
    for e in dirs {
        if cancel() {
            return;
        }
        match remove_verified(&root.join(&e.rel), e.id, report) {
            Removed::Yes => {}
            Removed::Foreign => left_foreign = true,
            Removed::Failed => left_unexplained = true,
            Removed::Gone => {}
        }
    }
    if cancel() {
        return;
    }
    match fileid::delete_handle(root_handle) {
        Ok(()) => {
            report.removed += 1;
            if item.replace {
                exclude(report, UndoExclusion::ReplacedOriginal);
            }
        }
        // Not empty: when a proven entry was left for another reason the cause is unknown, so
        // it is reported as unsupported instead of claiming foreign content (SF-027-C.1).
        Err(e) if dir_not_empty(&e) => {
            if left_foreign || !left_unexplained {
                exclude(report, UndoExclusion::ForeignContentKept);
            } else {
                exclude(report, UndoExclusion::Unsupported);
            }
        }
        Err(e) => {
            log::warn!("undo: could not remove folder {}: {e}", root.display());
            exclude(report, UndoExclusion::Unsupported);
        }
    }
}

/// Undoes a copy: removes the objects the copy made, each only when its handle still has the
/// recorded identity. Folder trees are removed only object by object; foreign content is kept.
pub fn undo_copy(items: &[UndoItem], cancel: &dyn Fn() -> bool) -> UndoReport {
    let mut report = UndoReport::default();
    let mut deferred: Vec<&UndoItem> = Vec::new();
    for item in items {
        if cancel() {
            return report;
        }
        let Some(tree) = &item.tree else {
            if item.is_dir {
                deferred.push(item);
                continue;
            }
            match item.proof {
                None => exclude(&mut report, UndoExclusion::Unproven),
                Some(proof) => {
                    if remove_verified(&item.dst, proof, &mut report) == Removed::Yes {
                        report.removed += 1;
                        if item.replace {
                            exclude(&mut report, UndoExclusion::ReplacedOriginal);
                        }
                    }
                }
            }
            continue;
        };
        remove_tree(item, tree, cancel, &mut report);
    }
    // Folder items without a tree proof (shell results): try only when the folder is empty.
    deferred.sort_by(|a, b| b.dst.components().count().cmp(&a.dst.components().count()).then_with(|| b.dst.cmp(&a.dst)));
    for item in deferred {
        if cancel() {
            return report;
        }
        match item.proof {
            None => exclude(&mut report, UndoExclusion::Unproven),
            Some(proof) => {
                if remove_verified(&item.dst, proof, &mut report) == Removed::Yes {
                    report.removed += 1;
                    if item.replace {
                        exclude(&mut report, UndoExclusion::ReplacedOriginal);
                    }
                }
            }
        }
    }
    report
}

/// Removes a file this undo created after a failed copy back, through its handle only.
fn remove_created(path: &Path, id: Option<FileId>) {
    match id {
        Some(id) => {
            let mut discard = UndoReport::default();
            remove_verified(path, id, &mut discard);
        }
        // A file system without identities: the file was created exclusively under a name that
        // was free, and is removed through a fresh handle (never by path). On a strong file
        // system a missing identity means it could not be read, so nothing is removed by path
        // (SF-027-C.1).
        None => {
            if fileid::is_weak(path) {
                if let Ok((h, _)) = fileid::open_exclusive(path, None) {
                    let _ = fileid::delete_handle(h);
                }
            }
        }
    }
}

fn copy_back_verified(src: &Path, dst: &Path, proof: FileId, report: &mut UndoReport) -> bool {
    // Hold the moved object through a handle that denies delete sharing for the whole copy, so
    // its path cannot be swapped for another object while `CopyFile2` reads it (SF-027-C.1).
    let handle = match fileid::open_verified_exclusive(dst, Some(proof)) {
        Ok(h) => h,
        Err(VerifyError::Missing) => return false,
        Err(e) => {
            exclude(report, exclusion(e));
            return false;
        }
    };
    // Across volumes: copy into a file created exclusively (never overwriting anything that
    // appeared at the source path), then delete the verified source through its handle.
    if std::fs::symlink_metadata(src).is_ok() {
        exclude(report, UndoExclusion::DestinationOccupied);
        return false;
    }
    let Some(parent) = src.parent() else {
        exclude(report, UndoExclusion::Unsupported);
        return false;
    };
    if let Err(e) = std::fs::create_dir_all(parent) {
        log::warn!("undo: could not make {}: {e}", parent.display());
        exclude(report, UndoExclusion::Unsupported);
        return false;
    }
    let (held, copied_id) = match fileid::create_exclusive(src) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            exclude(report, UndoExclusion::DestinationOccupied);
            return false;
        }
        Err(e) => {
            log::warn!("undo: could not make {}: {e}", src.display());
            exclude(report, UndoExclusion::Unsupported);
            return false;
        }
    };
    let (from, to) = (crate::wide::long_path(dst), crate::wide::long_path(src));
    let r = unsafe {
        windows::Win32::Storage::FileSystem::CopyFile2(
            windows::core::PCWSTR(from.as_ptr()),
            windows::core::PCWSTR(to.as_ptr()),
            None,
        )
    };
    drop(held);
    if let Err(e) = r {
        drop(handle);
        remove_created(src, copied_id);
        log::warn!("undo: copy back {}: {e}", src.display());
        exclude(report, UndoExclusion::Unsupported);
        return false;
    }
    match fileid::delete_handle(handle) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("undo: could not remove moved source {}: {e}", dst.display());
            exclude(report, UndoExclusion::Unsupported);
            false
        }
    }
}

fn move_back_verified(dst: &Path, src: &Path, proof: FileId, report: &mut UndoReport) -> bool {
    let handle = match fileid::open_verified(dst, Some(proof), fileid::DELETE) {
        Ok(h) => h,
        Err(VerifyError::Missing) => return false,
        Err(e) => {
            exclude(report, exclusion(e));
            return false;
        }
    };
    if let Some(parent) = src.parent() {
        if let Err(e) = std::fs::create_dir_all(parent) {
            log::warn!("undo: could not make {}: {e}", parent.display());
            exclude(report, UndoExclusion::Unsupported);
            return false;
        }
    }
    match fileid::rename_handle(handle, src, false) {
        Ok(()) => true,
        Err(e) if occupied(&e, src) => {
            exclude(report, UndoExclusion::DestinationOccupied);
            false
        }
        Err(e) if e.raw_os_error() == Some(17) => copy_back_verified(src, dst, proof, report),
        Err(e) => {
            log::warn!("undo: could not move back {}: {e}", dst.display());
            exclude(report, UndoExclusion::Unsupported);
            false
        }
    }
}

/// Moves a folder tree back across volumes: copies each proven entry, then deletes it through
/// its verified handle; foreign content stays. Returns true when the destination root was removed.
fn move_tree_back_cross_volume(item: &UndoItem, tree: &TreeProof, cancel: &dyn Fn() -> bool, report: &mut UndoReport) -> bool {
    let Some(root_id) = item.proof else {
        exclude(report, UndoExclusion::Unproven);
        return false;
    };
    let root = if tree.root.as_os_str().is_empty() { item.dst.as_path() } else { tree.root.as_path() };
    let root_handle = match fileid::open_verified(root, Some(root_id), fileid::DELETE) {
        Ok(h) => h,
        Err(VerifyError::Missing) => return false,
        Err(e) => {
            exclude(report, exclusion(e));
            return false;
        }
    };
    if std::fs::symlink_metadata(&item.src).is_ok() {
        exclude(report, UndoExclusion::DestinationOccupied);
        return false;
    }
    if let Err(e) = std::fs::create_dir(&item.src) {
        exclude(report, if e.kind() == io::ErrorKind::AlreadyExists {
            UndoExclusion::DestinationOccupied
        } else {
            UndoExclusion::Unsupported
        });
        return false;
    }
    let mut dirs: Vec<_> = tree.entries.iter().filter(|e| e.is_dir).collect();
    dirs.sort_by(|a, b| a.rel.components().count().cmp(&b.rel.components().count()).then_with(|| a.rel.cmp(&b.rel)));
    for e in &dirs {
        if cancel() {
            // Stopping leaves what was already copied at the source; nothing is lost.
            return false;
        }
        let target = item.src.join(&e.rel);
        if let Err(err) = std::fs::create_dir(&target) {
            exclude(report, if err.kind() == io::ErrorKind::AlreadyExists {
                UndoExclusion::DestinationOccupied
            } else {
                UndoExclusion::Unsupported
            });
            return false;
        }
    }
    for e in tree.entries.iter().filter(|e| !e.is_dir) {
        if cancel() {
            // Stopping leaves what was already copied at the source; nothing is lost.
            return false;
        }
        let from = root.join(&e.rel);
        let to = item.src.join(&e.rel);
        let handle = match fileid::open_verified(&from, Some(e.id), fileid::DELETE) {
            Ok(h) => h,
            Err(VerifyError::Missing) => continue,
            Err(err) => {
                exclude(report, exclusion(err));
                return false;
            }
        };
        // Created exclusively: a file that appeared at the target name is never overwritten.
        let (held, copied_id) = match fileid::create_exclusive(&to) {
            Ok(v) => v,
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                drop(handle);
                exclude(report, UndoExclusion::DestinationOccupied);
                return false;
            }
            Err(err) => {
                drop(handle);
                log::warn!("undo: could not make {}: {err}", to.display());
                exclude(report, UndoExclusion::Unsupported);
                return false;
            }
        };
        let (f, t) = (crate::wide::long_path(&from), crate::wide::long_path(&to));
        let copied = unsafe {
            windows::Win32::Storage::FileSystem::CopyFile2(
                windows::core::PCWSTR(f.as_ptr()),
                windows::core::PCWSTR(t.as_ptr()),
                None,
            )
        };
        drop(held);
        if let Err(err) = copied {
            drop(handle);
            remove_created(&to, copied_id);
            log::warn!("undo: copy back {}: {err}", to.display());
            exclude(report, UndoExclusion::Unsupported);
            return false;
        }
        if let Err(err) = fileid::delete_handle(handle) {
            log::warn!("undo: could not remove {}: {err}", from.display());
            exclude(report, UndoExclusion::Unsupported);
            return false;
        }
    }
    let mut deepest: Vec<_> = tree.entries.iter().filter(|e| e.is_dir).collect();
    deepest.sort_by(|a, b| b.rel.components().count().cmp(&a.rel.components().count()).then_with(|| b.rel.cmp(&a.rel)));
    for e in deepest {
        if cancel() {
            return false;
        }
        let _ = remove_verified(&root.join(&e.rel), e.id, report);
    }
    if cancel() {
        return false;
    }
    match fileid::delete_handle(root_handle) {
        Ok(()) => {
            report.removed += 1;
            true
        }
        Err(e) if dir_not_empty(&e) => {
            exclude(report, UndoExclusion::ForeignContentKept);
            false
        }
        Err(e) => {
            log::warn!("undo: could not remove folder {}: {e}", root.display());
            exclude(report, UndoExclusion::Unsupported);
            false
        }
    }
}

/// Undoes a move: puts each object back at its source through its verified handle, without
/// replacing anything that now occupies the source path.
pub fn undo_move(items: &[UndoItem], cancel: &dyn Fn() -> bool) -> UndoReport {
    let mut report = UndoReport::default();
    for item in items {
        if cancel() {
            return report;
        }
        let Some(proof) = item.proof else {
            exclude(&mut report, UndoExclusion::Unproven);
            continue;
        };
        if let Some(tree) = &item.tree {
            match fileid::open_verified(&item.dst, Some(proof), fileid::DELETE) {
                Ok(handle) => {
                    if let Some(parent) = item.src.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    match fileid::rename_handle(handle, &item.src, false) {
                        Ok(()) => {
                            report.removed += 1;
                            if item.replace {
                                exclude(&mut report, UndoExclusion::ReplacedOriginal);
                            }
                        }
                        Err(e) if occupied(&e, &item.src) => {
                            exclude(&mut report, UndoExclusion::DestinationOccupied);
                        }
                        Err(e) if e.raw_os_error() == Some(17) => {
                            if move_tree_back_cross_volume(item, tree, cancel, &mut report) && item.replace {
                                exclude(&mut report, UndoExclusion::ReplacedOriginal);
                            }
                        }
                        Err(e) => {
                            log::warn!("undo: could not move folder back {}: {e}", item.dst.display());
                            exclude(&mut report, UndoExclusion::Unsupported);
                        }
                    }
                }
                Err(VerifyError::Missing) => {}
                Err(e) => exclude(&mut report, exclusion(e)),
            }
            continue;
        }
        if move_back_verified(&item.dst, &item.src, proof, &mut report) {
            report.removed += 1;
            if item.replace {
                exclude(&mut report, UndoExclusion::ReplacedOriginal);
            }
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fileops::TreeEntry;
    use std::path::PathBuf;

    fn base(name: &str) -> PathBuf {
        let b = std::env::temp_dir().join(format!("rf-undofs-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&b);
        std::fs::create_dir_all(&b).unwrap();
        b
    }

    fn never() -> impl Fn() -> bool {
        || false
    }

    fn item(src: &Path, dst: &Path) -> UndoItem {
        UndoItem::plain(src.to_path_buf(), dst.to_path_buf(), fileid::proof_of_path(dst), false)
    }

    fn tree_item(src: &Path, dst: &Path) -> UndoItem {
        let root_id = fileid::proof_of_path(dst).expect("root identity");
        let mut entries = Vec::new();
        let mut stack = vec![dst.to_path_buf()];
        while let Some(d) = stack.pop() {
            for e in std::fs::read_dir(&d).unwrap().flatten() {
                let p = e.path();
                let ft = e.file_type().unwrap();
                let rel = p.strip_prefix(dst).unwrap().to_path_buf();
                let id = fileid::proof_of_path(&p).expect("entry identity");
                entries.push(TreeEntry { rel, id, is_dir: ft.is_dir() });
                if ft.is_dir() {
                    stack.push(p);
                }
            }
        }
        UndoItem {
            src: src.to_path_buf(),
            dst: dst.to_path_buf(),
            proof: Some(root_id),
            is_dir: true,
            tree: Some(std::sync::Arc::new(TreeProof { root: dst.to_path_buf(), root_id, entries })),
            replace: false,
        }
    }

    #[test]
    fn undo_copy_removes_proven_destination_and_skips_foreign_one() {
        let b = base("copy");
        let src = b.join("src.txt");
        let dst = b.join("dst.txt");
        std::fs::write(&src, b"src").unwrap();
        std::fs::write(&dst, b"ours").unwrap();
        let ours = item(&src, &dst);
        let r = undo_copy(std::slice::from_ref(&ours), &never());
        assert_eq!(r, UndoReport { removed: 1, excluded: vec![] });
        assert!(!dst.exists());
        assert_eq!(std::fs::read(&src).unwrap(), b"src");

        std::fs::write(&dst, b"ours").unwrap();
        let swapped = item(&src, &dst);
        std::fs::remove_file(&dst).unwrap();
        std::fs::write(&dst, b"foreign").unwrap();
        let r = undo_copy(std::slice::from_ref(&swapped), &never());
        assert_eq!(r, UndoReport { removed: 0, excluded: vec![UndoExclusion::IdentityMismatch] });
        assert_eq!(std::fs::read(&dst).unwrap(), b"foreign");
        assert_eq!(std::fs::read(&src).unwrap(), b"src");
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn undo_copy_unproven_item_is_left_alone() {
        let b = base("unproven");
        let src = b.join("src.txt");
        let dst = b.join("dst.txt");
        std::fs::write(&src, b"src").unwrap();
        std::fs::write(&dst, b"mine").unwrap();
        let item = UndoItem::plain(src, dst.clone(), None, false);
        let r = undo_copy(&[item], &never());
        assert_eq!(r, UndoReport { removed: 0, excluded: vec![UndoExclusion::Unproven] });
        assert_eq!(std::fs::read(&dst).unwrap(), b"mine");
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn undo_copy_tree_removes_only_proven_and_empty() {
        let b = base("tree");
        let src = b.join("src");
        let clean = b.join("clean");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::create_dir_all(clean.join("sub")).unwrap();
        std::fs::write(clean.join("a.txt"), b"a").unwrap();
        std::fs::write(clean.join("sub/b.txt"), b"b").unwrap();
        let clean_item = tree_item(&src, &clean);
        let r = undo_copy(&[clean_item], &never());
        assert_eq!(r, UndoReport { removed: 1, excluded: vec![] });
        assert!(!clean.exists(), "an empty proven tree is removed completely");

        let mixed = b.join("mixed");
        std::fs::create_dir_all(mixed.join("sub")).unwrap();
        std::fs::write(mixed.join("a.txt"), b"a").unwrap();
        std::fs::write(mixed.join("sub/b.txt"), b"b").unwrap();
        let mixed_item = tree_item(&src, &mixed);
        std::fs::write(mixed.join("foreign.txt"), b"foreign").unwrap();
        let r = undo_copy(&[mixed_item], &never());
        assert_eq!(r, UndoReport { removed: 0, excluded: vec![UndoExclusion::ForeignContentKept] });
        assert_eq!(std::fs::read(mixed.join("foreign.txt")).unwrap(), b"foreign");
        assert!(!mixed.join("a.txt").exists(), "proven files are removed");
        assert!(!mixed.join("sub").exists(), "proven empty folders are removed");
        assert!(mixed.is_dir(), "the folder holding foreign content stays");
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn undo_copy_tree_skips_recreated_root() {
        let b = base("recreated");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(dst.join("sub")).unwrap();
        std::fs::write(dst.join("sub/a.txt"), b"ours").unwrap();
        let item = tree_item(&src, &dst);
        std::fs::remove_dir_all(&dst).unwrap();
        std::fs::create_dir_all(dst.join("sub")).unwrap();
        std::fs::write(dst.join("sub/a.txt"), b"recreated").unwrap();
        let r = undo_copy(&[item], &never());
        assert_eq!(r, UndoReport { removed: 0, excluded: vec![UndoExclusion::IdentityMismatch] });
        assert_eq!(std::fs::read(dst.join("sub/a.txt")).unwrap(), b"recreated");
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn undo_copy_replace_reports_original_not_restored() {
        let b = base("replace");
        let src = b.join("src.txt");
        let dst = b.join("dst.txt");
        std::fs::write(&src, b"new").unwrap();
        std::fs::write(&dst, b"new").unwrap();
        let mut item = item(&src, &dst);
        item.replace = true;
        let r = undo_copy(&[item], &never());
        assert_eq!(r, UndoReport { removed: 1, excluded: vec![UndoExclusion::ReplacedOriginal] });
        assert!(!dst.exists(), "the new file is gone and the replaced original is not restored");
        assert_eq!(std::fs::read(&src).unwrap(), b"new");
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn undo_move_skips_foreign_destination_and_occupied_source() {
        let b = base("move");
        let src = b.join("src.txt");
        let dst = b.join("dst.txt");
        std::fs::write(&dst, b"moved").unwrap();
        let moved = item(&src, &dst);
        // The destination was swapped for another object.
        std::fs::remove_file(&dst).unwrap();
        std::fs::write(&dst, b"foreign").unwrap();
        let r = undo_move(std::slice::from_ref(&moved), &never());
        assert_eq!(r, UndoReport { removed: 0, excluded: vec![UndoExclusion::IdentityMismatch] });
        assert_eq!(std::fs::read(&dst).unwrap(), b"foreign");
        assert!(!src.exists(), "the original source path is not created for a foreign destination");

        // The destination is still ours, but the original source path is now occupied.
        std::fs::remove_file(&dst).unwrap();
        std::fs::write(&dst, b"moved").unwrap();
        let moved = item(&src, &dst);
        std::fs::write(&src, b"user's new file").unwrap();
        let r = undo_move(&[moved], &never());
        assert_eq!(r, UndoReport { removed: 0, excluded: vec![UndoExclusion::DestinationOccupied] });
        assert_eq!(std::fs::read(&src).unwrap(), b"user's new file");
        assert_eq!(std::fs::read(&dst).unwrap(), b"moved");
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn undo_move_puts_proven_file_back() {
        let b = base("move-back");
        let src_dir = b.join("from");
        let dst_dir = b.join("to");
        std::fs::create_dir_all(&src_dir).unwrap();
        std::fs::create_dir_all(&dst_dir).unwrap();
        let src = src_dir.join("a.txt");
        let dst = dst_dir.join("a.txt");
        std::fs::write(&dst, b"moved").unwrap();
        let moved = item(&src, &dst);
        let r = undo_move(&[moved], &never());
        assert_eq!(r, UndoReport { removed: 1, excluded: vec![] });
        assert_eq!(std::fs::read(&src).unwrap(), b"moved");
        assert!(!dst.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn undo_move_tree_back_same_volume() {
        let b = base("tree-move");
        let from = b.join("from");
        let to = b.join("to");
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(to.join("sub")).unwrap();
        std::fs::write(to.join("a.txt"), b"a").unwrap();
        std::fs::write(to.join("sub/b.txt"), b"b").unwrap();
        let mut item = tree_item(&from, &to);
        item.src = from.join("moved");
        let target = item.src.clone();
        let r = undo_move(&[item], &never());
        assert_eq!(r, UndoReport { removed: 1, excluded: vec![] });
        assert_eq!(std::fs::read(target.join("a.txt")).unwrap(), b"a");
        assert_eq!(std::fs::read(target.join("sub/b.txt")).unwrap(), b"b");
        assert!(!to.exists());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a foreign file in a nested folder keeps that folder and every parent, while
    /// the proven files and empty folders are removed without recursive deletion.
    #[test]
    fn undo_copy_tree_keeps_foreign_content_in_a_nested_folder() {
        let b = base("tree-nested");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(src.join("sub/deep")).unwrap();
        std::fs::create_dir_all(dst.join("sub/deep")).unwrap();
        std::fs::write(dst.join("a.txt"), b"a").unwrap();
        std::fs::write(dst.join("sub/b.txt"), b"b").unwrap();
        std::fs::write(dst.join("sub/deep/c.txt"), b"c").unwrap();
        let item = tree_item(&src, &dst);
        std::fs::write(dst.join("sub/deep/foreign.txt"), b"foreign").unwrap();
        let r = undo_copy(&[item], &never());
        assert_eq!(r.removed, 0, "the root still holds foreign content");
        assert!(r.excluded.contains(&UndoExclusion::ForeignContentKept), "{:?}", r.excluded);
        assert_eq!(std::fs::read(dst.join("sub/deep/foreign.txt")).unwrap(), b"foreign");
        assert!(!dst.join("a.txt").exists());
        assert!(!dst.join("sub/b.txt").exists());
        assert!(!dst.join("sub/deep/c.txt").exists());
        assert!(dst.join("sub/deep").is_dir(), "the folder holding foreign content stays");
        assert!(dst.join("sub").is_dir());
        assert!(dst.is_dir());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a nested folder recreated by someone else is not removed or claimed, and its
    /// content stays while proven entries elsewhere in the tree are removed.
    #[test]
    fn undo_copy_tree_leaves_a_recreated_nested_folder() {
        let b = base("tree-recreated-sub");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::create_dir_all(dst.join("sub")).unwrap();
        std::fs::write(dst.join("a.txt"), b"a").unwrap();
        std::fs::write(dst.join("sub/b.txt"), b"b").unwrap();
        let item = tree_item(&src, &dst);
        std::fs::remove_dir_all(dst.join("sub")).unwrap();
        std::fs::create_dir_all(dst.join("sub")).unwrap();
        std::fs::write(dst.join("sub/user.txt"), b"user").unwrap();
        let r = undo_copy(&[item], &never());
        assert_eq!(r.removed, 0);
        assert!(r.excluded.contains(&UndoExclusion::IdentityMismatch), "{:?}", r.excluded);
        assert!(r.excluded.contains(&UndoExclusion::ForeignContentKept), "{:?}", r.excluded);
        assert!(!dst.join("a.txt").exists(), "the proven file is removed");
        assert_eq!(std::fs::read(dst.join("sub/user.txt")).unwrap(), b"user");
        assert!(dst.join("sub").is_dir());
        assert!(dst.is_dir());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: a tree entry that was already gone and a foreign file added afterwards are
    /// reported as foreign content kept, not as an unknown failure.
    #[test]
    fn undo_copy_tree_with_a_gone_entry_and_foreign_content_reports_foreign_content() {
        let b = base("tree-gone-foreign");
        let src = b.join("src");
        let dst = b.join("dst");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(dst.join("a.txt"), b"a").unwrap();
        std::fs::write(dst.join("b.txt"), b"b").unwrap();
        let item = tree_item(&src, &dst);
        std::fs::remove_file(dst.join("a.txt")).unwrap();
        std::fs::write(dst.join("foreign.txt"), b"foreign").unwrap();
        let r = undo_copy(&[item], &never());
        assert_eq!(r.removed, 0);
        assert_eq!(r.excluded, vec![UndoExclusion::ForeignContentKept]);
        assert!(!dst.join("b.txt").exists(), "the proven entry is removed");
        assert_eq!(std::fs::read(dst.join("foreign.txt")).unwrap(), b"foreign");
        assert!(dst.is_dir());
        let _ = std::fs::remove_dir_all(&b);
    }

    /// SF-027-C.1: copying a moved file back across volumes creates the source exclusively and
    /// never overwrites a file that appeared there.
    #[test]
    fn undo_copy_back_never_overwrites_the_source() {
        let b = base("copy-back");
        let src = b.join("from").join("a.txt");
        let dst = b.join("moved.txt");
        std::fs::write(&dst, b"moved").unwrap();
        let proof = fileid::proof_of_path(&dst).expect("identity");
        // The source path is occupied by the user's new file.
        std::fs::create_dir_all(src.parent().unwrap()).unwrap();
        std::fs::write(&src, b"user file").unwrap();
        let mut report = UndoReport::default();
        assert!(!copy_back_verified(&src, &dst, proof, &mut report));
        assert_eq!(report.excluded, vec![UndoExclusion::DestinationOccupied]);
        assert_eq!(std::fs::read(&src).unwrap(), b"user file");
        assert_eq!(std::fs::read(&dst).unwrap(), b"moved");
        // Free source: the copy goes back and the verified moved file is removed.
        std::fs::remove_file(&src).unwrap();
        let mut report = UndoReport::default();
        assert!(copy_back_verified(&src, &dst, proof, &mut report));
        assert!(report.excluded.is_empty(), "{:?}", report.excluded);
        assert_eq!(std::fs::read(&src).unwrap(), b"moved");
        assert!(!dst.exists());
        // A different object at the moved path is not copied back.
        std::fs::write(&dst, b"foreign").unwrap();
        std::fs::remove_file(&src).unwrap();
        let mut report = UndoReport::default();
        assert!(!copy_back_verified(&src, &dst, proof, &mut report));
        assert_eq!(report.excluded, vec![UndoExclusion::IdentityMismatch]);
        assert!(!src.exists(), "no copy is made from a foreign object");
        assert_eq!(std::fs::read(&dst).unwrap(), b"foreign");
        let _ = std::fs::remove_dir_all(&b);
    }
}
