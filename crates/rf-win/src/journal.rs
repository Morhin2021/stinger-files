//! A crash-safe, append-only record file: one record per line, `crc32<TAB>fields…`, where the
//! fields are separated by tabs (Windows paths can't contain tabs or line breaks). A line whose
//! checksum doesn't match, and everything after it, is ignored on reading, so a record torn by a
//! crash or a power cut is dropped instead of trusted.
//!
//! Durability: [`Writer::sync`] flushes to the disk (`FlushFileBuffers`). Callers sync what must
//! not be lost (the plan of a copy, before the first byte is copied) and batch the rest.
//!
//! The file is opened without write sharing, so another process can tell a running job (open)
//! from an interrupted one (the writer died): [`in_use`].

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Seek, SeekFrom, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;

const FILE_SHARE_READ: u32 = 1;

pub struct Writer {
    out: BufWriter<File>,
    scratch: Vec<u8>,
}

#[cfg(test)]
fn line(fields: &[&str]) -> String {
    let payload = fields.join("\t");
    format!("{:08x}\t{payload}\n", crc32fast::hash(payload.as_bytes()))
}

impl Writer {
    fn new(f: File) -> Self {
        Self { out: BufWriter::with_capacity(64 << 10, f), scratch: Vec::with_capacity(256) }
    }

    /// A new journal file (fails if it exists).
    pub fn create(path: &Path) -> std::io::Result<Self> {
        let f = OpenOptions::new().write(true).create_new(true).share_mode(FILE_SHARE_READ).open(path)?;
        Ok(Self::new(f))
    }

    /// An existing journal, appended to (resuming a job).
    pub fn append(path: &Path) -> std::io::Result<Self> {
        let f = OpenOptions::new().append(true).share_mode(FILE_SHARE_READ).open(path)?;
        Ok(Self::new(f))
    }

    /// An existing journal cut back to its last intact record, appended to (SF-027-B). The valid
    /// records are not rewritten: a crash tail is dropped in place and the file keeps its data.
    pub fn append_at(path: &Path, valid_len: u64) -> std::io::Result<Self> {
        let f = OpenOptions::new().write(true).share_mode(FILE_SHARE_READ).open(path)?;
        Self::from_file_at(f, valid_len)
    }

    /// Opens an existing journal for resuming: the handle keeps its writer's share mode (readers
    /// only), so a second process trying to resume the same journal gets a sharing error instead
    /// of loading the plan and running it twice (SF-027-B follow-up).
    pub fn lock(path: &Path) -> std::io::Result<File> {
        OpenOptions::new().read(true).write(true).share_mode(FILE_SHARE_READ).open(path)
    }

    /// Cuts an already locked journal back to its last intact record and returns a writer on it.
    pub fn from_file_at(mut f: File, valid_len: u64) -> std::io::Result<Self> {
        f.set_len(valid_len)?;
        f.seek(SeekFrom::Start(valid_len))?;
        Ok(Self::new(f))
    }

    pub fn record(&mut self, fields: &[&str]) -> std::io::Result<()> {
        self.scratch.clear();
        for (i, field) in fields.iter().enumerate() {
            if i > 0 {
                self.scratch.push(b'\t');
            }
            self.scratch.extend_from_slice(field.as_bytes());
        }
        let crc = crc32fast::hash(&self.scratch);
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut head = [0u8; 9];
        for (i, slot) in head[..8].iter_mut().enumerate() {
            *slot = HEX[((crc >> (28 - i * 4)) & 0xf) as usize];
        }
        head[8] = b'\t';
        self.out.write_all(&head)?;
        self.out.write_all(&self.scratch)?;
        self.out.write_all(b"\n")
    }

    /// Everything written so far is handed to the operating system (no disk sync): one flush
    /// for a batch that must survive the process dying without paying for `FlushFileBuffers`.
    pub fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }

    /// Everything written so far is on the disk when this returns.
    pub fn sync(&mut self) -> std::io::Result<()> {
        self.out.flush()?;
        self.out.get_ref().sync_data()
    }
}

/// What [`scan`] saw: number of intact records, the byte offset just after the last one (the
/// file cut back to this length keeps exactly those records), and whether the whole file was
/// intact (no torn or corrupt tail).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Scan {
    pub records: usize,
    pub valid_len: u64,
    pub clean: bool,
}

/// Streams the intact records of a journal without holding them in memory. Reading stops at the
/// first line that is torn or fails its checksum. `each` returns false to stop early.
pub fn scan(path: &Path, mut each: impl FnMut(&[&str]) -> bool) -> std::io::Result<Scan> {
    let f = File::open(path)?;
    let mut r = BufReader::with_capacity(64 << 10, f);
    let mut line = Vec::new();
    let mut records = 0usize;
    let mut valid_len = 0u64;
    let mut clean = true;
    loop {
        line.clear();
        let n = r.read_until(b'\n', &mut line)?;
        if n == 0 {
            break;
        }
        if line.last() != Some(&b'\n') {
            clean = false;
            break;
        }
        let Ok(s) = std::str::from_utf8(&line[..n - 1]) else {
            clean = false;
            break;
        };
        let Some((crc, payload)) = s.split_once('\t') else {
            clean = false;
            break;
        };
        if u32::from_str_radix(crc, 16).ok() != Some(crc32fast::hash(payload.as_bytes())) {
            clean = false;
            break;
        }
        let fields: smallvec::SmallVec<[&str; 8]> = payload.split('\t').collect();
        records += 1;
        valid_len += n as u64;
        if !each(&fields) {
            clean = false;
            break;
        }
    }
    Ok(Scan { records, valid_len, clean })
}

/// The intact records of a journal, in order: reading stops at the first line that is torn or
/// fails its checksum.
pub fn read(path: &Path) -> std::io::Result<Vec<Vec<String>>> {
    let mut out = Vec::new();
    scan(path, |fields| {
        out.push(fields.iter().map(|s| s.to_string()).collect());
        true
    })?;
    Ok(out)
}

/// Replaces the journal with exactly `records` (dropping a corrupt tail before more is appended)
/// and returns a writer that appends to it. The new file is synced before it takes the old one's
/// place, so a crash here leaves either the old journal or the new one, never neither.
pub fn rewrite(path: &Path, records: &[Vec<String>]) -> std::io::Result<Writer> {
    let tmp = path.with_extension("jrn-new");
    let _ = std::fs::remove_file(&tmp);
    {
        let mut w = Writer::create(&tmp)?;
        for r in records {
            w.record(&r.iter().map(String::as_str).collect::<Vec<_>>())?;
        }
        w.sync()?;
    }
    std::fs::rename(&tmp, path)?;
    Writer::append(path)
}

/// True while a writer has the journal open (its job is running, maybe in another process).
pub fn in_use(path: &Path) -> bool {
    OpenOptions::new().append(true).share_mode(FILE_SHARE_READ).open(path).is_err() && path.exists()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("rf-journal-{}-{name}", std::process::id()));
        let _ = std::fs::remove_file(&d);
        d
    }

    #[test]
    fn torn_and_corrupt_tails_are_dropped() {
        let p = tmp("torn");
        {
            let mut w = Writer::create(&p).unwrap();
            w.record(&["B", "c", r"C:\a b\ç.txt"]).unwrap();
            w.record(&["F", "0"]).unwrap();
            w.sync().unwrap();
            assert!(in_use(&p), "an open writer marks the job as running");
        }
        assert!(!in_use(&p));
        // a torn record (no newline) and garbage after a crash
        let mut f = OpenOptions::new().append(true).open(&p).unwrap();
        f.write_all(line(&["F", "1"]).as_bytes()).unwrap();
        f.write_all(b"deadbeef\tF\t2\n").unwrap();
        f.write_all(line(&["F", "3"]).as_bytes()).unwrap();
        f.write_all(b"0123").unwrap();
        drop(f);
        let r = read(&p).unwrap();
        assert_eq!(r, vec![vec!["B".to_string(), "c".into(), r"C:\a b\ç.txt".into()], vec!["F".into(), "0".into()], vec!["F".into(), "1".into()]]);
        // appending after a reopen keeps the earlier records
        let mut w = Writer::append(&p).unwrap();
        w.record(&["F", "9"]).unwrap();
        w.sync().unwrap();
        drop(w);
        let _ = std::fs::remove_file(&p);
    }

    #[test]
    fn scan_reports_valid_len_and_append_at_drops_the_torn_tail() {
        let p = tmp("scan");
        {
            let mut w = Writer::create(&p).unwrap();
            w.record(&["B", "c", "0", "0", r"C:\dst", r"C:\src"]).unwrap();
            w.record(&["J", "c", "0", "4", r"C:\src\a.txt", r"C:\dst\a.txt"]).unwrap();
            w.record(&["P"]).unwrap();
            w.sync().unwrap();
        }
        let intact = std::fs::metadata(&p).unwrap().len();
        {
            let mut f = OpenOptions::new().append(true).open(&p).unwrap();
            f.write_all(line(&["F", "0"]).as_bytes()).unwrap();
            f.write_all(b"0123").unwrap();
        }
        let mut seen = Vec::new();
        let s = scan(&p, |r| {
            seen.push(r.iter().map(|x| x.to_string()).collect::<Vec<_>>());
            true
        })
        .unwrap();
        assert_eq!(s.records, 4);
        assert_eq!(s.valid_len, intact + line(&["F", "0"]).len() as u64);
        assert!(!s.clean);
        assert_eq!(seen.len(), 4);
        // appending at the valid offset cuts the torn tail without rewriting the plan
        {
            let mut w = Writer::append_at(&p, s.valid_len).unwrap();
            w.record(&["F", "1"]).unwrap();
            w.sync().unwrap();
        }
        let r = read(&p).unwrap();
        assert_eq!(r.len(), 5);
        assert_eq!(r[4], vec!["F".to_string(), "1".into()]);
        let s = scan(&p, |_| true).unwrap();
        assert!(s.clean);
        assert_eq!(s.valid_len, std::fs::metadata(&p).unwrap().len());
        let _ = std::fs::remove_file(&p);
    }
}
