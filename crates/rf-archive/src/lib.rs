//! rf-archive: archive reading / extraction / creation / editing for the "Sıkıştır / Çıkar" actions
//! and for browsing archives like folders.
//!
//! Windows-only (ZIP timestamps go through the Windows time-zone APIs). Every function here is
//! blocking (disk + CPU): call off the UI thread. Rust / C dependencies: `zip`, `sevenz-rust2`,
//! `tar` + `flate2` / `zstd` / `lzma-rust2` / `bzip2` (libbz2-rs, pure Rust), our own `rarchive`
//! (RAR, and ZIP / 7z reading), `hadris-iso` / `hadris-udf` (pure Rust).
//!
//! | Format | List / extract | Create | Add / delete | Password |
//! |---|---|---|---|---|
//! | zip | yes | yes (deflate / store) | yes (raw copy of untouched entries) | read ZipCrypto + AES; write AES-256 |
//! | 7z | yes | yes (LZMA2 / copy) | yes (full re-encode) | read + write AES-256 (+ header encryption) |
//! | tar, tar.gz / tgz, tar.zst / tzst, tar.xz / txz, tar.bz2 / tbz2 | yes | tar.zst only | yes (same codec) | no |
//! | gz, xz, zst, bz2 (single file) | yes | no | no | no |
//! | rar 1.5 - 5 (incl. `.partN.rar`, `.r00` sets) | yes | no | no | read (RAR 3 - 5) |
//! | iso (ISO 9660 + Rock Ridge + Joliet, UDF 1.02 - 2.01) | yes | no | no | no |
//!
//! Split volumes (`name.7z.001`, `name.zip.001`, `name.tar.zst.001`, `name.001`, `name.iso.001`)
//! are read through one chained reader; give the first part (`.001`). The inner format comes from
//! the name before `.001` or from the magic bytes (zip / 7z). See [`volume_set`]. RAR sets are
//! followed by rarchive from any part's path.
//!
//! Known gaps:
//! * Creating RAR / ISO, creating tar.xz / tar.bz2 (zip, 7z, tar, tar.gz and tar.zst are written,
//!   optionally cut into `.001` parts).
//! * RAR 1.3 / 1.4, the RAR 1.5 / 2.0 encryption, a set with a part missing and RAR 7
//!   dictionaries over 4 GB are refused with a message saying why (nothing is written); RAR split
//!   as `x.rar.001` is not supported.
//! * UDF 2.50+ (metadata / virtual partitions: Blu-ray, rewritable media) and multi-session ISOs.
//! * Spanned zips in the `.z01` style (only 7-Zip style `.001` splits).
//! * Editing: 7z loses its solid layout, tar entries other than files / dirs / links are
//!   dropped, non-UTF-8 tar names are rewritten lossily; archives are rewritten as a whole.
//!
//! # Passwords
//! [`list_with`], [`extract_with`], [`add`], [`delete`] take [`Options`]. A missing / wrong
//! password surfaces as a [`PasswordError`] inside the `anyhow::Error` (`downcast_ref`).
//! [`needs_password`] is a cheap probe. [`compress_with`] encrypts zip / 7z; tar.zst refuses.
//!
//! # Extraction policy
//! * Entry names are validated before anything is written to disk (zip / 7z) or when reached
//!   (tar streams): absolute paths, drive prefixes (`C:`), `..` components and alternate data
//!   stream syntax (`:`) abort the whole extraction with an error (zip-slip protection).
//! * **Existing files are never overwritten**: a colliding file is auto-renamed to
//!   `name (2).ext`, `name (3).ext`, ... Directories merge into existing directories.
//! * Symbolic / hard links inside archives are skipped (counted in [`ExtractStats::skipped`]).
//! * File modification times are restored; directory times are not.

mod names;
mod timeconv;
mod edit;
mod iso;
mod own;
mod pardeflate;
mod parwrite;
mod rar;
mod volume;
mod winrar;
mod zipwrite;

pub use edit::{EditStats, add, create_dir, delete, is_editable, rename};
pub use volume::volume_set;
pub use winrar::{compress_rar, rar_exe};
use volume::{open_source, source_len};

use std::cell::Cell;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
#[cfg(windows)]
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::SystemTime;

use anyhow::{Context, Result, bail};

const CHUNK: usize = 256 * 1024;
const REPARSE_POINT: u32 = 0x400;

/// Returned (inside `anyhow::Error`, detect with `downcast_ref::<Cancelled>()`) when the
/// `cancelled` callback fired.
#[derive(Debug, Clone, Copy)]
pub struct Cancelled;

impl std::fmt::Display for Cancelled {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("İptal edildi")
    }
}
impl std::error::Error for Cancelled {}

/// Returned (inside `anyhow::Error`, detect with `downcast_ref::<PasswordError>()`) when an
/// archive is encrypted and no password / a wrong password was supplied.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordError {
    /// The archive is encrypted and no password was given.
    Required,
    /// A password was given but it does not decrypt the archive.
    Wrong,
}

impl std::fmt::Display for PasswordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            PasswordError::Required => "Bu arşiv parolalı",
            PasswordError::Wrong => "Parola yanlış",
        })
    }
}
impl std::error::Error for PasswordError {}

/// Options for reading ([`list_with`], [`extract_with`], [`add`], [`delete`]).
#[derive(Debug, Clone, Default)]
pub struct Options {
    pub password: Option<String>,
    /// Extraction only: paths inside the archive to write (a folder brings everything under
    /// it); empty = everything. Zip, 7z and RAR skip the other members without decoding them
    /// where the format allows; other formats read past them.
    pub only: Vec<String>,
    /// Extraction only: the most bytes written in all. A member whose stream turns out bigger than its header said stops the
    /// extraction with an error, whatever the header claimed (a private security report: a small crafted archive selected for the
    /// preview could fill the temp folder). `None`: no limit (an extraction the user asked for, with its progress and its Cancel).
    pub max_bytes: Option<u64>,
}

thread_local! {
    /// [`Options::max_bytes`] of the extraction running on this thread (the writers read it where the options do not reach).
    static MAX_BYTES: std::cell::Cell<u64> = const { std::cell::Cell::new(u64::MAX) };
}

/// The error an extraction stops with when it writes more than [`Options::max_bytes`].
fn too_big() -> anyhow::Error {
    anyhow::anyhow!("Arşiv girdisi bildirdiğinden çok daha büyük açılıyor; durduruldu")
}

/// The most bytes [`list_with`] decodes to tell the size of a single compressed file (`.xz`, `.bz2`, `.zst`): a small crafted file
/// can decode to terabytes, and listing it read all of them (a private security report). Bigger is shown with no size.
const LIST_DECODE_MAX: u64 = 1 << 30;

/// The most members a tar listing reads.
const LIST_TAR_MAX: usize = 2_000_000;

/// The `Options::only` matcher.
#[derive(Debug, Clone, Default)]
pub(crate) struct Only(Vec<String>);

impl Only {
    pub(crate) fn new(list: &[String]) -> Only {
        Only(list.iter().map(|s| only_norm(s)).filter(|s| !s.is_empty()).collect())
    }

    pub(crate) fn wants(&self, rel: &Path) -> bool {
        if self.0.is_empty() {
            return true;
        }
        let p = only_norm(&rel.to_string_lossy());
        self.0.iter().any(|s| p == *s || (p.len() > s.len() && p.starts_with(s.as_str()) && p.as_bytes()[s.len()] == b'/'))
    }
}

fn only_norm(s: &str) -> String {
    s.replace('\\', "/").trim_matches('/').to_lowercase()
}

impl Options {
    /// The password, `None` when absent or empty.
    fn pw(&self) -> Option<&str> {
        self.password.as_deref().filter(|p| !p.is_empty())
    }
}

/// Options for creating archives ([`compress_with`]).
#[derive(Debug, Clone, Default)]
pub struct CompressOptions {
    /// Encrypts the archive: AES-256 for zip, AES-256 with header encryption for 7z.
    pub password: Option<String>,
    /// 7z only: the LZMA2 dictionary in bytes instead of the level's own (a bigger one finds
    /// repeats further apart and needs about 11 times its size in memory per thread).
    pub dict_size: Option<u64>,
    /// Splits the finished archive into parts of this many bytes (`name.zip.001`, `.002`, ...,
    /// as 7-Zip does); an archive that fits in one part stays one file.
    pub volume_size: Option<u64>,
}

/// Limits for one archive of an independent-archive run (SF-025): the most files it may hold and the
/// most bytes it may take **when finished** (compressed data, headers, central directory, encryption).
///
/// `None` is no limit; a `Some(0)` means no limit as well, so a dialog can offer "0 = unlimited"
/// without a second flag. The two limits are independent and may be used together.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SplitLimits {
    pub max_files: Option<usize>,
    pub max_bytes: Option<u64>,
}

impl SplitLimits {
    /// The same limits with a zero read as "no limit".
    pub fn normalized(self) -> SplitLimits {
        SplitLimits { max_files: self.max_files.filter(|m| *m > 0), max_bytes: self.max_bytes.filter(|m| *m > 0) }
    }

    /// Whether any limit is set.
    pub fn any(self) -> bool {
        let n = self.normalized();
        n.max_files.is_some() || n.max_bytes.is_some()
    }
}

/// One archive member as shown in the preview list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveEntry {
    /// Name inside the archive, `/` separated, as stored (not sanitized; a tar's leading `./` is dropped).
    pub path: String,
    /// Uncompressed size (0 for directories).
    pub size: u64,
    /// Compressed size when the format records it per entry (zip, 7z); 0 = unknown (tar family).
    pub packed: u64,
    pub is_dir: bool,
    /// Unix milliseconds, 0 when unknown.
    pub modified_ms: i64,
    /// The member's content is encrypted (a password is needed to read it).
    pub encrypted: bool,
}

/// Progress report. For zip / 7z the unit is uncompressed bytes. For tar-family streams and
/// single-file gz / xz / zst the unit is *compressed* bytes consumed from the archive file
/// (the uncompressed total is not known without a full pass).
#[derive(Debug, Clone, Default)]
pub struct Progress {
    pub done_bytes: u64,
    pub total_bytes: u64,
    /// Entry currently being processed (archive-relative name).
    pub current: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExtractStats {
    pub files: u64,
    pub dirs: u64,
    pub bytes: u64,
    /// Files that were auto-renamed because the name already existed.
    pub renamed: u64,
    /// Links / unsupported entry types that were skipped.
    pub skipped: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Zip,
    SevenZ,
    TarZst,
    /// Plain tar: nothing is compressed.
    Tar,
    TarGz,
}

impl Format {
    /// Conventional file extension (without dot).
    pub fn extension(self) -> &'static str {
        match self {
            Format::Zip => "zip",
            Format::SevenZ => "7z",
            Format::TarZst => "tar.zst",
            Format::Tar => "tar",
            Format::TarGz => "tar.gz",
        }
    }

    /// Whether [`CompressOptions::password`] can be used with it.
    pub fn encrypts(self) -> bool {
        matches!(self, Format::Zip | Format::SevenZ)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompressStats {
    /// Final archive path (may differ from the requested one if that name was taken).
    pub path: PathBuf,
    pub files: u64,
    pub dirs: u64,
    /// Total uncompressed bytes added.
    pub bytes: u64,
    pub archive_bytes: u64,
}

// ---------------------------------------------------------------- format detection

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Zip,
    SevenZ,
    Tar,
    TarGz,
    TarZst,
    TarXz,
    TarBz2,
    Gz,
    Xz,
    Zst,
    Bz2,
    Rar,
    Iso,
}

/// (suffix, kind) — longest suffixes first.
const SUFFIXES: &[(&str, Kind)] = &[
    (".tar.gz", Kind::TarGz),
    (".tar.zst", Kind::TarZst),
    (".tar.xz", Kind::TarXz),
    (".tar.bz2", Kind::TarBz2),
    (".tbz2", Kind::TarBz2),
    (".tbz", Kind::TarBz2),
    (".tgz", Kind::TarGz),
    (".tzst", Kind::TarZst),
    (".txz", Kind::TarXz),
    (".zip", Kind::Zip),
    (".rar", Kind::Rar),
    (".iso", Kind::Iso),
    (".7z", Kind::SevenZ),
    (".tar", Kind::Tar),
    (".gz", Kind::Gz),
    (".xz", Kind::Xz),
    (".zst", Kind::Zst),
    (".bz2", Kind::Bz2),
    // comic book archives
    (".cbz", Kind::Zip),
    (".cbr", Kind::Rar),
    (".cb7", Kind::SevenZ),
    (".cbt", Kind::Tar),
];

/// Extensions (without dot) that [`list`] / [`extract`] can read.
pub fn formats() -> &'static [&'static str] {
    &["zip", "7z", "rar", "iso", "tar", "tar.gz", "tgz", "tar.zst", "tzst", "tar.xz", "txz", "tar.bz2", "tbz2", "tbz", "gz", "xz", "zst", "bz2", "001", "cbz", "cbr", "cb7", "cbt"]
}

/// Whether `path` has an extension we can read.
pub fn is_supported(path: &Path) -> bool {
    kind_of(path).is_some()
}

fn file_name_lower(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()
}

fn kind_of_name(n: &str) -> Option<Kind> {
    if let Some(k) = SUFFIXES.iter().find(|(s, _)| n.len() > s.len() && n.ends_with(s)).map(|(_, k)| *k) {
        return Some(k);
    }
    // Old-style RAR continuation volumes: x.r00, x.r01, ...
    let ext = n.rsplit_once('.').map(|(_, e)| e)?;
    let d = ext.strip_prefix('r')?;
    (d.len() >= 2 && d.bytes().all(|b| b.is_ascii_digit())).then_some(Kind::Rar)
}

/// Format of `path`: by (lowercase) name suffix; for a split set (`x.7z.001`, `x.001`) by the name
/// before `.001`, falling back to the magic bytes of the first part. Only the first part counts.
fn kind_of(path: &Path) -> Option<Kind> {
    let n = file_name_lower(path);
    if let Some((base, num)) = volume::split_number(&n) {
        if num != 1 {
            return None;
        }
        return kind_of_name(base).or_else(|| sniff_kind(path));
    }
    // Comic book archives are often misnamed (a zip called .cbr): trust the content.
    if [".cbz", ".cbr", ".cb7"].iter().any(|s| n.ends_with(s)) {
        if let Some(k) = sniff_kind(path) {
            return Some(k);
        }
    }
    kind_of_name(&n)
}

/// Detects zip / 7z / rar by magic bytes.
fn sniff_kind(path: &Path) -> Option<Kind> {
    let mut f = File::open(path).ok()?;
    let mut b = [0u8; 6];
    f.read_exact(&mut b).ok()?;
    if &b == b"7z\xBC\xAF\x27\x1C" {
        Some(Kind::SevenZ)
    } else if b[0] == b'P' && b[1] == b'K' && matches!((b[2], b[3]), (3, 4) | (5, 6)) {
        Some(Kind::Zip)
    } else if &b == b"Rar!\x1a\x07" {
        Some(Kind::Rar)
    } else {
        None
    }
}

/// Splits `a.tar.gz` -> (`a`, `.tar.gz`); falls back to the last extension.
fn split_name(name: &str) -> (&str, &str) {
    if let Some((base, _)) = volume::split_number(name) {
        let (stem, _) = split_name(base);
        return (stem, &name[stem.len()..]);
    }
    // x.part1.rar -> stem "x"
    let lower_name = name.to_ascii_lowercase();
    if let Some(stem) = lower_name.strip_suffix(".rar") {
        if let Some(i) = stem.rfind(".part") {
            let digits = &stem[i + 5..];
            if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                return (&name[..i], &name[i..]);
            }
        }
    }
    let lower = name.to_lowercase();
    for (s, _) in SUFFIXES {
        if lower.len() > s.len() && lower.ends_with(s) {
            // lowercasing can change byte lengths (İ): only cut on a real char boundary
            let cut = name.len().saturating_sub(s.len());
            if let (Some(a), Some(b)) = (name.get(..cut), name.get(cut..)) {
                return (a, b);
            }
        }
    }
    match name.rfind('.') {
        Some(i) if i > 0 => (&name[..i], &name[i..]),
        _ => (name, ""),
    }
}

/// First free `dir\name`, `dir\name (2)`, ... If `keep_ext`, the number goes before the
/// extension (`name (2).ext`, known archive suffixes such as `.tar.gz` count as one extension).
fn unique_path(p: &Path, keep_ext: bool) -> PathBuf {
    if fs::symlink_metadata(p).is_err() {
        return p.to_path_buf();
    }
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, ext) = if keep_ext { split_name(&name) } else { (name.as_str(), "") };
    let dir = p.parent().unwrap_or(Path::new(""));
    for n in 2..100_000u32 {
        let cand = dir.join(format!("{stem} ({n}){ext}"));
        if fs::symlink_metadata(&cand).is_err() {
            return cand;
        }
    }
    p.to_path_buf()
}

/// Files' "Extract to <name>\" target: a folder next to the archive, named after it without the
/// archive extension (`photos.tar.gz` -> `photos`), made unique (`photos (2)`) if it exists.
pub fn smart_extract_dir(archive: &Path) -> PathBuf {
    let name = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, _) = split_name(&name);
    let stem = if stem.is_empty() { "Arşiv" } else { stem };
    let dir = archive.parent().unwrap_or(Path::new("")).join(stem);
    unique_path(&dir, false)
}

/// The one top-level name everything in the archive is under (`photos/a.jpg`, `photos/b/c.jpg`
/// -> `photos`), when it is a folder. None for loose members, several top-level names, a
/// single file, or an empty archive.
pub fn single_root(entries: &[ArchiveEntry]) -> Option<String> {
    let mut root: Option<&str> = None;
    let mut is_dir = false;
    for e in entries {
        let p = e.path.trim_matches(|c| c == '/' || c == '\\');
        if p.is_empty() {
            continue;
        }
        let (top, rest) = match p.find(['/', '\\']) {
            Some(i) => (&p[..i], true),
            None => (p, false),
        };
        match root {
            None => root = Some(top),
            Some(r) if r.eq_ignore_ascii_case(top) => {}
            Some(_) => return None,
        }
        is_dir |= rest || e.is_dir;
    }
    root.filter(|_| is_dir).map(str::to_string)
}

/// Where a "smart" extraction into `into` writes, and the folder that then holds the result.
/// An archive whose members are all under one folder is extracted as is (no second wrapper
/// folder around it); one with a single file too; anything else goes into a new folder named
/// after the archive.
pub fn smart_dest(archive: &Path, into: &Path, entries: &[ArchiveEntry]) -> (PathBuf, PathBuf) {
    if let Some(root) = single_root(entries) {
        return (into.to_path_buf(), into.join(windows_safe(&root)));
    }
    let files = entries.iter().filter(|e| !e.is_dir).count();
    if files == 1 && entries.iter().all(|e| !e.path.trim_matches('/').contains(['/', '\\'])) {
        return (into.to_path_buf(), into.to_path_buf());
    }
    let d = named_dir(archive, into);
    (d.clone(), d)
}

/// A new folder in `into` named after the archive (`photos.tar.gz` -> `photos`, `photos (2)`).
pub fn named_dir(archive: &Path, into: &Path) -> PathBuf {
    let name = archive.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, _) = split_name(&name);
    let stem = if stem.is_empty() { "Arşiv" } else { stem };
    unique_path(&into.join(stem), false)
}

// ---------------------------------------------------------------- name sanitizing

/// A device name of Windows (CON, NUL, COM1… with or without an extension) can't be a file:
/// written as is it vanishes (NUL) or fails. Such a member is kept as `NUL_.txt`.
fn windows_safe(comp: &str) -> String {
    let base = comp.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_uppercase();
    let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || ((base.starts_with("COM") || base.starts_with("LPT")) && base.len() == 4 && matches!(base.as_bytes()[3], b'1'..=b'9'))
        || ((base.starts_with("COM") || base.starts_with("LPT")) && ["¹", "²", "³"].iter().any(|s| base[3..] == **s));
    if !reserved {
        return comp.to_string();
    }
    match comp.find('.') {
        Some(i) => format!("{}_{}", &comp[..i], &comp[i..]),
        None => format!("{comp}_"),
    }
}

/// Validates an archive member name and turns it into a relative path. `Ok(None)` for names
/// that denote the archive root (`./`, empty). Errors on anything that could escape the target.
fn sanitize(name: &str) -> Result<Option<PathBuf>> {
    let n = name.replace('\\', "/");
    if n.starts_with('/') {
        bail!("Güvensiz arşiv girdisi (mutlak yol): {name}");
    }
    let mut out = PathBuf::new();
    for comp in n.split('/') {
        if comp.is_empty() || comp == "." {
            continue;
        }
        if comp == ".." || comp.contains(':') || comp.contains('\0') {
            bail!("Güvensiz arşiv girdisi (yol geçişi): {name}");
        }
        // Win32 strips trailing dots/spaces, so ".. " would resolve to "..".
        if comp.trim_end_matches(['.', ' ']).is_empty() {
            bail!("Güvensiz arşiv girdisi (geçersiz ad): {name}");
        }
        out.push(windows_safe(comp));
    }
    Ok(if out.as_os_str().is_empty() { None } else { Some(out) })
}

// ---------------------------------------------------------------- readers

struct Counting<R> {
    inner: R,
    n: Rc<Cell<u64>>,
}

impl<R: Read> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let k = self.inner.read(buf)?;
        self.n.set(self.n.get() + k as u64);
        Ok(k)
    }
}

/// Opens the (decompressed) byte stream of a tar / single-file archive.
fn open_stream(kind: Kind, path: &Path, counter: Rc<Cell<u64>>) -> Result<Box<dyn Read>> {
    let f = open_source(path).with_context(|| format!("Arşiv açılamadı: {}", path.display()))?;
    let raw = BufReader::with_capacity(CHUNK, Counting { inner: f, n: counter });
    Ok(match kind {
        Kind::Tar => Box::new(raw),
        Kind::TarGz | Kind::Gz => Box::new(BufReader::with_capacity(CHUNK, flate2::read::MultiGzDecoder::new(raw))),
        Kind::TarZst | Kind::Zst => Box::new(BufReader::with_capacity(CHUNK, zstd::Decoder::with_buffer(raw)?)),
        Kind::TarXz | Kind::Xz => Box::new(BufReader::with_capacity(CHUNK, lzma_rust2::XzReader::new(raw, true))),
        Kind::TarBz2 | Kind::Bz2 => Box::new(BufReader::with_capacity(CHUNK, bzip2::read::MultiBzDecoder::new(raw))),
        Kind::Zip | Kind::SevenZ | Kind::Rar | Kind::Iso => unreachable!("not a stream format"),
    })
}

fn is_tar(kind: Kind) -> bool {
    matches!(kind, Kind::Tar | Kind::TarGz | Kind::TarZst | Kind::TarXz | Kind::TarBz2)
}

fn mtime_ms(t: SystemTime) -> i64 {
    timeconv::unix_ms(t)
}

fn zip_mtime(dt: Option<zip::DateTime>) -> Option<SystemTime> {
    let d = dt?;
    timeconv::dos_local_to_systemtime(d.year(), d.month(), d.day(), d.hour(), d.minute(), d.second())
}

fn nt_mtime(e: &sevenz_rust2::ArchiveEntry) -> Option<SystemTime> {
    if !e.has_last_modified_date {
        return None;
    }
    let ticks: u64 = e.last_modified_date.into();
    (ticks > 0).then(|| SystemTime::from(e.last_modified_date))
}

fn tar_mtime(secs: u64) -> Option<SystemTime> {
    (secs > 0).then(|| std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs))
}

fn sz_password(opts: &Options) -> sevenz_rust2::Password {
    match opts.pw() {
        Some(p) => sevenz_rust2::Password::new(p),
        None => sevenz_rust2::Password::empty(),
    }
}

/// Reads the 7z header. Header-encrypted archives need the password already here.
fn open_7z_archive(path: &Path, opts: &Options) -> Result<sevenz_rust2::Archive> {
    let mut src = BufReader::new(open_source(path).with_context(|| format!("Arşiv açılamadı: {}", path.display()))?);
    sevenz_rust2::Archive::read(&mut src, &sz_password(opts)).map_err(|e| map_7z_pw(e, opts))
}

/// Whether any block of the archive uses AES (content encrypted).
fn sz_is_encrypted(ar: &sevenz_rust2::Archive) -> bool {
    ar.blocks.iter().any(|b| b.coders.iter().any(|c| c.encoder_method_id() == sevenz_rust2::EncoderMethod::ID_AES256_SHA256))
}

/// Maps a 7z error; password-related failures become [`PasswordError`].
fn map_7z_pw(e: sevenz_rust2::Error, opts: &Options) -> anyhow::Error {
    use sevenz_rust2::Error as E;
    match e {
        E::PasswordRequired => PasswordError::Required.into(),
        E::MaybeBadPassword(_) => if opts.pw().is_some() { PasswordError::Wrong } else { PasswordError::Required }.into(),
        // A wrong password on header-encrypted archives shows up as garbage in the header.
        E::NextHeaderCrcMismatch | E::ChecksumVerificationFailed if opts.pw().is_some() => PasswordError::Wrong.into(),
        e => map_7z(e),
    }
}

// ---------------------------------------------------------------- list

/// Lists the archive contents for a preview. zip / 7z read only the central directory; tar
/// streams must be decompressed end to end (can be slow for huge archives).
pub fn list(path: &Path) -> Result<Vec<ArchiveEntry>> {
    list_with(path, &Options::default())
}

/// [`list`] with options (password). Zip names are never encrypted, so a zip lists without a
/// password; a 7z with encrypted headers fails with [`PasswordError`] when none / a wrong one is given.
pub fn list_with(path: &Path, opts: &Options) -> Result<Vec<ArchiveEntry>> {
    list_stored(path, opts).map(without_dot_root)
}

/// Drops the leading "./" of member names, and the bare "./" root entry. Windows' `tar -a -cf x.zip .` writes a zip whose every
/// name begins with "./", as tar does: the tar listing dropped it, the zip and 7z listings did not, so such a zip opened as a
/// lone folder named "." (upstream 1e1a1f22; extraction and editing already skip "." in a name).
fn without_dot_root(entries: Vec<ArchiveEntry>) -> Vec<ArchiveEntry> {
    entries
        .into_iter()
        .filter_map(|mut e| {
            let mut name = e.path.as_str();
            while let Some(rest) = name.strip_prefix("./").or_else(|| name.strip_prefix(".\\")) {
                name = rest;
            }
            if name.is_empty() || name == "." {
                return None;
            }
            if name.len() != e.path.len() {
                e.path = name.to_string();
            }
            Some(e)
        })
        .collect()
}

/// [`list_with`] with the names as the archive stores them.
fn list_stored(path: &Path, opts: &Options) -> Result<Vec<ArchiveEntry>> {
    let kind = kind_of(path).with_context(|| format!("Desteklenmeyen arşiv türü: {}", path.display()))?;
    // opened once: each open reads the archive's whole directory (upstream f1ee136b)
    let opened = match kind {
        Kind::Zip => rarchive::Archive::open(path).ok(),
        Kind::SevenZ => own_archive(path, opts)?,
        _ => None,
    };
    match kind {
        Kind::Zip if opened.is_some() => {
            // our own reader lists anything with a readable directory (split sets too)
            let a = opened.unwrap();
            Ok(a.entries()
                .iter()
                .map(|e| ArchiveEntry {
                    path: own::display_name(e),
                    size: e.size,
                    packed: e.packed_size,
                    is_dir: e.is_dir,
                    modified_ms: own::mtime(e).map_or(0, mtime_ms),
                    encrypted: e.encrypted,
                })
                .collect())
        }
        Kind::Zip => {
            let mut za = zip::ZipArchive::new(BufReader::new(open_source(path)?)).context("Zip dosyası okunamadı")?;
            let mut out = Vec::with_capacity(za.len());
            for i in 0..za.len() {
                let f = za.by_index_raw(i).context("Zip girdisi okunamadı")?;
                out.push(ArchiveEntry {
                    path: f.name().map(|n| names::entry_name(f.name_raw(), n).into_owned()).unwrap_or_default(),
                    size: f.size(),
                    packed: f.compressed_size(),
                    is_dir: f.is_dir(),
                    modified_ms: zip_mtime(f.last_modified()).map_or(0, mtime_ms),
                    encrypted: f.encrypted(),
                });
            }
            Ok(out)
        }
        Kind::SevenZ if opened.is_some() => Ok(own_entries(opened.as_ref().unwrap())),
        Kind::SevenZ => {
            let ar = open_7z_archive(path, opts)?;
            Ok(ar
                .files
                .iter()
                .filter(|e| !e.is_anti_item)
                .map(|e| ArchiveEntry {
                    path: e.name.clone(),
                    size: if e.is_directory { 0 } else { e.size },
                    packed: e.compressed_size,
                    is_dir: e.is_directory,
                    modified_ms: nt_mtime(e).map_or(0, mtime_ms),
                    encrypted: false,
                })
                .collect())
        }
        Kind::Rar => rar::list(path, opts),
        Kind::Iso => iso::list(path, opts),
        k if is_tar(k) => {
            let mut out = Vec::new();
            let counter = Rc::new(Cell::new(0));
            let stream = open_stream(k, path, counter)?;
            let mut ar = tar::Archive::new(stream);
            for e in ar.entries().context("Tar okunamadı")? {
                let e = e.context("Tar girdisi okunamadı")?;
                anyhow::ensure!(out.len() < LIST_TAR_MAX, "Tar arşivinde çok fazla girdi var");
                let h = e.header();
                let t = h.entry_type();
                if !(t.is_file() || t.is_dir() || t.is_contiguous()) {
                    continue;
                }
                // `tar -cf a.tar ./a.log` stores "./a.log" (and a bare "./" root entry): without the "./" the view
                // would show a folder named "." instead of the file
                let name = String::from_utf8_lossy(&e.path_bytes()).into_owned();
                let name = name.trim_start_matches("./");
                if name.is_empty() || name == "." {
                    continue;
                }
                out.push(ArchiveEntry {
                    path: name.to_string(),
                    size: if t.is_dir() { 0 } else { h.size().unwrap_or(0) },
                    packed: 0,
                    is_dir: t.is_dir(),
                    modified_ms: h.mtime().ok().and_then(tar_mtime).map_or(0, mtime_ms),
                    encrypted: false,
                });
            }
            Ok(out)
        }
        k => {
            // Single compressed file.
            let meta = fs::metadata(path)?;
            let packed = source_len(path)?;
            let size = match k {
                Kind::Gz => gzip_isize(path).unwrap_or(0),
                _ => {
                    let s = open_stream(k, path, Rc::new(Cell::new(0)))?;
                    let n = io::copy(&mut s.take(LIST_DECODE_MAX + 1), &mut io::sink()).context("Sıkıştırılmış dosya okunamadı")?;
                    if n > LIST_DECODE_MAX { 0 } else { n }
                }
            };
            Ok(vec![ArchiveEntry {
                path: single_name(path),
                size,
                packed,
                is_dir: false,
                modified_ms: meta.modified().map_or(0, mtime_ms),
                encrypted: false,
            }])
        }
    }
}

/// Cheap probe: does reading this archive's content need a password? Zip: any encrypted entry
/// (central directory only); 7z: encrypted header or an AES coder. Other formats: `false`.
pub fn needs_password(path: &Path) -> Result<bool> {
    let kind = kind_of(path).with_context(|| format!("Desteklenmeyen arşiv türü: {}", path.display()))?;
    // (upstream f1ee136b: the 7z probe opened the archive up to three times; each open reads the whole header)
    let opened = if kind == Kind::Zip { own_zip(path, &Options::default()) } else { None };
    match kind {
        Kind::Zip if opened.is_some() => Ok(opened.unwrap().needs_password()),
        Kind::Zip => {
            let mut za = zip::ZipArchive::new(BufReader::new(open_source(path)?)).context("Zip dosyası okunamadı")?;
            for i in 0..za.len() {
                if za.by_index_raw(i).context("Zip girdisi okunamadı")?.encrypted() {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        Kind::SevenZ => match rarchive::Archive::open(path) {
            Err(rarchive::Error::NeedPassword) => Ok(true),
            Ok(a) if a.can_extract() => Ok(a.needs_password()),
            _ => match open_7z_archive(path, &Options::default()) {
                Ok(ar) => Ok(sz_is_encrypted(&ar)),
                Err(e) if e.downcast_ref::<PasswordError>().is_some() => Ok(true),
                Err(e) => Err(e),
            },
        },
        Kind::Rar => rar::needs_password(path),
        _ => Ok(false),
    }
}

/// Checks a password before anything is extracted: `Err(PasswordError::Wrong)` when it does
/// not open the archive. ZIP names are never encrypted, so a listing alone can't tell; this
/// decrypts the start of the first protected entry instead (AES has a verifier, ZipCrypto a
/// check byte — the rare false positive surfaces later as a CRC error mapped to `Wrong`).
pub fn check_password(path: &Path, opts: &Options) -> Result<()> {
    let kind = kind_of(path).with_context(|| format!("Desteklenmeyen arşiv türü: {}", path.display()))?;
    match kind {
        // each open reads the archive's whole directory: once here too (review fix on top of f1ee136b)
        Kind::Zip => {
            if let Some(a) = own_zip(path, opts) {
                return a.verify_password().map_err(own::map_err);
            }
            let Some(pw) = opts.password.as_deref() else { return Err(PasswordError::Required.into()) };
            let mut za = zip::ZipArchive::new(BufReader::new(open_source(path)?)).context("Zip dosyası okunamadı")?;
            for i in 0..za.len() {
                if !za.by_index_raw(i).context("Zip girdisi okunamadı")?.encrypted() {
                    continue;
                }
                let mut f = match za.by_index_decrypt(i, pw.as_bytes()) {
                    Ok(f) => f,
                    Err(zip::result::ZipError::InvalidPassword) => return Err(PasswordError::Wrong.into()),
                    Err(e) => return Err(e).context("Zip girdisi okunamadı"),
                };
                let mut buf = [0u8; 4096];
                return match f.read(&mut buf) {
                    Ok(_) => Ok(()),
                    Err(_) => Err(PasswordError::Wrong.into()),
                };
            }
            Ok(())
        }
        Kind::Rar => rar::check_password(path, opts),
        Kind::SevenZ => {
            if let Some(a) = own_archive(path, opts)? {
                return a.verify_password().map_err(own::map_err);
            }
            list_with(path, opts).map(|_| ())
        }
        _ => list_with(path, opts).map(|_| ()),
    }
}

fn gzip_isize(path: &Path) -> Option<u64> {
    let mut f = open_source(path).ok()?;
    f.seek(SeekFrom::End(-4)).ok()?;
    let mut b = [0u8; 4];
    f.read_exact(&mut b).ok()?;
    Some(u32::from_le_bytes(b) as u64)
}

fn single_name(path: &Path) -> String {
    let n = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, _) = split_name(&n);
    if stem.is_empty() { "çıktı".to_string() } else { stem.to_string() }
}

fn map_7z(e: sevenz_rust2::Error) -> anyhow::Error {
    anyhow::Error::new(e).context("7z arşivi okunamadı")
}

// ---------------------------------------------------------------- extract

/// SF-024-C: sanitizing the member name cannot detect a junction already inside
/// the chosen destination. Check each existing directory below that root. The
/// file leaf is opened exclusively; a directory member needs its leaf checked too.
fn extraction_target(dest: &Path, rel: &Path, directory: bool) -> Result<PathBuf> {
    let mut target = dest.to_path_buf();
    let mut parts = rel.components().peekable();
    while let Some(part) = parts.next() {
        let std::path::Component::Normal(name) = part else {
            bail!("Güvensiz arşiv girdisi (yol geçişi): {}", rel.display());
        };
        target.push(name);
        if directory || parts.peek().is_some() {
            match fs::symlink_metadata(&target) {
                // Name-surrogate reparse points (including junctions), not all
                // reparse points: an ordinary cloud folder can have one too.
                Ok(m) if m.file_type().is_symlink() => {
                    bail!("Güvensiz arşiv girdisi (bağlantı): {}", rel.display());
                }
                Ok(m) if !m.is_dir() => bail!("Klasör açılamadı: {}", target.display()),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e).with_context(|| format!("Klasör açılamadı: {}", target.display())),
            }
        }
    }
    Ok(target)
}

struct Extractor<'a> {
    dest: &'a Path,
    progress: &'a mut dyn FnMut(Progress),
    cancelled: &'a dyn Fn() -> bool,
    total: u64,
    done: u64,
    /// When set, progress is measured in compressed bytes read from the archive file.
    packed: Option<Rc<Cell<u64>>>,
    stats: ExtractStats,
    buf: Vec<u8>,
    last_emit: u64,
    /// Set when reading from the archive (not writing to disk) failed.
    read_failed: bool,
    only: Only,
    /// [`Options::max_bytes`], and bytes already written or reserved for pooled writers.
    max: u64,
    written_all: u64,
}

impl<'a> Extractor<'a> {
    fn new(
        dest: &'a Path,
        total: u64,
        packed: Option<Rc<Cell<u64>>>,
        progress: &'a mut dyn FnMut(Progress),
        cancelled: &'a dyn Fn() -> bool,
    ) -> Self {
        Extractor {
            dest,
            progress,
            cancelled,
            total,
            done: 0,
            packed,
            stats: ExtractStats::default(),
            buf: vec![0u8; CHUNK],
            last_emit: 0,
            read_failed: false,
            only: Only::default(),
            max: MAX_BYTES.with(|m| m.get()),
            written_all: 0,
        }
    }

    fn only(mut self, only: Only) -> Self {
        self.only = only;
        self
    }

    fn emit(&mut self, current: &str, force: bool) {
        let done = self.packed.as_ref().map_or(self.done, |c| c.get());
        if force || done.saturating_sub(self.last_emit) >= 128 * 1024 || done >= self.total {
            self.last_emit = done;
            (self.progress)(Progress { done_bytes: done, total_bytes: self.total, current: current.to_string() });
        }
    }

    fn check_cancel(&self) -> Result<()> {
        if (self.cancelled)() { Err(Cancelled.into()) } else { Ok(()) }
    }

    fn dir(&mut self, rel: &Path, display: &str) -> Result<()> {
        self.check_cancel()?;
        if !self.only.wants(rel) {
            return Ok(());
        }
        let target = extraction_target(self.dest, rel, true)?;
        fs::create_dir_all(&target).with_context(|| format!("Klasör oluşturulamadı: {}", target.display()))?;
        self.stats.dirs += 1;
        self.emit(display, false);
        Ok(())
    }

    // Solid readers need the skipped bytes, but one unbounded copy
    // kept Cancel waiting for the entire member (#1951).
    fn skip_member(&mut self, display: &str, r: &mut dyn Read) -> Result<()> {
        loop {
            self.check_cancel()?;
            match r.read(&mut self.buf) {
                Ok(0) => return Ok(()),
                Ok(_) => {}
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(anyhow::Error::new(e).context(format!("Arşiv girdisi okunamadı: {display}"))),
            }
        }
    }

    fn file(&mut self, rel: &Path, display: &str, r: &mut dyn Read, mtime: Option<SystemTime>) -> Result<()> {
        self.check_cancel()?;
        if !self.only.wants(rel) {
            return self.skip_member(display, r);
        }
        let wanted = extraction_target(self.dest, rel, false)?;
        if let Some(parent) = wanted.parent() {
            fs::create_dir_all(parent).with_context(|| format!("Klasör oluşturulamadı: {}", parent.display()))?;
        }
        // Never overwrite: pick a free name; create_new closes the race window.
        let mut target = unique_path(&wanted, true);
        let mut file = loop {
            match fs::OpenOptions::new().write(true).create_new(true).open(&target) {
                Ok(f) => break f,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                    // (every free name taken: the same one again would loop for ever, a private security report)
                    let next = unique_path(&wanted, true);
                    if next == target {
                        return Err(e).with_context(|| format!("Dosya oluşturulamadı: {}", target.display()));
                    }
                    target = next;
                }
                Err(e) => return Err(e).with_context(|| format!("Dosya oluşturulamadı: {}", target.display())),
            }
        };
        if target != wanted {
            self.stats.renamed += 1;
        }
        self.emit(display, true);
        let res = (|| -> Result<u64> {
            let mut w = BufWriter::with_capacity(CHUNK, &mut file);
            let mut n = 0u64;
            loop {
                self.check_cancel()?;
                let k = match r.read(&mut self.buf) {
                    Ok(k) => k,
                    Err(e) => {
                        self.read_failed = true;
                        return Err(anyhow::Error::new(e).context(format!("Arşiv girdisi okunamadı: {display}")));
                    }
                };
                if k == 0 {
                    break;
                }
                if k as u64 > self.max.saturating_sub(self.written_all).saturating_sub(n) {
                    return Err(too_big());
                }
                w.write_all(&self.buf[..k]).with_context(|| format!("Yazılamadı: {}", target.display()))?;
                n += k as u64;
                self.done += k as u64;
                self.emit(display, false);
            }
            w.flush()?;
            drop(w);
            if let Some(t) = mtime {
                let _ = file.set_modified(t);
            }
            Ok(n)
        })();
        drop(file);
        match res {
            Ok(n) => {
                self.written_all = self.written_all.saturating_add(n);
                self.stats.files += 1;
                self.stats.bytes += n;
                Ok(())
            }
            Err(e) => {
                let _ = fs::remove_file(&target); // partial file
                Err(e)
            }
        }
    }
}

/// Extracts `archive` into `dest_dir` (created if missing). See the module docs for the
/// path-safety and existing-file policy. `progress` is invoked from the calling thread,
/// roughly every 128 KiB; `cancelled` is polled between chunks (partial file is removed and
/// an error downcastable to [`Cancelled`] is returned).
pub fn extract(
    archive: &Path,
    dest_dir: &Path,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractStats> {
    extract_with(archive, dest_dir, &Options::default(), progress, cancelled)
}

/// [`extract`] with options (password). Encrypted archives without / with a wrong password fail
/// with a [`PasswordError`] (the first encrypted entry is probed up front, so normally nothing
/// is written).
pub fn extract_with(
    archive: &Path,
    dest_dir: &Path,
    opts: &Options,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractStats> {
    let kind = kind_of(archive).with_context(|| format!("Desteklenmeyen arşiv türü: {}", archive.display()))?;
    fs::create_dir_all(dest_dir).with_context(|| format!("Klasör oluşturulamadı: {}", dest_dir.display()))?;
    // the limit for this extraction's writers, put back however it ends
    struct Limit(u64);
    impl Drop for Limit {
        fn drop(&mut self) {
            MAX_BYTES.with(|m| m.set(self.0));
        }
    }
    let _limit = Limit(MAX_BYTES.with(|m| m.replace(opts.max_bytes.unwrap_or(u64::MAX))));
    match kind {
        Kind::Zip => extract_zip(archive, dest_dir, opts, progress, cancelled),
        Kind::SevenZ => extract_7z(archive, dest_dir, opts, progress, cancelled),
        Kind::Rar => rar::extract(archive, dest_dir, opts, progress, cancelled),
        Kind::Iso => iso::extract(archive, dest_dir, opts, progress, cancelled),
        k if is_tar(k) => extract_tar(k, archive, dest_dir, opts, progress, cancelled),
        k => extract_single(k, archive, dest_dir, progress, cancelled),
    }
}

fn extract_zip(
    archive: &Path,
    dest: &Path,
    opts: &Options,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractStats> {
    // Our own decoder when it can do the whole archive: parallel, low priority.
    if let Some(a) = own_zip(archive, opts) {
        if a.needs_password() {
            a.verify_password().map_err(own::map_err)?;
        }
        return own::extract(a, dest, &Only::new(&opts.only), progress, cancelled);
    }
    let mut za = zip::ZipArchive::new(BufReader::new(open_source(archive)?)).context("Zip dosyası okunamadı")?;
    // Validate every name first so a hostile archive writes nothing at all.
    let mut total = 0u64;
    let mut first_encrypted = None;
    for i in 0..za.len() {
        let f = za.by_index_raw(i).context("Zip girdisi okunamadı")?;
        sanitize(&names::entry_name(f.name_raw(), f.name().context("Zip girdi adı çözülemedi")?))?;
        if f.encrypted() && !f.is_dir() && first_encrypted.is_none() {
            first_encrypted = Some(i);
        }
        total += f.size();
    }
    let pw = opts.pw().map(|p| p.as_bytes());
    if let Some(i) = first_encrypted {
        // Up-front password probe: opening the entry verifies the password check value.
        let Some(pw) = pw else { return Err(PasswordError::Required.into()) };
        zip_open(&mut za, i, Some(pw))?;
    }
    let mut ex = Extractor::new(dest, total, None, progress, cancelled).only(Only::new(&opts.only));
    for i in 0..za.len() {
        let mut f = zip_open(&mut za, i, pw)?;
        let name = names::entry_name(f.name_raw(), f.name().context("Zip girdi adı çözülemedi")?).into_owned();
        let Some(rel) = sanitize(&name)? else { continue };
        let encrypted = f.encrypted();
        let r = if f.is_symlink() {
            ex.stats.skipped += 1;
            Ok(())
        } else if f.is_dir() {
            ex.dir(&rel, &name)
        } else {
            let mt = zip_mtime(f.last_modified());
            ex.file(&rel, &name, &mut f, mt)
        };
        if let Err(e) = r {
            // ZipCrypto's check byte lets 1 in 256 wrong passwords through: the CRC then fails.
            return Err(if encrypted && ex.read_failed { PasswordError::Wrong.into() } else { e });
        }
    }
    ex.emit("", true);
    Ok(ex.stats)
}

/// The archive through our own decoder when it can do all of it; password problems come
/// back as [`PasswordError`] (archives with encrypted names need the password to open).
fn own_archive(path: &Path, opts: &Options) -> Result<Option<rarchive::Archive>> {
    match rarchive::Archive::open_with_password(path, opts.pw()) {
        Ok(a) if a.can_extract() => Ok(Some(a)),
        Err(e @ (rarchive::Error::NeedPassword | rarchive::Error::BadPassword)) => Err(own::map_err(e)),
        _ => Ok(None),
    }
}

/// An archive's members as listed by our own reader.
fn own_entries(a: &rarchive::Archive) -> Vec<ArchiveEntry> {
    a.entries()
        .iter()
        .map(|e| ArchiveEntry {
            path: own::display_name(e),
            size: e.size,
            packed: e.packed_size,
            is_dir: e.is_dir,
            modified_ms: own::mtime(e).map_or(0, mtime_ms),
            encrypted: e.encrypted,
        })
        .collect()
}

/// The ZIP through our own decoder, when it can do all of it (split and spanned sets
/// included; unsupported methods / encryption go through the zip crate).
fn own_zip(path: &Path, opts: &Options) -> Option<rarchive::Archive> {
    rarchive::Archive::open_with_password(path, opts.pw()).ok().filter(|a| a.can_extract())
}

/// Opens one zip entry, decrypting when needed; password problems become [`PasswordError`].
fn zip_open<'a, R: Read + Seek>(
    za: &'a mut zip::ZipArchive<R>,
    i: usize,
    pw: Option<&[u8]>,
) -> Result<zip::read::ZipFile<'a, R>> {
    let res = match pw {
        Some(p) => za.by_index_decrypt(i, p),
        None => za.by_index(i),
    };
    res.map_err(|e| match e {
        zip::result::ZipError::InvalidPassword => PasswordError::Wrong.into(),
        zip::result::ZipError::UnsupportedArchive(m) if m == zip::result::ZipError::PASSWORD_REQUIRED => {
            PasswordError::Required.into()
        }
        e => anyhow::Error::new(e).context("Zip girdisi okunamadı"),
    })
}

fn extract_7z(
    archive: &Path,
    dest: &Path,
    opts: &Options,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractStats> {
    if let Some(a) = own_archive(archive, opts)? {
        if a.needs_password() {
            a.verify_password().map_err(own::map_err)?;
        }
        return own::extract(a, dest, &Only::new(&opts.only), progress, cancelled);
    }
    let ar = open_7z_archive(archive, opts)?;
    let encrypted = sz_is_encrypted(&ar);
    if encrypted && opts.pw().is_none() {
        return Err(PasswordError::Required.into());
    }
    let mut reader = sevenz_rust2::ArchiveReader::from_archive(ar, open_source(archive)?, sz_password(opts));
    let mut total = 0u64;
    for e in &reader.archive().files {
        sanitize(&e.name)?;
        if !e.is_directory {
            total += e.size;
        }
    }
    let mut ex = Extractor::new(dest, total, None, progress, cancelled).only(Only::new(&opts.only));
    let mut failure: Option<anyhow::Error> = None;
    let res = reader.for_each_entries(|e, r| {
        let mut step = || -> Result<()> {
            if e.is_anti_item {
                return Ok(());
            }
            let Some(rel) = sanitize(&e.name)? else { return Ok(()) };
            if e.has_windows_attributes && e.windows_attributes & REPARSE_POINT != 0 {
                ex.stats.skipped += 1;
            } else if e.is_directory {
                ex.dir(&rel, &e.name)?;
            } else {
                ex.file(&rel, &e.name, r, nt_mtime(e))?;
            }
            Ok(())
        };
        match step() {
            Ok(()) => Ok(true),
            Err(err) => {
                failure = Some(err);
                Ok(false)
            }
        }
    });
    if let Some(e) = failure {
        return Err(if encrypted && ex.read_failed { PasswordError::Wrong.into() } else { e });
    }
    res.map_err(|e| map_7z_pw(e, opts))?;
    ex.emit("", true);
    Ok(ex.stats)
}

fn extract_tar(
    kind: Kind,
    archive: &Path,
    dest: &Path,
    opts: &Options,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractStats> {
    let total = source_len(archive)?;
    let counter = Rc::new(Cell::new(0u64));
    let mut ex = Extractor::new(dest, total, Some(counter.clone()), progress, cancelled).only(Only::new(&opts.only));
    let mut ar = tar::Archive::new(open_stream(kind, archive, counter)?);
    // small files are written by a pool while the stream keeps decoding (see parwrite).
    // SF-031-C: a compressed tar's file length is the *compressed* size, so scale it up before sizing
    // the pool (a 20 000-file tar.gz must not fall back to one writer thread).
    let estimate = if kind == Kind::Tar { total } else { total.saturating_mul(32) };
    let pw = parwrite::ParWriter::new(parwrite::threads_for_size(estimate))?;
    let res = (|| -> Result<()> {
        for e in ar.entries().context("Tar okunamadı")? {
            let mut e = e.context("Tar girdisi okunamadı")?;
            pw.check()?;
            let name = String::from_utf8_lossy(&e.path_bytes()).into_owned();
            let t = e.header().entry_type();
            let mt = e.header().mtime().ok().and_then(tar_mtime);
            if t.is_dir() {
                if let Some(rel) = sanitize(&name)? {
                    ex.dir(&rel, &name)?;
                }
            } else if t.is_file() || t.is_contiguous() {
                let Some(rel) = sanitize(&name)? else { continue };
                if !ex.only.wants(&rel) {
                    // Advancing the TAR iterator would drain the whole member without polling.
                    ex.skip_member(&name, &mut e)?;
                    continue;
                }
                let size = e.size();
                if size > ex.max.saturating_sub(ex.written_all) {
                    return Err(too_big());
                }
                if size <= parwrite::SMALL {
                    ex.check_cancel()?;
                    let mut data = Vec::with_capacity(size as usize);
                    if let Err(err) = e.read_to_end(&mut data) {
                        ex.read_failed = true;
                        return Err(anyhow::Error::new(err).context(format!("Arşiv girdisi okunamadı: {name}")));
                    }
                    // SF-024: reserve on the reader thread so both the next pooled
                    // member and the next direct write see the same remaining budget.
                    let bytes = data.len() as u64;
                    if bytes > ex.max.saturating_sub(ex.written_all) {
                        return Err(too_big());
                    }
                    ex.written_all += bytes;
                    ex.emit(&name, false);
                    pw.submit(extraction_target(dest, &rel, false)?, data, mt)?;
                } else {
                    ex.file(&rel, &name, &mut e, mt)?;
                }
            } else if t.is_symlink() || t.is_hard_link() {
                sanitize(&name)?;
                ex.stats.skipped += 1;
            }
            // pax / GNU metadata entries are consumed by the tar crate itself.
        }
        Ok(())
    })();
    if res.is_err() {
        pw.abandon();
        drop(pw);
        return res.map(|_| ex.stats);
    }
    let (files, bytes, renamed) = pw.finish()?;
    ex.stats.files += files;
    ex.stats.bytes += bytes;
    ex.stats.renamed += renamed;
    ex.emit("", true);
    Ok(ex.stats)
}

fn extract_single(
    kind: Kind,
    archive: &Path,
    dest: &Path,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<ExtractStats> {
    let meta = fs::metadata(archive)?;
    let counter = Rc::new(Cell::new(0u64));
    let mut ex = Extractor::new(dest, source_len(archive)?, Some(counter.clone()), progress, cancelled);
    let mut s = open_stream(kind, archive, counter)?;
    let name = single_name(archive);
    let rel = sanitize(&name)?.context("Geçersiz dosya adı")?;
    ex.file(&rel, &name, &mut s, meta.modified().ok())?;
    ex.emit("", true);
    Ok(ex.stats)
}

// ---------------------------------------------------------------- compress

struct Item {
    path: PathBuf,
    name: String,
    is_dir: bool,
    size: u64,
    mtime: Option<SystemTime>,
}

#[cfg(windows)]
fn is_reparse(m: &fs::Metadata) -> bool {
    m.file_attributes() & REPARSE_POINT != 0
}

/// Off Windows the reparse-point counterpart is a symbolic link (callers pass `symlink_metadata`).
#[cfg(not(windows))]
fn is_reparse(m: &fs::Metadata) -> bool {
    m.file_type().is_symlink()
}

fn collect(sources: &[PathBuf], skip: &[PathBuf]) -> Result<Vec<Item>> {
    collect_checked(sources, skip, None)
}

fn collect_checked(sources: &[PathBuf], skip: &[PathBuf], cancel: Option<&dyn Fn() -> bool>) -> Result<Vec<Item>> {
    let mut items = Vec::new();
    let mut used: HashSet<String> = HashSet::new();
    let skip_names: Vec<_> = skip.iter().filter_map(|p| p.file_name().map(|n| n.to_os_string())).collect();
    let skip_canon: Vec<PathBuf> = skip
        .iter()
        .filter_map(|p| Some(fs::canonicalize(p.parent()?).ok()?.join(p.file_name()?)))
        .collect();
    let is_skipped = |p: &Path| -> bool {
        let Some(n) = p.file_name() else { return false };
        if !skip_names.iter().any(|s| s.eq_ignore_ascii_case(n)) {
            return false;
        }
        fs::canonicalize(p).map(|c| skip_canon.iter().any(|s| s.as_os_str().eq_ignore_ascii_case(c.as_os_str()))).unwrap_or(false)
    };

    fn walk(dir: &Path, prefix: &str, items: &mut Vec<Item>, is_skipped: &dyn Fn(&Path) -> bool, cancel: Option<&dyn Fn() -> bool>) -> Result<()> {
        let mut children: Vec<_> = fs::read_dir(dir)
            .with_context(|| format!("Klasör okunamadı: {}", dir.display()))?
            .filter(|e| cancel.is_some() || e.is_ok())
            .map(|e| {
                if cancel.is_some_and(|c| c()) {
                    return Err(Cancelled.into());
                }
                e.with_context(|| dir.display().to_string())
            })
            .collect::<Result<_>>()?;
        children.sort_by_key(|e| e.file_name());
        for c in children {
            let p = c.path();
            if cancel.is_some_and(|c| c()) {
                return Err(Cancelled.into());
            }
            let m = match fs::symlink_metadata(&p) {
                Ok(m) => m,
                Err(_) if cancel.is_none() => continue,
                Err(e) => return Err(e).with_context(|| p.display().to_string()),
            };
            if is_reparse(&m) || is_skipped(&p) {
                continue;
            }
            let name = format!("{prefix}/{}", c.file_name().to_string_lossy());
            if m.is_dir() {
                items.push(Item { path: p.clone(), name: name.clone(), is_dir: true, size: 0, mtime: m.modified().ok() });
                walk(&p, &name, items, is_skipped, cancel)?;
            } else if m.is_file() {
                items.push(Item { path: p, name, is_dir: false, size: m.len(), mtime: m.modified().ok() });
            }
        }
        Ok(())
    }

    for src in sources {
        if cancel.is_some_and(|c| c()) {
            return Err(Cancelled.into());
        }
        let m = fs::symlink_metadata(src).with_context(|| format!("Kaynak bulunamadı: {}", src.display()))?;
        if is_reparse(&m) || is_skipped(src) {
            continue;
        }
        let base = src.file_name().map(|n| n.to_string_lossy().into_owned()).context("Geçersiz kaynak yolu")?;
        // Unique top-level names so two sources called "a" do not collide inside the archive.
        let mut name = base.clone();
        let mut n = 2;
        while !used.insert(name.to_lowercase()) {
            let (stem, ext) = split_name(&base);
            name = format!("{stem} ({n}){ext}");
            n += 1;
        }
        if m.is_dir() {
            items.push(Item { path: src.clone(), name: name.clone(), is_dir: true, size: 0, mtime: m.modified().ok() });
            walk(src, &name, &mut items, &is_skipped, cancel)?;
        } else if m.is_file() {
            items.push(Item { path: src.clone(), name, is_dir: false, size: m.len(), mtime: m.modified().ok() });
        }
    }
    Ok(items)
}

struct CompressCtx<'a> {
    progress: &'a mut dyn FnMut(Progress),
    cancelled: &'a dyn Fn() -> bool,
    done: u64,
    total: u64,
    last_emit: u64,
    was_cancelled: bool,
    current: String,
}

impl CompressCtx<'_> {
    fn emit(&mut self, force: bool) {
        if force || self.done.saturating_sub(self.last_emit) >= 128 * 1024 || self.done >= self.total {
            self.last_emit = self.done;
            (self.progress)(Progress { done_bytes: self.done, total_bytes: self.total, current: self.current.clone() });
        }
    }
}

/// File reader that reports progress and honours cancellation.
struct Feed<'a, 'b> {
    file: File,
    ctx: &'a mut CompressCtx<'b>,
}

impl Read for Feed<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if (self.ctx.cancelled)() {
            self.ctx.was_cancelled = true;
            return Err(io::Error::other("iptal"));
        }
        let n = self.file.read(buf)?;
        self.ctx.done += n as u64;
        self.ctx.emit(false);
        Ok(n)
    }
}

fn zstd_level(level: u32) -> i32 {
    [1, 3, 5, 7, 9, 11, 13, 15, 17, 19][level.min(9) as usize]
}

/// Creates `dest_archive` from files / folders. `level` is 0 (store / fastest) to 9 (smallest);
/// 5 is a good default. Folders are added recursively under their own name; symlinks and
/// junctions are skipped. If `dest_archive` already exists a free name (`x (2).zip`) is used —
/// see [`CompressStats::path`]. The archive is written to `<name>.part` and renamed on success,
/// so cancellation or failure never leaves a truncated archive behind.
pub fn compress(
    sources: &[PathBuf],
    dest_archive: &Path,
    format: Format,
    level: u32,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<CompressStats> {
    compress_with(sources, dest_archive, format, level, &CompressOptions::default(), progress, cancelled)
}

/// [`compress`] with options. With a password zip uses AES-256 and 7z uses AES-256 plus
/// header encryption (file names hidden); tar.zst cannot be encrypted and fails with
/// "Bu biçim parolayı desteklemiyor".
pub fn compress_with(
    sources: &[PathBuf],
    dest_archive: &Path,
    format: Format,
    level: u32,
    opts: &CompressOptions,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<CompressStats> {
    if sources.is_empty() {
        bail!("Sıkıştırılacak öğe yok");
    }
    let password = opts.password.as_deref().filter(|p| !p.is_empty());
    if password.is_some() && !format.encrypts() {
        bail!("Bu biçim parolayı desteklemiyor");
    }
    let level = level.min(9);
    let volume = opts.volume_size.filter(|v| *v > 0);
    if let Some(parent) = dest_archive.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    // Reserve the name even during enumeration, excluding our own file if the
    // destination is inside the source. Never clean up another job's part.
    let (final_path, part, file) = reserve_archive(dest_archive, volume.is_some())?;
    let items = match collect(sources, &[final_path.clone(), part.clone()]) {
        Ok(items) => items,
        Err(e) => {
            drop(file);
            let _ = fs::remove_file(&part);
            return Err(e);
        }
    };
    let total: u64 = items.iter().map(|i| i.size).sum();
    let mut ctx = CompressCtx { progress, cancelled, done: 0, total, last_emit: 0, was_cancelled: false, current: String::new() };

    // SF-024-B: never reopen the part by name in a writer.
    let res = match format {
        Format::Zip => write_zip(&items, file, &part, level, password, &mut ctx),
        Format::SevenZ => write_7z(&items, file, level, password, opts.dict_size, &mut ctx),
        Format::TarZst => write_tar_zst(&items, file, level, &mut ctx),
        Format::Tar => write_tar(&items, file, &mut ctx),
        Format::TarGz => write_tar_gz(&items, file, level, &mut ctx),
    };
    match res {
        Ok(()) => {
            let archive_bytes = fs::metadata(&part)?.len();
            let path = match volume {
                Some(v) if archive_bytes > v => match split_into_volumes(&part, &final_path, v, ctx.cancelled) {
                    Ok(first) => first,
                    Err(e) => {
                        let _ = fs::remove_file(&part);
                        return if (ctx.cancelled)() { Err(Cancelled.into()) } else { Err(e) };
                    }
                },
                _ => {
                    if let Err(e) = publish_new(&part, &final_path) {
                        let _ = fs::remove_file(&part);
                        return Err(e).with_context(|| format!("Arşiv kaydedilemedi: {}", final_path.display()));
                    }
                    final_path.clone()
                }
            };
            ctx.emit(true);
            Ok(CompressStats {
                path,
                files: items.iter().filter(|i| !i.is_dir).count() as u64,
                dirs: items.iter().filter(|i| i.is_dir).count() as u64,
                bytes: total,
                archive_bytes,
            })
        }
        Err(e) => {
            let _ = fs::remove_file(&part);
            if ctx.was_cancelled || (ctx.cancelled)() { Err(Cancelled.into()) } else { Err(e) }
        }
    }
}

/// The folder entries above `item` (a file), outermost first, with the modification time the disk
/// has. An archive that starts in the middle of a tree repeats them, so it opens on its own.
fn ancestors(item: &Item) -> Vec<(String, Option<SystemTime>)> {
    let parts: Vec<&str> = item.name.split('/').collect();
    if parts.len() < 2 {
        return Vec::new();
    }
    let mut acc = String::new();
    let mut names = Vec::with_capacity(parts.len() - 1);
    for seg in &parts[..parts.len() - 1] {
        if !acc.is_empty() {
            acc.push('/');
        }
        acc.push_str(seg);
        names.push(acc.clone());
    }
    let mut disk: Vec<&Path> = item.path.ancestors().skip(1).take(names.len()).collect();
    disk.reverse();
    names
        .into_iter()
        .zip(disk)
        .map(|(name, path)| {
            let mtime = fs::symlink_metadata(path).ok().and_then(|m| m.modified().ok());
            (name, mtime)
        })
        .collect()
}

/// `dest` for part `index` (0-based) of a limited run: `out.zip` → `out-1.zip`, `out-2.zip`, …
fn numbered_part(dest: &Path, index: usize) -> PathBuf {
    let name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, ext) = split_name(&name);
    dest.parent().unwrap_or_else(|| Path::new("")).join(format!("{stem}-{}{ext}", index + 1))
}

/// Writes `sources` as independent ZIP archives, each holding at most `limits.max_files` files and
/// taking at most `limits.max_bytes` bytes **once finished** (SF-025). Unlike
/// [`CompressOptions::volume_size`] these are separate archives, not parts of one: each one opens on
/// its own.
///
/// The selection is walked once (folders under their own names, junctions and symlinks skipped,
/// empty folders kept) and filled into archives in that order; an archive that starts in the middle
/// of a tree repeats the folder entries above its first file. Nothing is overwritten: every archive
/// is reserved as `<name>.part` and published under a free name, and a cancelled or failed run
/// removes its unfinished part. Source files are never changed or deleted.
///
/// A file that does not fit under `max_bytes` even in an archive of its own stops the run with its
/// name; the archives finished before it stay (each is complete and valid).
pub fn compress_zip_parts(
    sources: &[PathBuf],
    dest_archive: &Path,
    level: u32,
    opts: &CompressOptions,
    limits: SplitLimits,
    progress: &mut dyn FnMut(Progress),
    cancelled: &dyn Fn() -> bool,
) -> Result<Vec<CompressStats>> {
    let limits = limits.normalized();
    if sources.is_empty() {
        bail!("Sıkıştırılacak öğe yok");
    }
    if !limits.any() {
        return compress_with(sources, dest_archive, Format::Zip, level, opts, progress, cancelled).map(|s| vec![s]);
    }
    if opts.volume_size.filter(|v| *v > 0).is_some() {
        bail!("Parçalara bölme ile arşiv sınırları birlikte kullanılamaz");
    }
    let level = level.min(9);
    if let Some(parent) = dest_archive.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    // The walk happens before any part exists, so a part written into a folder being archived can
    // never end up inside a later archive of the same run.
    // The unnumbered name is not an output. It may itself be a selected input.
    // Resolve only selected roots, preserving selection order even for child-first selections.
    let mut roots = Vec::new();
    let mut selected = HashSet::new();
    for path in sources {
        if cancelled() {
            return Err(Cancelled.into());
        }
        if is_reparse(&fs::symlink_metadata(path).with_context(|| path.display().to_string())?) {
            continue;
        }
        let key = fs::canonicalize(path).with_context(|| path.display().to_string())?;
        if selected.insert(key.clone()) {
            roots.push((key, path));
        }
    }
    let roots: Vec<_> = roots.into_iter()
        .filter(|(key, _)| !key.ancestors().skip(1).any(|p| selected.contains(p)))
        .map(|(_, path)| path.clone()).collect();
    let items = collect_checked(&roots, &[], Some(cancelled))?;
    for item in &items {
        if item.name.len() + usize::from(item.is_dir) > u16::MAX as usize || item.path.to_str().is_none() {
            bail!("Geçersiz kaynak yolu: {}", item.path.display());
        }
    }
    if items.is_empty() {
        bail!("Sıkıştırılacak öğe yok");
    }
    let total: u64 = items.iter().map(|i| i.size).sum();
    let mut ctx = CompressCtx { progress, cancelled, done: 0, total, last_emit: 0, was_cancelled: false, current: String::new() };
    let part_name = |index: usize| numbered_part(dest_archive, index);
    let password = opts.password.as_deref().filter(|p| !p.is_empty());
    let res = match password {
        None => zipwrite::write_split(&items, &part_name, level, limits, &mut ctx),
        Some(pw) => write_zip_encrypted_split(&items, &part_name, level, pw, limits, &mut ctx),
    };
    match res {
        Ok(parts) => Ok(parts),
        Err(e) => {
            if ctx.was_cancelled || cancelled() {
                Err(Cancelled.into())
            } else {
                Err(e)
            }
        }
    }
}

fn check_source(item: &Item, read: u64) -> Result<()> {
    let m = fs::symlink_metadata(&item.path).with_context(|| item.path.display().to_string())?;
    if read != item.size || !m.is_file() || is_reparse(&m) || m.len() != item.size || m.modified().ok() != item.mtime {
        bail!("Kaynak değişti: {}", item.path.display());
    }
    Ok(())
}

/// A writer that knows how many bytes it has taken: the encrypted path checks a part's size while
/// the `zip` crate still owns the file. `Cell` because after `abort_file` the crate hands out only a
/// shared reference, and the bytes it seeked back over still have to be dropped.
struct CountingFile {
    file: File,
    pos: std::cell::Cell<u64>,
}

impl CountingFile {
    fn pos(&self) -> u64 {
        self.pos.get()
    }

    /// Cuts the file at the current position: `abort_file` only seeks back, it leaves the entry's
    /// bytes behind, and they would sit after the end record of the finished archive.
    fn truncate(&self) -> io::Result<()> {
        self.file.set_len(self.pos.get())
    }
}

impl Write for CountingFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let n = self.file.write(buf)?;
        self.pos.set(self.pos.get() + n as u64);
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl Seek for CountingFile {
    fn seek(&mut self, from: SeekFrom) -> io::Result<u64> {
        let p = self.file.seek(from)?;
        self.pos.set(p);
        Ok(p)
    }
}

/// zip_put uses DOS time, a trailing slash for folders and an AES extra for files.
fn encrypted_central(item: &Item, offset: u64) -> u64 {
    let sizes = item.size >= 0xFFFF_0000;
    let large_offset = offset >= u32::MAX as u64;
    46 + item.name.len() as u64 + if item.is_dir { 1 } else { 11 }
        + 4 * u64::from(sizes || large_offset) + 16 * u64::from(sizes) + 8 * u64::from(large_offset)
}

/// One archive of an encrypted limited run (WinZip AES through the `zip` crate).
struct EncPart {
    dest: PathBuf,
    part: PathBuf,
    zw: Option<zip::ZipWriter<CountingFile>>,
    entries: usize,
    files: usize,
    dirs: usize,
    bytes: u64,
    max: u64,
    cd: u64,
    names: std::collections::HashSet<String>,
}

impl Drop for EncPart {
    fn drop(&mut self) {
        drop(self.zw.take());
        if !self.part.as_os_str().is_empty() {
            let _ = fs::remove_file(&self.part);
        }
    }
}

impl EncPart {
    fn open(index: usize, part_name: &dyn Fn(usize) -> PathBuf, max: u64) -> Result<EncPart> {
        let (dest, part, file) = reserve_archive(&part_name(index), false)?;
        Ok(EncPart {
            dest,
            part,
            zw: Some(zip::ZipWriter::new(CountingFile { file, pos: std::cell::Cell::new(0) })),
            max,
            entries: 0,
            files: 0,
            dirs: 0,
            bytes: 0,
            cd: 0,
            names: std::collections::HashSet::new(),
        })
    }

    /// Whether the archive would stay within `max` if it held `extra_cd` more bytes of central
    /// directory and `entries` entries, with the data written so far at `pos`. The `zip` crate adds
    /// the ZIP64 end records over 4 GiB as well as over 65534 entries, so both need the longer tail.
    fn fits(&self, pos: u64, extra_cd: u64, entries: usize, max: u64) -> bool {
        let cd = self.cd + extra_cd;
        let tail = if entries > 0xFFFF || pos > 0xFFFF_FFFF || cd > 0xFFFF_FFFF { 98 } else { 22 };
        pos + cd + tail <= max
    }

    fn finish(mut self) -> Result<CompressStats> {
        let zw = self.zw.take().expect("part open");
        let writer = zw.finish().map_err(|e| anyhow::Error::new(e).context("Arşiv kapatılamadı"))?;
        let archive_bytes = writer.file.metadata()?.len();
        if archive_bytes > self.max {
            bail!("Arşiv sınırı aşıldı: {}", self.dest.display());
        }
        drop(writer); // the file is closed before it is renamed
        publish_new(&self.part, &self.dest).with_context(|| format!("Arşiv kaydedilemedi: {}", self.dest.display()))?;
        self.part.clear();
        Ok(CompressStats {
            path: self.dest.clone(),
            files: self.files as u64,
            dirs: self.dirs as u64,
            bytes: self.bytes,
            archive_bytes,
        })
    }
}

/// Writes the folder entries above `item` into an archive that starts with it.
fn enc_put_ancestors(part: &mut EncPart, item: &Item, level: u32, password: &str, ctx: &mut CompressCtx) -> Result<()> {
    for (name, mtime) in ancestors(item) {
        if part.names.contains(&name) {
            continue;
        }
        let dir = Item { path: PathBuf::new(), name: name.clone(), is_dir: true, size: 0, mtime };
        let zw = part.zw.as_mut().expect("part open");
        part.cd += encrypted_central(&dir, zw.get_ref().context("ZIP")?.pos());
        zip_put(zw, &dir, level, Some(password), ctx)?;
        part.entries += 1;
        part.dirs += 1;
        part.names.insert(name);
    }
    Ok(())
}

/// Closes the current encrypted archive and opens the next one, with the folders above `file`.
fn enc_roll(part: &mut EncPart, parts: &mut Vec<CompressStats>, part_name: &dyn Fn(usize) -> PathBuf, file: &Item, level: u32, password: &str, ctx: &mut CompressCtx) -> Result<()> {
    let next = EncPart::open(parts.len() + 1, part_name, part.max)?;
    let old = std::mem::replace(part, next);
    parts.push(old.finish()?);
    enc_put_ancestors(part, file, level, password, ctx)
}

/// [`compress_zip_parts`] with a password: the `zip` crate writes WinZip AES. The limit is checked
/// after each entry from the bytes really written and the central directory length. One
/// entry per archive is compressed twice — the one that no longer fits.
fn write_zip_encrypted_split(
    items: &[Item],
    part_name: &dyn Fn(usize) -> PathBuf,
    level: u32,
    password: &str,
    limits: SplitLimits,
    ctx: &mut CompressCtx,
) -> Result<Vec<CompressStats>> {
    let max = limits.max_bytes.unwrap_or(u64::MAX);
    let mut parts: Vec<CompressStats> = Vec::new();
    let mut part = EncPart::open(0, part_name, max)?;
    for item in items {
        if (ctx.cancelled)() {
            ctx.was_cancelled = true;
            bail!("iptal");
        }
        ctx.current = item.name.clone();
        if !item.is_dir && limits.max_files.is_some_and(|m| part.files >= m) {
            enc_roll(&mut part, &mut parts, part_name, item, level, password, ctx)?;
        }
        let mut retried = false;
        loop {
            let zw = part.zw.as_mut().expect("part open");
            let start = zw.get_ref().context("ZIP")?.pos();
            let before = ctx.done;
            zip_put(zw, item, level, Some(password), ctx)?;
            if !item.is_dir {
                check_source(item, ctx.done - before)?;
                if limits.max_bytes.is_some() {
                    // zip 9 exposes no finish_file. Starting a scratch entry closes Deflate
                    // and writes the AES tag; abort rewinds only that scratch header.
                    zw.start_file("\0", zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored))?;
                    zw.abort_file()?;
                    zw.get_ref().context("ZIP")?.truncate()?;
                }
            }
            if (ctx.cancelled)() {
                return Err(Cancelled.into());
            }
            let pos = zw.get_ref().context("ZIP")?.pos();
            let bound = encrypted_central(item, start);
            if part.fits(pos, bound, part.entries + 1, max) {
                part.cd += bound;
                part.entries += 1;
                if item.is_dir {
                    part.dirs += 1;
                } else {
                    part.files += 1;
                    part.bytes += item.size;
                }
                part.names.insert(item.name.clone());
                break;
            }
            // does not fit here: take it out again (the crate seeks back, the bytes must go too)
            {
                let zw = part.zw.as_mut().expect("part open");
                zw.abort_file().map_err(|e| anyhow::Error::new(e).context("Arşiv girdisi geri alınamadı"))?;
                if let Some(w) = zw.get_ref() {
                    w.truncate()?;
                }
            }
            if retried || (part.files == 0 && part.entries == item.name.matches('/').count()
                && item.name.match_indices('/').all(|(i, _)| part.names.contains(&item.name[..i]))) {
                bail!("{}", too_big_message(&item.name, item.size, max));
            }
            // it will be read (and compressed) a second time in the next archive
            ctx.done = ctx.done.saturating_sub(item.size);
            retried = true;
            enc_roll(&mut part, &mut parts, part_name, item, level, password, ctx)?;
        }
    }
    if (ctx.cancelled)() {
        return Err(Cancelled.into());
    }
    parts.push(part.finish()?);
    Ok(parts)
}

/// A file too large for one archive under the limit: the run stops and says which one.
fn too_big_message(name: &str, size: u64, max: u64) -> String {
    format!("Bu dosya arşiv sınırına sığmıyor: {name} ({size} bayt; sınır {max} bayt)")
}

/// An existing part can be a live reservation or an interrupted operation.
/// Leave it alone and try the same numbered names as for an occupied archive.
fn reserve_archive(p: &Path, split: bool) -> Result<(PathBuf, PathBuf, File)> {
    let suffix = |p: &Path, suffix: &str| {
        let mut s = p.as_os_str().to_os_string();
        s.push(suffix);
        PathBuf::from(s)
    };
    let name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (stem, ext) = split_name(&name);
    let dir = p.parent().unwrap_or(Path::new(""));
    let numbered = (2..100_000u32).map(|n| dir.join(format!("{stem} ({n}){ext}")));
    for dest in std::iter::once(p.to_path_buf()).chain(numbered) {
        if fs::symlink_metadata(&dest).is_ok() || (split && fs::symlink_metadata(suffix(&dest, ".001")).is_ok()) {
            continue;
        }
        let part = suffix(&dest, ".part");
        match File::create_new(&part) {
            Ok(file) => return Ok((dest, part, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e).with_context(|| format!("Oluşturulamadı: {}", part.display())),
        }
    }
    bail!("Arşiv kaydedilemedi: {}", p.display())
}

/// Cuts the finished archive `part` into `final.001`, `final.002`, ... of `size` bytes (the
/// last one shorter) and removes `part`. Returns the first part. On failure the parts written
/// so far are removed.
fn split_into_volumes(part: &Path, final_path: &Path, size: u64, cancelled: &dyn Fn() -> bool) -> Result<PathBuf> {
    let name = |n: u32| {
        let mut s = final_path.as_os_str().to_os_string();
        s.push(format!(".{n:03}"));
        PathBuf::from(s)
    };
    let mut written: Vec<PathBuf> = Vec::new();
    let mut run = || -> Result<()> {
        let mut src = File::open(part)?;
        let total = src.metadata()?.len();
        let mut buf = vec![0u8; CHUNK.min(1 << 20)];
        let mut done = 0u64;
        let mut n = 1u32;
        while done < total {
            let path = name(n);
            let mut out = File::create_new(&path).with_context(|| format!("Arşiv kaydedilemedi: {}", path.display()))?;
            written.push(path);
            let mut left = size.min(total - done);
            while left > 0 {
                if cancelled() {
                    bail!("iptal");
                }
                let want = (buf.len() as u64).min(left) as usize;
                src.read_exact(&mut buf[..want])?;
                out.write_all(&buf[..want])?;
                left -= want as u64;
                done += want as u64;
            }
            out.flush()?;
            n += 1;
        }
        Ok(())
    };
    match run() {
        Ok(()) => {
            let _ = fs::remove_file(part);
            Ok(name(1))
        }
        Err(e) => {
            for p in &written {
                let _ = fs::remove_file(p);
            }
            Err(e)
        }
    }
}

// The final name may have been taken while compressing. Unlike std::fs::rename,
// this move never replaces another file.
#[cfg(windows)]
fn publish_new(part: &Path, dest: &Path) -> Result<()> {
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS};
    use windows::core::HSTRING;
    // Both names are siblings. Canonicalizing only the directory gives extended
    // paths without resolving a link at either leaf.
    let parent = part.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let parent = fs::canonicalize(parent)?;
    let leaf = |p: &Path| -> Result<HSTRING> {
        Ok(HSTRING::from(parent.join(p.file_name().context("missing archive name")?).as_os_str()))
    };
    let (src, dst) = (leaf(part)?, leaf(dest)?);
    unsafe { MoveFileExW(&src, &dst, MOVE_FILE_FLAGS(0))? };
    Ok(())
}

#[cfg(target_os = "macos")]
fn publish_new(part: &Path, dest: &Path) -> Result<()> {
    use std::ffi::{CString, c_char, c_int, c_uint};
    use std::os::unix::ffi::OsStrExt;
    unsafe extern "C" {
        fn renamex_np(from: *const c_char, to: *const c_char, flags: c_uint) -> c_int;
    }
    const RENAME_EXCL: c_uint = 4;
    let src = CString::new(part.as_os_str().as_bytes())?;
    let dst = CString::new(dest.as_os_str().as_bytes())?;
    // Darwin's exclusive rename also works on volumes without hard links.
    if unsafe { renamex_np(src.as_ptr(), dst.as_ptr(), RENAME_EXCL) } != 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}

#[cfg(not(any(windows, target_os = "macos")))]
fn publish_new(part: &Path, dest: &Path) -> Result<()> {
    fs::hard_link(part, dest)?;
    let _ = fs::remove_file(part);
    Ok(())
}

fn feed<'a, 'b>(item: &Item, ctx: &'a mut CompressCtx<'b>) -> Result<Feed<'a, 'b>> {
    ctx.current = item.name.clone();
    ctx.emit(true);
    let file = File::open(&item.path).with_context(|| format!("Dosya açılamadı: {}", item.path.display()))?;
    Ok(Feed { file, ctx })
}

/// The options the `zip` crate writes `item` with, before any encryption.
fn zip_options(item: &Item, level: u32) -> zip::write::SimpleFileOptions {
    use zip::write::SimpleFileOptions;
    let method = if level == 0 { zip::CompressionMethod::Stored } else { zip::CompressionMethod::Deflated };
    let mut opts = SimpleFileOptions::default().compression_method(method);
    if level > 0 {
        opts = opts.compression_level(Some(level as i64));
    }
    if let Some(dt) = item.mtime.and_then(timeconv::systemtime_to_local_fields).and_then(|(y, mo, d, h, mi, s)| {
        zip::DateTime::from_date_and_time(y, mo, d, h, mi, s).ok()
    }) {
        opts = opts.last_modified_time(dt);
    }
    if !item.is_dir {
        opts = opts.large_file(item.size >= 0xFFFF_0000);
    }
    opts
}

fn zip_put<W: Write + Seek>(
    zw: &mut zip::ZipWriter<W>,
    item: &Item,
    level: u32,
    password: Option<&str>,
    ctx: &mut CompressCtx,
) -> Result<()> {
    if (ctx.cancelled)() {
        ctx.was_cancelled = true;
        bail!("iptal");
    }
    let opts = zip_options(item, level);
    if item.is_dir {
        zw.add_directory(item.name.clone(), opts)?;
    } else {
        if let Some(pw) = password {
            let opts = opts.with_aes_encryption(zip::AesMode::Aes256, pw);
            zw.start_file(item.name.clone(), opts)?;
        } else {
            zw.start_file(item.name.clone(), opts)?;
        }
        let src = feed(item, ctx)?;
        io::copy(&mut BufReader::with_capacity(CHUNK, src), zw)
            .with_context(|| format!("Eklenemedi: {}", item.path.display()))?;
    }
    Ok(())
}

fn write_zip(items: &[Item], file: File, part: &Path, level: u32, password: Option<&str>, ctx: &mut CompressCtx) -> Result<()> {
    // our parallel writer; a password needs WinZip AES from the zip crate
    match password {
        None => zipwrite::write(items, file, part, level, ctx, false),
        Some(pw) => zipwrite::write_aes(items, file, part, level, pw, ctx),
    }
}

fn sz_content_methods(level: u32, password: Option<&str>) -> Vec<sevenz_rust2::EncoderConfiguration> {
    sz_content_methods_mt(level, password, false, None)
}

/// `mt`: LZMA2 in independent chunks on several threads (for big solid blocks).
fn sz_content_methods_mt(level: u32, password: Option<&str>, mt: bool, dict: Option<u64>) -> Vec<sevenz_rust2::EncoderConfiguration> {
    use sevenz_rust2::{EncoderConfiguration, EncoderMethod, encoder_options::*};
    let cfg = if level == 0 {
        EncoderConfiguration::new(EncoderMethod::COPY)
    } else {
        let dict = dict.map(|d| d.clamp(DICT_MIN, DICT_MAX));
        let mut opts = match sz_threads(level, dict) {
            (t, chunk) if mt && t > 1 => Lzma2Options::from_level_mt(level, t, chunk),
            _ => Lzma2Options::from_level(level),
        };
        if let Some(d) = dict {
            opts.set_dictionary_size(d as u32);
        }
        EncoderConfiguration::new(EncoderMethod::LZMA2).with_options(EncoderOptions::Lzma2(opts))
    };
    match password {
        // AES first, then the compressor (the order the sevenz-rust2 docs use); the header is
        // encrypted too (default), so names are hidden.
        Some(pw) => vec![AesEncoderOptions::new(pw.into()).into(), cfg],
        None => vec![cfg],
    }
}

fn sz_put<W: Write + Seek>(sw: &mut sevenz_rust2::ArchiveWriter<W>, item: &Item, ctx: &mut CompressCtx) -> Result<()> {
    use sevenz_rust2::ArchiveEntry;
    if (ctx.cancelled)() {
        ctx.was_cancelled = true;
        bail!("iptal");
    }
    let entry = ArchiveEntry::from_path(&item.path, item.name.clone());
    if item.is_dir {
        sw.push_archive_entry::<&[u8]>(entry, None).map_err(|e| anyhow::Error::new(e).context("7z'ye eklenemedi"))?;
    } else {
        let src = feed(item, ctx)?;
        sw.push_archive_entry(entry, Some(src))
            .map_err(|e| anyhow::Error::new(e).context(format!("7z'ye eklenemedi: {}", item.path.display())))?;
    }
    Ok(())
}

/// A source file opened on its first read and closed at its end (a solid block takes the
/// readers of all its files up front: thousands of open handles otherwise). Reports
/// progress and honours cancellation from the calling thread.
struct LazySource<'a, 'b> {
    path: PathBuf,
    file: Option<File>,
    finished: bool,
    ctx: &'a std::cell::RefCell<&'a mut CompressCtx<'b>>,
}

impl Read for LazySource<'_, '_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.finished {
            return Ok(0);
        }
        {
            let mut c = self.ctx.borrow_mut();
            if (c.cancelled)() {
                c.was_cancelled = true;
                return Err(io::Error::new(io::ErrorKind::Interrupted, "iptal"));
            }
        }
        if self.file.is_none() {
            let f = File::open(&self.path).map_err(|e| io::Error::new(e.kind(), format!("Dosya açılamadı: {}: {e}", self.path.display())))?;
            self.file = Some(f);
            self.ctx.borrow_mut().current = self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        }
        let n = self.file.as_mut().unwrap().read(buf)?;
        if n == 0 {
            self.file = None;
            self.finished = true;
        }
        let mut c = self.ctx.borrow_mut();
        c.done += n as u64;
        c.emit(false);
        Ok(n)
    }
}

/// LZMA2 threads and chunk size: 7-Zip-style, each chunk (4 × the dictionary, 32 MB at
/// least) is compressed on its own thread. The encoder needs ~11 × the dictionary per thread,
/// so the thread count keeps that near 1 GB.
fn sz_threads(level: u32, dict: Option<u64>) -> (u32, u64) {
    let dict: u64 = dict.unwrap_or([1 << 18, 1 << 20, 1 << 21, 1 << 22, 1 << 22, 1 << 23, 1 << 23, 1 << 24, 1 << 25, 1 << 26][level.min(9) as usize]);
    let chunk = (dict * 4).max(32 << 20);
    let per_thread = dict * 11 + chunk;
    let cores = std::thread::available_parallelism().map_or(4, |n| n.get()) as u64;
    let threads = cores.min((1u64 << 30) / per_thread).clamp(1, 32);
    (threads as u32, chunk)
}

/// The 7z dictionary sizes a caller may ask for ([`CompressOptions::dict_size`]).
pub const DICT_MIN: u64 = 64 << 10;
pub const DICT_MAX: u64 = 1 << 30;

/// Files per solid block at most (bytes): one damaged block or one file to extract never
/// means decoding everything.
const SOLID_BLOCK: u64 = 1 << 30;

fn write_7z(items: &[Item], file: File, level: u32, password: Option<&str>, dict: Option<u64>, ctx: &mut CompressCtx) -> Result<()> {
    use sevenz_rust2::{ArchiveEntry, SourceReader};
    let mut sw = sevenz_rust2::ArchiveWriter::new(file).map_err(|e| anyhow::Error::new(e).context("7z oluşturulamadı"))?;
    sw.set_content_methods(sz_content_methods_mt(level, password, true, dict));
    // folders and empty files carry no data
    for item in items.iter().filter(|i| i.is_dir || i.size == 0) {
        if (ctx.cancelled)() {
            ctx.was_cancelled = true;
            bail!("iptal");
        }
        let entry = ArchiveEntry::from_path(&item.path, item.name.clone());
        sw.push_archive_entry::<&[u8]>(entry, None).map_err(|e| anyhow::Error::new(e).context("7z'ye eklenemedi"))?;
    }
    // the rest solid (like 7-Zip), in blocks; LZMA2 compresses each block on several threads
    let files: Vec<&Item> = items.iter().filter(|i| !i.is_dir && i.size > 0).collect();
    let cell = std::cell::RefCell::new(ctx);
    let mut start = 0;
    while start < files.len() {
        let mut end = start;
        let mut bytes = 0u64;
        while end < files.len() && (end == start || bytes + files[end].size <= SOLID_BLOCK) {
            bytes += files[end].size;
            end += 1;
        }
        let block = &files[start..end];
        let entries: Vec<ArchiveEntry> = block.iter().map(|i| ArchiveEntry::from_path(&i.path, i.name.clone())).collect();
        let readers: Vec<SourceReader<LazySource>> =
            block.iter().map(|i| SourceReader::new(LazySource { path: i.path.clone(), file: None, finished: false, ctx: &cell })).collect();
        let r = sw.push_archive_entries(entries, readers);
        if cell.borrow().was_cancelled {
            bail!("iptal");
        }
        r.map_err(|e| anyhow::Error::new(e).context("7z'ye eklenemedi"))?;
        start = end;
    }
    sw.finish()?.flush()?;
    Ok(())
}

fn tar_put<W: Write>(tb: &mut tar::Builder<W>, item: &Item, ctx: &mut CompressCtx) -> Result<()> {
    if (ctx.cancelled)() {
        ctx.was_cancelled = true;
        bail!("iptal");
    }
    let meta = fs::metadata(&item.path).with_context(|| format!("Okunamadı: {}", item.path.display()))?;
    let mut h = tar::Header::new_gnu();
    h.set_metadata(&meta);
    if item.is_dir {
        h.set_entry_type(tar::EntryType::Directory);
        h.set_size(0);
        tb.append_data(&mut h, format!("{}/", item.name), io::empty())?;
    } else {
        h.set_entry_type(tar::EntryType::Regular);
        h.set_size(item.size);
        let src = feed(item, ctx)?;
        tb.append_data(&mut h, &item.name, BufReader::with_capacity(CHUNK, src))
            .with_context(|| format!("Eklenemedi: {}", item.path.display()))?;
    }
    Ok(())
}

fn write_tar_zst(items: &[Item], file: File, level: u32, ctx: &mut CompressCtx) -> Result<()> {
    let mut enc = zstd::Encoder::new(BufWriter::with_capacity(CHUNK, file), zstd_level(level))?;
    let _ = enc.long_distance_matching(level >= 7);
    // zstd's own worker threads (it compresses jobs of ~a few MB in parallel)
    let _ = enc.multithread(std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 16) as u32);
    let mut tb = tar::Builder::new(enc);
    for item in items {
        tar_put(&mut tb, item, ctx)?;
    }
    let enc = tb.into_inner()?;
    enc.finish()?.flush()?;
    Ok(())
}

fn write_tar(items: &[Item], file: File, ctx: &mut CompressCtx) -> Result<()> {
    let mut tb = tar::Builder::new(BufWriter::with_capacity(CHUNK, file));
    for item in items {
        tar_put(&mut tb, item, ctx)?;
    }
    tb.into_inner()?.flush()?;
    Ok(())
}

fn write_tar_gz(items: &[Item], file: File, level: u32, ctx: &mut CompressCtx) -> Result<()> {
    let enc = pardeflate::ParGz::new(BufWriter::with_capacity(CHUNK, file), level.min(9))?;
    let mut tb = tar::Builder::new(enc);
    for item in items {
        tar_put(&mut tb, item, ctx)?;
    }
    tb.into_inner()?.finish()?.flush()?;
    Ok(())
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    #[test]
    fn skipped_member_checks_cancel_between_chunks() {
        let checks = Cell::new(0);
        let cancel = || {
            checks.set(checks.get() + 1);
            checks.get() >= 3
        };
        let mut reader = io::repeat(0).take(4 * CHUNK as u64);
        let mut progress = |_| {};
        let mut ex = Extractor::new(Path::new("unused"), 0, None, &mut progress, &cancel)
            .only(Only::new(&["selected".into()]));
        let error = ex.file(Path::new("skip"), "skip", &mut reader, None).unwrap_err();
        assert!(error.is::<Cancelled>());
        assert_eq!(reader.limit(), 3 * CHUNK as u64);
    }

    fn ent(path: &str, is_dir: bool) -> ArchiveEntry {
        ArchiveEntry { path: path.into(), size: 1, packed: 0, is_dir, modified_ms: 0, encrypted: false }
    }

    #[test]
    fn smart_extraction_wraps_only_loose_members() {
        // everything under one folder: no wrapper
        let one = [ent("photos/", true), ent("photos/a.jpg", false), ent("photos/sub/b.jpg", false)];
        assert_eq!(single_root(&one).as_deref(), Some("photos"));
        // (no directory entry of its own, back slashes)
        assert_eq!(single_root(&[ent(r"Photos\a.jpg", false), ent(r"photos\b.jpg", false)]).as_deref(), Some("Photos"));
        // loose members, a single file, nothing
        assert_eq!(single_root(&[ent("a.txt", false), ent("b/c.txt", false)]), None);
        assert_eq!(single_root(&[ent("a.txt", false)]), None);
        assert_eq!(single_root(&[]), None);

        let dir = std::env::temp_dir().join(format!("rf-smart-{}", std::process::id()));
        let _ = fs::create_dir_all(&dir);
        let arc = dir.join("stuff.tar.gz");
        assert_eq!(smart_dest(&arc, &dir, &one), (dir.clone(), dir.join("photos")));
        assert_eq!(smart_dest(&arc, &dir, &[ent("a.txt", false)]), (dir.clone(), dir.clone()));
        let loose = [ent("a.txt", false), ent("b.txt", false)];
        assert_eq!(smart_dest(&arc, &dir, &loose), (dir.join("stuff"), dir.join("stuff")));
        // the name is taken: a new one
        fs::create_dir_all(dir.join("stuff")).unwrap();
        assert_eq!(smart_dest(&arc, &dir, &loose).0, dir.join("stuff (2)"));
        let _ = fs::remove_dir_all(&dir);
    }

    use super::*;

    #[test]
    fn device_names_keep_their_data() {
        assert_eq!(windows_safe("NUL"), "NUL_");
        assert_eq!(windows_safe("con.txt"), "con_.txt");
        assert_eq!(windows_safe("COM1.tar.gz"), "COM1_.tar.gz");
        assert_eq!(windows_safe("Console.txt"), "Console.txt");
        assert_eq!(windows_safe("COM10"), "COM10");
        assert_eq!(sanitize("a/AUX/b.txt").unwrap(), Some(PathBuf::from("a/AUX_/b.txt")));
    }
    use std::sync::atomic::{AtomicU32, Ordering};

    static N: AtomicU32 = AtomicU32::new(0);

    /// A fresh folder for a test, under one parent of the tests' own. The trees are not removed by the tests that make them (870
    /// `rf-archive-only-*` and 1730 `rf-archive-src-*` folders had piled up in %TEMP% by 2026-12-02), so the first call of a run
    /// removes those an earlier run left: every folder there older than an hour.
    fn tmp(tag: &str) -> PathBuf {
        static SWEEP: std::sync::Once = std::sync::Once::new();
        let base = std::env::temp_dir().join("rf-archive-tests");
        SWEEP.call_once(|| {
            for e in fs::read_dir(&base).into_iter().flatten().flatten() {
                let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok()).is_some_and(|a| a.as_secs() > 3600);
                if old {
                    let _ = fs::remove_dir_all(e.path());
                }
            }
        });
        let d = base.join(format!("{tag}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    /// root/{a.txt, big.bin, sub/b.txt, sub/deep/c.txt, empty/}
    fn make_tree() -> PathBuf {
        let root = tmp("src").join("proje");
        fs::create_dir_all(root.join("sub/deep")).unwrap();
        fs::create_dir_all(root.join("empty")).unwrap();
        fs::write(root.join("a.txt"), b"merhaba dunya").unwrap();
        fs::write(root.join("sub/b.txt"), b"ikinci").unwrap();
        fs::write(root.join("sub/deep/c.txt"), "çğüşiö unicode içerik").unwrap();
        let big: Vec<u8> = (0..700_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(root.join("big.bin"), big).unwrap();
        root
    }

    fn assert_same(a: &Path, b: &Path) {
        for e in fs::read_dir(a).unwrap() {
            let e = e.unwrap();
            let other = b.join(e.file_name());
            assert!(other.exists(), "eksik: {}", other.display());
            if e.path().is_dir() {
                assert_same(&e.path(), &other);
            } else {
                assert_eq!(fs::read(e.path()).unwrap(), fs::read(&other).unwrap(), "{}", other.display());
            }
        }
    }

    #[test]
    fn extracts_only_the_selected_entries() {
        for (format, name) in [(Format::Zip, "s.zip"), (Format::SevenZ, "s.7z"), (Format::TarZst, "s.tar.zst")] {
            let root = make_tree();
            let out = tmp("only");
            let arch = out.join(name);
            compress(&[root.clone()], &arch, format, 5, &mut |_| {}, &|| false).unwrap();

            // one file (case and separators don't matter)
            let dest = out.join("tek");
            let opts = Options { only: vec![r"Proje\SUB\b.txt".into()], ..Default::default() };
            let st = extract_with(&arch, &dest, &opts, &mut |_| {}, &|| false).unwrap();
            assert_eq!(st.files, 1, "{name}");
            assert_eq!(fs::read(dest.join("proje/sub/b.txt")).unwrap(), b"ikinci");
            assert!(!dest.join("proje/a.txt").exists() && !dest.join("proje/big.bin").exists(), "{name}");

            // a folder brings everything under it, nothing else
            let dest = out.join("klasor");
            let opts = Options { only: vec!["proje/sub".into()], ..Default::default() };
            let st = extract_with(&arch, &dest, &opts, &mut |_| {}, &|| false).unwrap();
            assert_eq!(st.files, 2, "{name}");
            assert_same(&root.join("sub"), &dest.join("proje/sub"));
            assert!(!dest.join("proje/a.txt").exists() && !dest.join("proje/empty").exists(), "{name}");
        }
    }

    fn roundtrip(format: Format, name: &str) {
        let root = make_tree();
        let out = tmp("out");
        let arch = out.join(name);
        let mut last = Progress::default();
        let st = compress(&[root.clone()], &arch, format, 5, &mut |p| last = p, &|| false).unwrap();
        assert_eq!(st.path, arch);
        assert_eq!(st.files, 4);
        assert!(st.dirs >= 4); // proje, sub, deep, empty
        assert!(arch.exists() && !out.join(format!("{name}.part")).exists());
        assert_eq!(last.done_bytes, last.total_bytes);

        let listed = list(&arch).unwrap();
        assert!(listed.iter().any(|e| e.path.trim_end_matches('/') == "proje/sub/deep/c.txt" && !e.is_dir), "{listed:?}");
        let big = listed.iter().find(|e| e.path.ends_with("big.bin")).unwrap();
        assert_eq!(big.size, 700_000);

        let dest = smart_extract_dir(&arch);
        assert_eq!(dest.file_name().unwrap().to_string_lossy(), name.split('.').next().unwrap());
        let mut prog = Vec::new();
        let es = extract(&arch, &dest, &mut |p| prog.push(p), &|| false).unwrap();
        assert_eq!(es.files, 4);
        assert_eq!(es.renamed, 0);
        assert!(!prog.is_empty());
        assert_same(&root, &dest.join("proje"));
        assert!(dest.join("proje/empty").is_dir());

        // mtime survives (seconds precision is enough; zip is 2 s)
        let m1 = fs::metadata(root.join("a.txt")).unwrap().modified().unwrap();
        let m2 = fs::metadata(dest.join("proje/a.txt")).unwrap().modified().unwrap();
        let diff = m1.duration_since(m2).or_else(|e| Ok::<_, ()>(e.duration())).unwrap();
        assert!(diff.as_secs() <= 2, "mtime kaydı: {diff:?}");

        // Second extraction into the same dir auto-renames instead of overwriting.
        let es2 = extract(&arch, &dest, &mut |_| {}, &|| false).unwrap();
        assert_eq!(es2.renamed, 4);
        assert!(dest.join("proje/a (2).txt").exists());
        assert_eq!(fs::read(dest.join("proje/a (2).txt")).unwrap(), b"merhaba dunya");
        assert_eq!(smart_extract_dir(&arch).file_name().unwrap().to_string_lossy(), format!("{} (2)", name.split('.').next().unwrap()));

        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn zip_roundtrip() {
        roundtrip(Format::Zip, "proje.zip");
    }

    #[test]
    fn sevenz_roundtrip() {
        roundtrip(Format::SevenZ, "proje.7z");
    }

    #[test]
    fn tar_zst_roundtrip() {
        roundtrip(Format::TarZst, "proje.tar.zst");
    }

    #[test]
    fn tar_and_tar_gz_roundtrip() {
        roundtrip(Format::Tar, "proje.tar");
        roundtrip(Format::TarGz, "proje.tar.gz");
    }

    /// An archive cut into parts reads back like the whole one; one that fits stays one file.
    #[test]
    fn split_volumes_roundtrip() {
        for (format, name) in [(Format::Zip, "proje.zip"), (Format::SevenZ, "proje.7z")] {
            let root = make_tree();
            let out = tmp("split");
            // (the name is taken by a part of an older set: a new name is used)
            fs::write(out.join(format!("{name}.001")), b"x").unwrap();
            let opts = CompressOptions { volume_size: Some(100_000), dict_size: Some(1 << 20), ..Default::default() };
            let st = compress_with(&[root.clone()], &out.join(name), format, 0, &opts, &mut |_| {}, &|| false).unwrap();
            let first = st.path.clone();
            let fname = first.file_name().unwrap().to_string_lossy().into_owned();
            assert!(fname.starts_with("proje (2).") && fname.ends_with(".001"), "{fname}");
            let parts: Vec<_> = fs::read_dir(&out).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("proje (2).")).collect();
            assert!(parts.len() >= 7, "{} parts", parts.len());
            assert!(parts.iter().all(|e| e.metadata().unwrap().len() <= 100_000));
            assert_eq!(parts.iter().map(|e| e.metadata().unwrap().len()).sum::<u64>(), st.archive_bytes);
            let dest = out.join("back");
            let es = extract(&first, &dest, &mut |_| {}, &|| false).unwrap();
            assert_eq!(es.files, 4);
            assert_same(&root, &dest.join("proje"));

            let big = CompressOptions { volume_size: Some(1 << 30), ..Default::default() };
            let st = compress_with(&[root.clone()], &out.join("tek.zip"), Format::Zip, 5, &big, &mut |_| {}, &|| false).unwrap();
            assert_eq!(st.path, out.join("tek.zip"));
            let _ = fs::remove_dir_all(&out);
            let _ = fs::remove_dir_all(&root);
        }
    }

    #[test]
    fn tar_checks_cancel_while_skipping_an_unselected_member() {
        let out = tmp("tar-skip-cancel");
        let arch = out.join("skip.tar");
        let mut tb = tar::Builder::new(File::create(&arch).unwrap());
        let mut h = tar::Header::new_gnu();
        let size = 4 * CHUNK as u64;
        h.set_size(size);
        h.set_mode(0o644);
        tb.append_data(&mut h, "skip.bin", io::repeat(0).take(size)).unwrap();
        tb.finish().unwrap();
        drop(tb);
        let dest = out.join("selected");
        let opts = Options { only: vec!["other.bin".into()], ..Default::default() };
        let checks = Cell::new(0);
        let result = extract_with(&arch, &dest, &opts, &mut |_| {}, &|| {
            checks.set(checks.get() + 1);
            checks.get() >= 3
        });
        assert!(!dest.join("skip.bin").exists());
        fs::remove_dir_all(out).unwrap();
        assert!(result.unwrap_err().is::<Cancelled>());
    }

    #[test]
    fn tar_limit_counts_pooled_and_direct_members_in_either_order() {
        let out = tmp("tar-budget");
        let large = parwrite::SMALL + 1;
        for (i, sizes) in [[3, 5], [3, large], [large, 3]].into_iter().enumerate() {
            let arch = out.join(format!("{i}.tar"));
            let mut tb = tar::Builder::new(File::create(&arch).unwrap());
            for (name, size) in ["a.bin", "b.bin"].into_iter().zip(sizes) {
                let mut h = tar::Header::new_gnu();
                h.set_size(size);
                h.set_mode(0o644);
                tb.append_data(&mut h, name, std::io::Read::take(std::io::repeat(0), size)).unwrap();
            }
            tb.finish().unwrap();
            drop(tb);
            let total = sizes[0] + sizes[1];
            let dest = out.join(format!("capped-{i}"));
            let opts = Options { max_bytes: Some(total - 1), ..Default::default() };
            let err = extract_with(&arch, &dest, &opts, &mut |_| {}, &|| false).unwrap_err();
            assert!(format!("{err:#}").contains(&too_big().to_string()), "{sizes:?}: {err:#}");
            assert!(!dest.join("b.bin").exists(), "no partial last member for {sizes:?}");
            let selected = out.join(format!("selected-{i}"));
            let opts = Options { only: vec!["b.bin".into()], max_bytes: Some(sizes[1]), ..Default::default() };
            let stats = extract_with(&arch, &selected, &opts, &mut |_| {}, &|| false).unwrap();
            assert_eq!((stats.files, stats.bytes), (1, sizes[1]));
            assert!(!selected.join("a.bin").exists());
            for cap in [Some(total), None] {
                let dest = out.join(format!("ok-{i}-{}", cap.is_some()));
                let opts = Options { max_bytes: cap, ..Default::default() };
                let stats = extract_with(&arch, &dest, &opts, &mut |_| {}, &|| false).unwrap();
                assert_eq!((stats.files, stats.bytes), (2, total));
                assert_eq!(fs::metadata(dest.join("b.bin")).unwrap().len(), sizes[1]);
            }
        }
        fs::remove_dir_all(out).unwrap();
    }

    /// A member that writes more than the extraction may (a private security report: a small archive decoding to gigabytes for the
    /// preview) stops it, and leaves no half file; the same archive extracts without a limit.
    #[test]
    fn a_limit_on_the_bytes_written_stops_the_extraction() {
        let out = tmp("bomb");
        let arch = out.join("bomb.zip");
        {
            let mut zw = zip::ZipWriter::new(File::create(&arch).unwrap());
            let o = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
            zw.start_file("big.bin", o).unwrap();
            zw.write_all(&vec![0u8; 4 << 20]).unwrap();
            zw.finish().unwrap();
        }
        let dest = out.join("capped");
        let opts = Options { max_bytes: Some(1 << 20), ..Default::default() };
        let err = extract_with(&arch, &dest, &opts, &mut |_| {}, &|| false).unwrap_err();
        assert!(format!("{err:#}").contains("büyük"), "{err:#}");
        assert!(!dest.join("big.bin").exists(), "no half file");
        let free = out.join("free");
        extract_with(&arch, &free, &Options::default(), &mut |_| {}, &|| false).unwrap();
        assert_eq!(fs::metadata(free.join("big.bin")).unwrap().len(), 4 << 20);
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn extraction_rejects_existing_linked_directories() {
        let out = tmp("linked-directory");
        let dest = out.join("dest");
        let other = out.join("other");
        fs::create_dir_all(dest.join("nested")).unwrap();
        fs::create_dir(&other).unwrap();
        let link = dest.join("nested/sub");
        #[cfg(windows)]
        {
            let status = std::process::Command::new("cmd.exe")
                .args(["/D", "/C", "mklink", "/J", "dest\\nested\\sub", "other"])
                .current_dir(&out).output().unwrap().status;
            assert!(status.success());
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(&other, &link).unwrap();
        assert_eq!(fs::canonicalize(&link).unwrap(), fs::canonicalize(&other).unwrap());
        assert!(extraction_target(&dest, Path::new("nested/sub"), true).is_err());
        assert!(extraction_target(&dest, Path::new("nested"), true).is_ok());
        let directories = out.join("directories.tar");
        let mut dirs = tar::Builder::new(File::create_new(&directories).unwrap());
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(tar::EntryType::Directory);
        header.set_size(0);
        header.set_mode(0o755);
        dirs.append_data(&mut header, "nested/sub/", io::empty()).unwrap();
        drop(dirs.into_inner().unwrap());
        let zip = out.join("sample.zip");
        let mut zw = zip::ZipWriter::new(File::create_new(&zip).unwrap());
        zw.start_file("nested/sub/a.txt", zip::write::SimpleFileOptions::default()).unwrap();
        zw.write_all(b"test").unwrap();
        drop(zw.finish().unwrap());
        let tar = out.join("sample.tar");
        let mut tb = tar::Builder::new(File::create_new(&tar).unwrap());
        let mut h = tar::Header::new_gnu();
        h.set_size(4);
        h.set_mode(0o644);
        tb.append_data(&mut h, "nested/sub/b.txt", &b"test"[..]).unwrap();
        drop(tb.into_inner().unwrap());
        for arch in [zip, tar, directories] {
            let result = extract(&arch, &dest, &mut |_| {}, &|| false);
            assert_eq!(fs::read_dir(&other).unwrap().count(), 0, "linked folder changed: {arch:?}");
            assert!(result.is_err(), "{arch:?}");
        }
        // so do a solid 7z's small members (written by the pool)
        let sz = solid_7z(&out, &[("nested/sub/s.txt".into(), b"7z1".to_vec()), ("nested/sub/t.txt".into(), b"7z2".to_vec())]);
        let result = extract(&sz, &dest, &mut |_| {}, &|| false);
        assert_eq!(fs::read_dir(&other).unwrap().count(), 0, "linked folder changed (7z)");
        assert!(result.is_err(), "7z wrote through the link");
        #[cfg(windows)]
        fs::remove_dir(&link).unwrap();
        #[cfg(unix)]
        fs::remove_file(&link).unwrap();
        fs::remove_dir_all(out).unwrap();
    }

    #[test]
    fn zip_slip_rejected() {
        let out = tmp("slip");
        let arch = out.join("kotu.zip");
        {
            let mut zw = zip::ZipWriter::new(File::create(&arch).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            zw.start_file("iyi.txt", o).unwrap();
            zw.write_all(b"ok").unwrap();
            zw.start_file("../evil.txt", o).unwrap();
            zw.write_all(b"pwn").unwrap();
            zw.finish().unwrap();
        }
        let dest = out.join("hedef");
        let err = extract(&arch, &dest, &mut |_| {}, &|| false).unwrap_err();
        assert!(err.to_string().contains("Güvensiz"), "{err}");
        assert!(!out.join("evil.txt").exists());
        assert!(!dest.join("iyi.txt").exists(), "doğrulama yazmadan önce yapılmalı");
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn sanitize_cases() {
        assert!(sanitize("../x").is_err());
        assert!(sanitize("a/../../x").is_err());
        assert!(sanitize("/etc/passwd").is_err());
        assert!(sanitize("C:/Windows/x").is_err());
        assert!(sanitize("a\\..\\b").is_err());
        assert!(sanitize(".. /x").is_err());
        assert!(sanitize("file.txt:stream").is_err());
        assert_eq!(sanitize("./a//b/").unwrap().unwrap(), PathBuf::from("a").join("b"));
        assert_eq!(sanitize("./").unwrap(), None);
    }

    #[test]
    fn archive_creation_preserves_occupied_parts_and_volumes() {
        let out = tmp("part-collision");
        let source = out.join("input.txt");
        fs::write(&source, b"input").unwrap();
        let arch = out.join("a.zip");
        let part = out.join("a.zip.part");
        fs::write(&part, b"other job").unwrap();
        let make = || compress(std::slice::from_ref(&source), &arch, Format::Zip, 1, &mut |_| {}, &|| false);
        assert_eq!(make().unwrap().path, out.join("a (2).zip"));
        assert_eq!(fs::read(&part).unwrap(), b"other job");
        assert!(!arch.exists());
        fs::remove_file(&part).unwrap();
        make().unwrap();
        let original = fs::read(&arch).unwrap();
        fs::write(&part, b"other job").unwrap();
        assert!(delete(&arch, &["input.txt".into()], &Options::default(), &mut |_| {}, &|| false).is_err());
        assert_eq!(fs::read(&part).unwrap(), b"other job");
        assert_eq!(fs::read(&arch).unwrap(), original);
        let volume = out.join("a.zip.002");
        fs::write(&volume, b"unrelated").unwrap();
        assert!(split_into_volumes(&part, &arch, 4, &|| false).is_err());
        assert_eq!(fs::read(&volume).unwrap(), b"unrelated");
        assert!(!out.join("a.zip.001").exists());
        fs::remove_dir_all(out).unwrap();
    }

    #[test]
    fn archive_creation_excludes_its_own_reservation() {
        let out = tmp("inside-source");
        fs::write(out.join("source"), b"input").unwrap();
        let dest = out.join("inside.zip");
        let stats = compress(std::slice::from_ref(&out), &dest, Format::Zip, 1, &mut |_| {}, &|| false).unwrap();
        assert_eq!(stats.files, 1);
        assert!(!list(&dest).unwrap().iter().any(|e| e.path.ends_with(".part")));
        fs::remove_dir_all(out).unwrap();
    }

    #[test]
    fn archive_creation_reserves_the_part_until_publication() {
        let out = tmp("concurrent-archive");
        let source = out.join("данные.txt");
        fs::write(&source, b"source").unwrap();
        let dest = out.join("a.tar");
        let (ready, wait) = std::sync::mpsc::sync_channel(1);
        let (resume, next) = std::sync::mpsc::sync_channel(1);
        let result = std::thread::scope(|s| {
            let first = s.spawn(|| {
                let mut paused = false;
                let mut progress = move |_| {
                    if !paused {
                        paused = true;
                        ready.send(()).unwrap();
                        next.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
                    }
                };
                compress(std::slice::from_ref(&source), &dest, Format::Tar, 0, &mut progress, &|| false)
            });
            wait.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            let second = compress(std::slice::from_ref(&source), &dest, Format::Tar, 0, &mut |_| {}, &|| false);
            resume.send(()).unwrap();
            assert_eq!(second.unwrap().path, out.join("a (2).tar"));
            first.join().unwrap().unwrap()
        });
        assert_eq!(result.path, dest);
        let extracted = out.join("readback");
        extract(&dest, &extracted, &mut |_| {}, &|| false).unwrap();
        assert_eq!(fs::read(extracted.join("данные.txt")).unwrap(), b"source");
        fs::remove_dir_all(out).unwrap();
    }

    #[test]
    fn archive_creation_in_a_long_unicode_directory() {
        let out = tmp("long-archive");
        let source = out.join("source");
        fs::write(&source, b"test").unwrap();
        let dir = (0..6).fold(out.clone(), |d, _| d.join("資料".repeat(24)));
        let dest = dir.join("архив.zip");
        compress(&[source], &dest, Format::Zip, 1, &mut |_| {}, &|| false).unwrap();
        assert_eq!(list(&dest).unwrap().len(), 1);
        fs::remove_dir_all(out).unwrap();
    }

    #[test]
    fn archive_creation_never_replaces_a_late_destination() {
        let out = tmp("late-destination");
        let source = out.join("source");
        fs::write(&source, b"data").unwrap();
        let dest = out.join("archive.tar");
        let mut appeared = false;
        let result = compress(&[source], &dest, Format::Tar, 0, &mut |_| {
            if !appeared {
                fs::write(&dest, b"concurrent").unwrap();
                appeared = true;
            }
        }, &|| false);
        assert!(appeared && result.is_err());
        assert_eq!(fs::read(&dest).unwrap(), b"concurrent");
        assert!(!out.join("archive.tar.part").exists());
        fs::remove_dir_all(out).unwrap();
    }

    #[test]
    fn cancel_cleans_up() {
        let root = make_tree();
        let out = tmp("cancel");
        let arch = out.join("x.zip");
        let err = compress(&[root.clone()], &arch, Format::Zip, 5, &mut |_| {}, &|| true).unwrap_err();
        assert!(err.downcast_ref::<Cancelled>().is_some());
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&out);
    }

    // ---------------------------------------------------------- SF-025: limited independent archives

    #[test]
    fn sf025_exact_aes_and_one_byte_short() {
        let out = tmp("sf025-aes-edge");
        let src = out.join("данные🦀.bin");
        let opts = CompressOptions { password: Some("test".into()), ..Default::default() };
        for level in [0, 5] {
            for bytes in [vec![], noise(130000, 42)] {
                fs::write(&src, &bytes).unwrap();
                let run = |max_bytes| compress_zip_parts(std::slice::from_ref(&src), &out.join("aes.zip"), level, &opts,
                    SplitLimits { max_files: Some(1), max_bytes }, &mut |_| {}, &|| false);
                let exact = fs::metadata(&run(None).unwrap()[0].path).unwrap().len();
                let part = run(Some(exact)).unwrap();
                assert_eq!(fs::metadata(&part[0].path).unwrap().len(), exact);
                assert!(run(Some(exact - 1)).unwrap_err().to_string().contains("данные"));
                let back = tmp("sf025-aes-back");
                extract_with(&part[0].path, &back, &Options { password: opts.password.clone(), ..Default::default() }, &mut |_| {}, &|| false).unwrap();
                assert_eq!(fs::read(back.join(src.file_name().unwrap())).unwrap(), bytes);
            }
        }
    }

    #[test]
    #[ignore = "reads a 4 GiB synthetic file twice; run with --release"]
    fn sf025_zip64_aes_exact_large_member() {
        let out = tmp("sf025-aes64");
        let src = out.join("zeros.bin");
        let len = (1u64 << 32) + 1;
        File::create_new(&src).unwrap().set_len(len).unwrap();
        let opts = CompressOptions { password: Some("test".into()), ..Default::default() };
        let run = |max_bytes| compress_zip_parts(std::slice::from_ref(&src), &out.join("aes.zip"), 5, &opts,
            SplitLimits { max_files: Some(1), max_bytes }, &mut |_| {}, &|| false).unwrap().remove(0);
        let exact = run(None).archive_bytes;
        let part = run(Some(exact));
        assert_eq!(part.archive_bytes, exact);
        {
            let mut reader = zip::ZipArchive::new(File::open(&part.path).unwrap()).unwrap();
            let mut file = reader.by_index_decrypt(0, b"test").unwrap();
            assert_eq!(file.size(), len);
            let mut buf = vec![0u8; 1 << 20];
            let mut total = 0u64;
            loop {
                let n = file.read(&mut buf).unwrap();
                if n == 0 { break; }
                assert!(buf[..n].iter().all(|&b| b == 0));
                total += n as u64;
            }
            assert_eq!(total, len);
        }
        eprintln!("AES ZIP64: {len} -> {exact}");
        fs::remove_dir_all(out).unwrap();
    }

    #[test]
    fn sf025_only_empty_directories_can_span_archives() {
        let out = tmp("sf025-dirs");
        let src = out.join("root");
        for i in 0..15 {
            fs::create_dir_all(src.join(format!("空{i}"))).unwrap();
        }
        for password in [None, Some("test".into())] {
            let opts = CompressOptions { password, ..Default::default() };
            let parts = compress_zip_parts(std::slice::from_ref(&src), &out.join("dirs.zip"), 1, &opts,
                SplitLimits { max_files: None, max_bytes: Some(450) }, &mut |_| {}, &|| false).unwrap();
            assert!(parts.len() > 1);
            let mut leaves = HashSet::new();
            for p in parts {
                assert_eq!(p.files, 0);
                assert!(fs::metadata(&p.path).unwrap().len() <= 450);
                let entries = list(&p.path).unwrap();
                assert!(entries.iter().any(|e| e.path == "root"));
                for e in entries {
                    if e.path != "root" {
                        assert!(leaves.insert(e.path));
                    }
                }
            }
            assert_eq!(leaves.len(), 15);
        }
    }

    #[test]
    fn sf025_overlap_and_long_path() {
        let out = tmp("sf025-overlap");
        let src = out.join("root");
        let deep = src.join("long-directory/".repeat(20));
        fs::create_dir_all(&deep).unwrap();
        let file = deep.join("данные.txt");
        fs::write(&file, "✓").unwrap();
        let parts = compress_zip_parts(&[file, src.clone(), src.clone()], &deep.join("out.zip"), 1, &Default::default(),
            SplitLimits { max_files: Some(1), max_bytes: None }, &mut |_| {}, &|| false).unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(assert_part_matches(&parts[0].path, &src, "sf025-long-back").len(), 1);
    }

    #[test]
    fn sf025_stream_change_and_late_conflict_leave_no_temp() {
        for password in [None, Some(String::from("test"))] {
            for change in [false, true] {
                let out = tmp("sf025-change");
                let src = out.join("input");
                let dest = out.join("run-1.zip");
                fs::write(&src, noise(2 << 20, 7)).unwrap();
                let mut triggered = false;
                let result = compress_zip_parts(std::slice::from_ref(&src), &out.join("run.zip"), 0,
                    &CompressOptions { password: password.clone(), ..Default::default() },
                    SplitLimits { max_files: Some(1), max_bytes: Some(3 << 20) },
                    &mut |_| {
                        if !triggered {
                            triggered = true;
                            if change {
                                File::options().append(true).open(&src).unwrap().write_all(b"!").unwrap();
                            } else {
                                fs::write(&dest, b"concurrent").unwrap();
                            }
                        }
                    }, &|| false);
                assert!(triggered && result.is_err());
                if change {
                    assert!(!dest.exists());
                } else {
                    assert_eq!(fs::read(&dest).unwrap(), b"concurrent");
                }
                assert!(!out.join("run-1.zip.part").exists());
            }
        }
    }

    #[test]
    fn sf025_concurrent_reservations() {
        let out = tmp("sf025-concurrent");
        let src = out.join("input.zip");
        fs::write(&src, b"selected").unwrap();
        let run = || compress_zip_parts(std::slice::from_ref(&src), &src, 1, &Default::default(),
            SplitLimits { max_files: Some(1), max_bytes: None }, &mut |_| {}, &|| false).unwrap().remove(0).path;
        std::thread::scope(|s| {
            let a = s.spawn(run);
            let b = run();
            let a = a.join().unwrap();
            assert_ne!(a, b);
            for p in [a, b] {
                assert_eq!(list(&p).unwrap()[0].path, "input.zip");
            }
        });
        assert_eq!(fs::read(src).unwrap(), b"selected");
    }

    #[test]
    fn sf025_cancel_during_second_part_keeps_first_readable() {
        let src = tmp("sf025-midstream").join("input");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("a"), b"keep").unwrap();
        fs::write(src.join("b"), noise(3 << 20, 7)).unwrap();
        for password in [None, Some(String::from("test"))] {
            let out = tmp("sf025-stop");
            let stop = std::cell::Cell::new(false);
            let result = compress_zip_parts(std::slice::from_ref(&src), &out.join("run.zip"), 1,
                &CompressOptions { password: password.clone(), ..Default::default() },
                SplitLimits { max_files: Some(1), max_bytes: Some(4 << 20) },
                &mut |p| {
                    if p.current == "input/b" && p.done_bytes < p.total_bytes {
                        assert!(out.join("run-1.zip").exists());
                        stop.set(true);
                    }
                }, &|| stop.get());
            assert!(stop.get() && result.unwrap_err().is::<Cancelled>());
            assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
            let back = tmp("sf025-stop-back");
            extract_with(&out.join("run-1.zip"), &back, &Options { password, ..Default::default() }, &mut |_| {}, &|| false).unwrap();
            assert_eq!(fs::read(back.join("input/a")).unwrap(), b"keep");
        }
    }

    #[test]
    #[cfg(windows)]
    fn sf025_skips_junction_and_reports_locked_input() {
        use std::os::windows::fs::OpenOptionsExt;
        let out = tmp("sf025-link");
        let src = out.join("input");
        fs::create_dir(&src).unwrap();
        let file = src.join("locked.txt");
        fs::write(&file, b"keep").unwrap();
        let link = std::process::Command::new("cmd.exe").current_dir(&out)
            .args(["/D", "/C", "mklink", "/J", "input\\loop", "input"]).output().unwrap();
        assert!(link.status.success());
        let run = || compress_zip_parts(std::slice::from_ref(&src), &out.join("run.zip"), 1, &Default::default(),
            SplitLimits { max_files: Some(1), max_bytes: None }, &mut |_| {}, &|| false);
        let lock = File::options().read(true).share_mode(0).open(&file).unwrap();
        assert!(format!("{:#}", run().unwrap_err()).contains("locked.txt"));
        assert_eq!(fs::read_dir(&out).unwrap().count(), 1);
        drop(lock);
        let parts = run().unwrap();
        assert_eq!((parts.len(), parts[0].files, parts[0].dirs), (1, 1, 1));
        fs::remove_dir(src.join("loop")).unwrap();
    }

    #[test]
    fn sf025_cancel_at_last_progress() {
        let root = many_files("sf025-last", 1);
        for password in [None, Some("test".into())] {
            let out = tmp("sf025-last-out");
            let stop = std::cell::Cell::new(false);
            let result = compress_zip_parts(std::slice::from_ref(&root), &out.join("cancel.zip"), 1,
                &CompressOptions { password, ..Default::default() }, SplitLimits { max_files: Some(1), max_bytes: None },
                &mut |p| stop.set(p.done_bytes == p.total_bytes), &|| stop.get());
            assert!(result.unwrap_err().is::<Cancelled>());
            assert_eq!(fs::read_dir(out).unwrap().count(), 0);
        }
    }

    /// Extracts a part and checks every file in it against the source tree; returns its archive
    /// names (sorted) so a caller can prove every item went to exactly one archive.
    fn assert_part_matches(part: &Path, root: &Path, tag: &str) -> Vec<String> {
        fn sha(path: &Path) -> [u8; 32] {
            use sha2::{Digest, Sha256};
            Sha256::digest(fs::read(path).unwrap()).into()
        }
        let out = tmp(tag).join("cikti");
        extract(part, &out, &mut |_| {}, &|| false).unwrap();
        let base = root.parent().unwrap();
        let mut names = Vec::new();
        fn walk(dir: &Path, out: &Path, base: &Path, names: &mut Vec<String>) {
            let mut children: Vec<_> = fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
            children.sort();
            for p in children {
                if p.is_dir() {
                    walk(&p, out, base, names);
                    continue;
                }
                let rel = p.strip_prefix(out).unwrap();
                let src = base.join(rel);
                // the same bytes: an identical SHA-256, and the size the source has
                assert_eq!(sha(&p), sha(&src), "{}", rel.display());
                names.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
        walk(&out, &out, base, &mut names);
        names.sort();
        names
    }

    /// Bytes Deflate cannot make smaller: the high bits of a full-period linear generator.
    fn noise(len: usize, seed: u64) -> Vec<u8> {
        let mut s = seed | 1;
        (0..len)
            .map(|_| {
                s = s.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
                (s >> 33) as u8
            })
            .collect()
    }

    /// `n` files of a few bytes each, half of them in a subfolder.
    fn many_files(tag: &str, n: usize) -> PathBuf {
        let root = tmp(tag).join("proje");
        fs::create_dir_all(root.join("alt")).unwrap();
        for i in 0..n {
            let dir = if i % 2 == 0 { root.clone() } else { root.join("alt") };
            fs::write(dir.join(format!("f{i:05}.txt")), format!("içerik {i}\n")).unwrap();
        }
        root
    }

    #[test]
    fn limited_archives_split_by_file_count() {
        let root = many_files("sf025-count", 10);
        let out = tmp("sf025-count-out");
        let dest = out.join("arsiv.zip");
        let limits = SplitLimits { max_files: Some(3), max_bytes: None };
        let parts = compress_zip_parts(&[root.clone()], &dest, 1, &CompressOptions::default(), limits, &mut |_| {}, &|| false).unwrap();
        assert_eq!(parts.iter().map(|p| p.files).collect::<Vec<_>>(), vec![3, 3, 3, 1]);
        assert_eq!(parts.len(), 4);
        let mut seen = Vec::new();
        for (i, p) in parts.iter().enumerate() {
            assert_eq!(p.path, out.join(format!("arsiv-{}.zip", i + 1)));
            assert!(p.archive_bytes > 0);
            // every archive opens on its own and keeps the folders above its files
            let listed = list(&p.path).unwrap();
            assert!(listed.iter().any(|e| e.path == "proje" && e.is_dir), "{:?}", listed);
            seen.extend(assert_part_matches(&p.path, &root, &format!("sf025-count-x{i}")));
        }
        seen.sort();
        let mut want: Vec<String> = (0..10)
            .map(|i| {
                let dir = if i % 2 == 0 { "proje" } else { "proje/alt" };
                format!("{dir}/f{i:05}.txt")
            })
            .collect();
        want.sort();
        assert_eq!(seen, want, "every file exactly once");
        assert_eq!(fs::read_dir(&out).unwrap().filter(|e| e.as_ref().unwrap().path().extension().is_some_and(|x| x == "part")).count(), 0);
    }

    #[test]
    fn limited_archives_never_pass_the_finished_size() {
        let root = tmp("sf025-size").join("proje");
        fs::create_dir_all(root.join("alt/derin")).unwrap();
        // compressible and incompressible data, so the boundary is not simply "one file per part"
        let text = "satır satır tekrar eden metin\n".repeat(400);
        for i in 0..6 {
            fs::write(root.join(format!("metin{i}.txt")), &text).unwrap();
            let noise = noise(40_000, i as u64 + 1);
            fs::write(root.join("alt").join(format!("gurultu{i}.bin")), noise).unwrap();
            fs::write(root.join("alt/derin").join(format!("k{i}.txt")), format!("kısa {i}")).unwrap();
        }
        let out = tmp("sf025-size-out");
        let dest = out.join("sinirli.zip");
        let limit = 120_000;
        let limits = SplitLimits { max_files: None, max_bytes: Some(limit) };
        let parts = compress_zip_parts(&[root.clone()], &dest, 1, &CompressOptions::default(), limits, &mut |_| {}, &|| false).unwrap();
        assert!(parts.len() > 1, "the limit must have split the run");
        let mut seen = Vec::new();
        for (i, p) in parts.iter().enumerate() {
            let real = fs::metadata(&p.path).unwrap().len();
            assert!(real <= limit, "part {} is {real} bytes, limit {limit}", p.path.display());
            assert_eq!(real, p.archive_bytes);
            seen.extend(assert_part_matches(&p.path, &root, &format!("sf025-size-x{i}")));
        }
        seen.sort();
        let mut want: Vec<String> = Vec::new();
        for i in 0..6 {
            want.push(format!("proje/metin{i}.txt"));
            want.push(format!("proje/alt/gurultu{i}.bin"));
            want.push(format!("proje/alt/derin/k{i}.txt"));
        }
        want.sort();
        assert_eq!(seen, want);
    }

    #[test]
    fn a_size_limit_equal_to_the_archive_holds_it_in_one_archive() {
        let root = make_tree();
        let out = tmp("sf025-exact");
        let single = compress(std::slice::from_ref(&root), &out.join("tek.zip"), Format::Zip, 1, &mut |_| {}, &|| false).unwrap();
        let size = single.archive_bytes;
        let limits = SplitLimits { max_files: None, max_bytes: Some(size) };
        let parts = compress_zip_parts(std::slice::from_ref(&root), &out.join("sinir.zip"), 1, &CompressOptions::default(), limits, &mut |_| {}, &|| false).unwrap();
        assert_eq!(parts.len(), 1, "the whole selection fits exactly");
        assert_eq!(parts[0].archive_bytes, size, "the predicted size is the real one");
        let limits = SplitLimits { max_files: None, max_bytes: Some(size - 1) };
        let parts = compress_zip_parts(std::slice::from_ref(&root), &out.join("bir-eksik.zip"), 1, &CompressOptions::default(), limits, &mut |_| {}, &|| false).unwrap();
        assert_eq!(parts.len(), 2, "one byte less needs a second archive");
        assert!(parts.iter().all(|p| p.archive_bytes <= size - 1));
        let mut seen = Vec::new();
        for (i, p) in parts.iter().enumerate() {
            seen.extend(assert_part_matches(&p.path, &root, &format!("sf025-exact-x{i}")));
        }
        seen.sort();
        let want: Vec<String> = ["proje/a.txt", "proje/big.bin", "proje/sub/b.txt", "proje/sub/deep/c.txt"].iter().map(|s| s.to_string()).collect();
        assert_eq!(seen, want, "every file once");
        let _ = fs::remove_dir_all(root.parent().unwrap());
    }

    #[test]
    fn a_file_that_cannot_fit_names_itself() {
        let out = tmp("sf025-too-big");
        let root = out.join("proje");
        fs::create_dir_all(&root).unwrap();
        let noise = noise(200_000, 7);
        fs::write(root.join("buyuk.bin"), noise).unwrap();
        fs::write(root.join("kucuk.txt"), b"kucuk").unwrap();
        let dest = out.join("arsiv.zip");
        let limits = SplitLimits { max_files: None, max_bytes: Some(4096) };
        let err = compress_zip_parts(std::slice::from_ref(&root), &dest, 1, &CompressOptions::default(), limits, &mut |_| {}, &|| false).unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("buyuk.bin"), "the message names the file: {text}");
        let leftovers: Vec<_> = fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert!(leftovers.iter().all(|n| n != "arsiv-1.zip" && n != "arsiv.zip"), "{leftovers:?}");
        fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    fn file_count_and_size_limits_work_together() {
        let root = many_files("sf025-both", 9);
        let out = tmp("sf025-both-out");
        let dest = out.join("iki.zip");
        // two files per archive, and enough room for both
        let limits = SplitLimits { max_files: Some(2), max_bytes: Some(10 << 20) };
        let parts = compress_zip_parts(&[root.clone()], &dest, 1, &CompressOptions::default(), limits, &mut |_| {}, &|| false).unwrap();
        assert_eq!(parts.iter().map(|p| p.files).collect::<Vec<_>>(), vec![2, 2, 2, 2, 1]);
        // a size limit that bites first keeps the count below the limit
        let limits = SplitLimits { max_files: Some(9), max_bytes: Some(600) };
        let parts = compress_zip_parts(&[root.clone()], &out.join("uc.zip"), 1, &CompressOptions::default(), limits, &mut |_| {}, &|| false).unwrap();
        assert!(parts.len() > 1);
        assert!(parts.iter().all(|p| p.files <= 9 && p.archive_bytes <= 600));
        let _ = fs::remove_dir_all(root.parent().unwrap());
        fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    fn empty_folders_are_kept_and_every_archive_carries_its_folders() {
        let root = make_tree();
        let out = tmp("sf025-folders");
        let dest = out.join("klasor.zip");
        let limits = SplitLimits { max_files: Some(1), max_bytes: None };
        let parts = compress_zip_parts(std::slice::from_ref(&root), &dest, 1, &CompressOptions::default(), limits, &mut |_| {}, &|| false).unwrap();
        assert_eq!(parts.len(), 4, "four files, one each");
        let mut empty_seen = 0;
        let mut deep_ok = false;
        for p in &parts {
            let listed = list(&p.path).unwrap();
            assert!(listed.iter().any(|e| e.path == "proje" && e.is_dir), "{:?}", p.path);
            empty_seen += listed.iter().filter(|e| e.path == "proje/empty" && e.is_dir).count();
            if listed.iter().any(|e| e.path == "proje/sub/deep/c.txt") {
                for dir in ["proje/sub", "proje/sub/deep"] {
                    assert!(listed.iter().any(|e| e.path == dir && e.is_dir), "{dir} missing in {}", p.path.display());
                }
                deep_ok = true;
            }
        }
        assert_eq!(empty_seen, 1, "the empty folder belongs to exactly one archive");
        assert!(deep_ok);
        let _ = fs::remove_dir_all(root.parent().unwrap());
        fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    fn a_folder_that_no_longer_fits_starts_the_next_archive() {
        let root = tmp("sf025-late-dir").join("proje");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("a.bin"), noise(50_000, 7)).unwrap();
        let out = tmp("sf025-late-dir-out");
        // the size of the archive holding only the folder and the file
        let first = out.join("once.zip");
        let parts = compress_zip_parts(std::slice::from_ref(&root), &first, 1, &CompressOptions::default(), SplitLimits { max_files: None, max_bytes: Some(1 << 20) }, &mut |_| {}, &|| false).unwrap();
        assert_eq!(parts.len(), 1);
        let one = parts[0].archive_bytes;
        // an empty folder that sorts after the file: at exactly `one` bytes it has no room left
        fs::create_dir_all(root.join("zzz")).unwrap();
        let dest = out.join("gec.zip");
        let limits = SplitLimits { max_files: None, max_bytes: Some(one) };
        let parts = compress_zip_parts(&[root.clone()], &dest, 1, &CompressOptions::default(), limits, &mut |_| {}, &|| false).unwrap();
        assert_eq!(parts.len(), 2, "the folder starts the next archive instead of failing the run");
        assert!(parts.iter().all(|p| p.archive_bytes <= one), "{:?}", parts);
        let listed = list(&parts[1].path).unwrap();
        assert!(listed.iter().any(|e| e.path == "proje/zzz" && e.is_dir), "{listed:?}");
        assert!(listed.iter().any(|e| e.path == "proje" && e.is_dir), "the folder above it too");
        assert!(assert_part_matches(&parts[0].path, &root, "sf025-late-dir-x0").contains(&"proje/a.bin".to_string()));
        let _ = fs::remove_dir_all(root.parent().unwrap());
        fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    fn two_sources_with_the_same_name_stay_apart() {
        let out = tmp("sf025-names");
        let (a, b) = (out.join("a"), out.join("b"));
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        fs::write(a.join("aynı ad.txt"), "birinci").unwrap();
        fs::write(b.join("aynı ad.txt"), "ikinci").unwrap();
        let dest = out.join("adlar.zip");
        let limits = SplitLimits { max_files: Some(1), max_bytes: None };
        let parts = compress_zip_parts(&[a.join("aynı ad.txt"), b.join("aynı ad.txt")], &dest, 1, &CompressOptions::default(), limits, &mut |_| {}, &|| false).unwrap();
        assert_eq!(parts.len(), 2);
        let mut names: Vec<String> = parts.iter().flat_map(|p| list(&p.path).unwrap().into_iter().map(|e| e.path)).collect();
        names.sort();
        assert_eq!(names, vec!["aynı ad (2).txt".to_string(), "aynı ad.txt".to_string()]);
        fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    fn cancel_leaves_only_complete_archives() {
        let root = many_files("sf025-cancel", 8);
        let out = tmp("sf025-cancel-out");
        let dest = out.join("iptal.zip");
        let limits = SplitLimits { max_files: Some(2), max_bytes: None };
        let n = std::cell::Cell::new(0);
        let cancelled = || {
            n.set(n.get() + 1);
            n.get() > 6
        };
        let err = compress_zip_parts(&[root.clone()], &dest, 1, &CompressOptions::default(), limits, &mut |_| {}, &cancelled).unwrap_err();
        assert!(err.downcast_ref::<Cancelled>().is_some(), "{err:#}");
        let mut complete = 0;
        for e in fs::read_dir(&out).unwrap() {
            let p = e.unwrap().path();
            assert_eq!(p.extension().unwrap(), "zip", "a leftover part: {}", p.display());
            // whatever is published must be a valid archive
            assert!(!list(&p).unwrap().is_empty(), "{}", p.display());
            complete += 1;
        }
        assert!(complete < 4, "cancel stopped the run");
        let _ = fs::remove_dir_all(root.parent().unwrap());
        fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    fn an_existing_archive_name_is_never_replaced() {
        let root = many_files("sf025-taken", 2);
        let out = tmp("sf025-taken-out");
        let taken = out.join("dolu-1.zip");
        fs::write(&taken, b"old archive").unwrap();
        let dest = out.join("dolu.zip");
        let limits = SplitLimits { max_files: Some(1), max_bytes: None };
        let parts = compress_zip_parts(&[root.clone()], &dest, 1, &CompressOptions::default(), limits, &mut |_| {}, &|| false).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(fs::read(&taken).unwrap(), b"old archive");
        assert_eq!(parts[0].path, out.join("dolu-1 (2).zip"));
        assert_eq!(parts[1].path, out.join("dolu-2.zip"));
        let _ = fs::remove_dir_all(root.parent().unwrap());
        fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    fn a_password_limits_the_finished_size_too() {
        let root = tmp("sf025-pw").join("proje");
        fs::create_dir_all(&root).unwrap();
        for i in 0..5 {
            let noise = noise(30_000, i as u64 + 11);
            fs::write(root.join(format!("s{i}.bin")), noise).unwrap();
        }
        let out = tmp("sf025-pw-out");
        let dest = out.join("gizli.zip");
        let opts = CompressOptions { password: Some("parola".into()), ..CompressOptions::default() };
        let limit = 90_000;
        let limits = SplitLimits { max_files: None, max_bytes: Some(limit) };
        let parts = compress_zip_parts(std::slice::from_ref(&root), &dest, 1, &opts, limits, &mut |_| {}, &|| false).unwrap();
        assert!(parts.len() > 1, "the encrypted run must have split");
        for p in &parts {
            let real = fs::metadata(&p.path).unwrap().len();
            assert!(real <= limit, "{} is {real} bytes", p.path.display());
            // WinZip AES keeps the names readable but every file encrypted
            assert!(list(&p.path).unwrap().iter().all(|e| e.is_dir || e.encrypted), "{}", p.path.display());
            let back = tmp("sf025-pw-read").join("x");
            extract_with(&p.path, &back, &Options { password: Some("parola".into()), ..Options::default() }, &mut |_| {}, &|| false).unwrap();
        }
        let _ = fs::remove_dir_all(root.parent().unwrap());
        fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    fn no_limits_write_the_plain_name() {
        let root = many_files("sf025-plain", 3);
        let out = tmp("sf025-plain-out");
        let dest = out.join("tek.zip");
        let parts = compress_zip_parts(&[root.clone()], &dest, 1, &CompressOptions::default(), SplitLimits::default(), &mut |_| {}, &|| false).unwrap();
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].path, dest);
        assert_eq!(parts[0].files, 3);
        let _ = fs::remove_dir_all(root.parent().unwrap());
        fs::remove_dir_all(&out).unwrap();
    }

    #[test]
    fn limits_refuse_multi_volume_parts() {
        let root = many_files("sf025-vol", 2);
        let out = tmp("sf025-vol-out");
        let opts = CompressOptions { volume_size: Some(1 << 20), ..CompressOptions::default() };
        let limits = SplitLimits { max_files: Some(1), max_bytes: None };
        let err = compress_zip_parts(&[root.clone()], &out.join("v.zip"), 1, &opts, limits, &mut |_| {}, &|| false).unwrap_err();
        assert!(format!("{err:#}").contains("Parçalara bölme"), "{err:#}");
        assert_eq!(fs::read_dir(&out).unwrap().count(), 0);
        let _ = fs::remove_dir_all(root.parent().unwrap());
        fs::remove_dir_all(&out).unwrap();
    }

    /// The sizes the request asked to try. Run with `-- --ignored` (a thousand files is slow in a
    /// debug build, ten thousand slower still).
    #[test]
    #[ignore = "10 000 files: run by hand (see BENCHMARKS.md)"]
    fn one_ten_hundred_a_thousand_and_ten_thousand_files_split_by_size() {
        for n in [1usize, 10, 100, 1000, 10_000] {
            let root = many_files(&format!("sf025-many{n}"), n);
            let out = tmp(&format!("sf025-many{n}-out"));
            let dest = out.join("cok.zip");
            let limits = SplitLimits { max_files: None, max_bytes: Some(64 << 10) };
            let parts = compress_zip_parts(&[root.clone()], &dest, 1, &CompressOptions::default(), limits, &mut |_| {}, &|| false).unwrap();
            let files: u64 = parts.iter().map(|p| p.files).sum();
            assert_eq!(files, n as u64, "{n} files in {} archives", parts.len());
            for p in &parts {
                assert!(fs::metadata(&p.path).unwrap().len() <= 64 << 10, "{}", p.path.display());
            }
            // every archive opens on its own and gives its files back byte for byte (SHA-256)
            let mut seen = Vec::new();
            for (i, p) in parts.iter().enumerate() {
                seen.extend(assert_part_matches(&p.path, &root, &format!("sf025-many{n}-x{i}")));
            }
            seen.sort();
            seen.dedup();
            assert_eq!(seen.len(), n, "{n} files, each in exactly one archive");
            eprintln!(
                "{n} files -> {} archives, {} bytes (limit 65536 each)",
                parts.len(),
                parts.iter().map(|p| p.archive_bytes).sum::<u64>()
            );
            let _ = fs::remove_dir_all(root.parent().unwrap());
            fs::remove_dir_all(&out).unwrap();
        }
    }

    #[test]
    fn gz_and_tar_gz_read() {
        let out = tmp("gz");
        // single .gz
        let gz = out.join("not.txt.gz");
        {
            let mut e = flate2::write::GzEncoder::new(File::create(&gz).unwrap(), flate2::Compression::default());
            e.write_all(b"gz icerik").unwrap();
            e.finish().unwrap();
        }
        let l = list(&gz).unwrap();
        assert_eq!((l[0].path.as_str(), l[0].size), ("not.txt", 9));
        let dest = out.join("d");
        extract(&gz, &dest, &mut |_| {}, &|| false).unwrap();
        assert_eq!(fs::read(dest.join("not.txt")).unwrap(), b"gz icerik");

        // tar.gz
        let tgz = out.join("p.tar.gz");
        {
            let enc = flate2::write::GzEncoder::new(File::create(&tgz).unwrap(), flate2::Compression::default());
            let mut tb = tar::Builder::new(enc);
            let mut h = tar::Header::new_gnu();
            h.set_size(3);
            h.set_mode(0o644);
            tb.append_data(&mut h, "k/x.txt", &b"abc"[..]).unwrap();
            tb.into_inner().unwrap().finish().unwrap();
        }
        assert_eq!(list(&tgz).unwrap()[0].path, "k/x.txt");
        let dest = smart_extract_dir(&tgz);
        assert_eq!(dest.file_name().unwrap(), "p");
        extract(&tgz, &dest, &mut |_| {}, &|| false).unwrap();
        assert_eq!(fs::read(dest.join("k/x.txt")).unwrap(), b"abc");
        let _ = fs::remove_dir_all(&out);
    }

    /// `tar -cf a.tar ./a.log` stores the names with a leading "./", plus a "./" root entry: the listing must not show a "." folder.
    #[test]
    fn tar_listing_drops_dot_slash() {
        let d = tmp("tardot");
        let arch = d.join("a.tar");
        let mut tb = tar::Builder::new(File::create(&arch).unwrap());
        // the names are written into the header as they are (set_path would drop the "./")
        let mut put = |name: &str, dir: bool, data: &[u8]| {
            let mut h = tar::Header::new_gnu();
            h.as_old_mut().name[..name.len()].copy_from_slice(name.as_bytes());
            h.set_entry_type(if dir { tar::EntryType::Directory } else { tar::EntryType::Regular });
            h.set_size(data.len() as u64);
            h.set_mode(0o644);
            h.set_cksum();
            tb.append(&h, data).unwrap();
        };
        put("./", true, b"");
        put("./a.log", false, b"abc");
        put("./sub/b.log", false, b"de");
        tb.finish().unwrap();
        let mut paths: Vec<String> = list(&arch).unwrap().into_iter().map(|e| e.path).collect();
        paths.sort();
        assert_eq!(paths, ["a.log", "sub/b.log"]);
        let _ = fs::remove_dir_all(&d);
    }

    fn pw_opts(p: &str) -> Options {
        Options { password: Some(p.to_string()), ..Default::default() }
    }

    fn is_pw(e: &anyhow::Error, want: PasswordError) -> bool {
        e.downcast_ref::<PasswordError>() == Some(&want)
    }

    fn password_roundtrip(format: Format, name: &str) {
        let root = make_tree();
        let out = tmp("pw");
        let arch = out.join(name);
        let co = CompressOptions { password: Some("gizli-şifre 1".into()), ..Default::default() };
        compress_with(&[root.clone()], &arch, format, 5, &co, &mut |_| {}, &|| false).unwrap();
        assert!(needs_password(&arch).unwrap());

        // no password / wrong password: typed errors, nothing written
        let dest = out.join("d");
        let e = extract(&arch, &dest, &mut |_| {}, &|| false).unwrap_err();
        assert!(is_pw(&e, PasswordError::Required), "{e:?}");
        let e = extract_with(&arch, &dest, &pw_opts("yanlis"), &mut |_| {}, &|| false).unwrap_err();
        assert!(is_pw(&e, PasswordError::Wrong), "{e:?}");
        assert!(!dest.join("proje/a.txt").exists());

        // listing: zip names are public; 7z hides them behind the header encryption
        match format {
            Format::Zip => {
                let l = list(&arch).unwrap();
                assert!(l.iter().any(|e| e.path.ends_with("a.txt")));
                // members are marked encrypted (the list shows a lock); folders are not
                assert!(l.iter().filter(|e| !e.is_dir).all(|e| e.encrypted), "{l:?}");
            }
            _ => {
                let e = list(&arch).unwrap_err();
                assert!(is_pw(&e, PasswordError::Required), "{e:?}");
                let e = list_with(&arch, &pw_opts("yanlis")).unwrap_err();
                assert!(is_pw(&e, PasswordError::Wrong), "{e:?}");
            }
        }
        let l = list_with(&arch, &pw_opts("gizli-şifre 1")).unwrap();
        assert!(l.iter().any(|e| e.path.trim_end_matches('/') == "proje/sub/deep/c.txt"), "{l:?}");

        let es = extract_with(&arch, &dest, &pw_opts("gizli-şifre 1"), &mut |_| {}, &|| false).unwrap();
        assert_eq!(es.files, 4);
        assert_same(&root, &dest.join("proje"));
        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn zip_password_roundtrip() {
        password_roundtrip(Format::Zip, "p.zip");
    }

    #[test]
    fn sevenz_password_roundtrip() {
        password_roundtrip(Format::SevenZ, "p.7z");
    }

    #[test]
    fn zip_zipcrypto_read() {
        // Legacy ZipCrypto archive (what older tools write).
        let out = tmp("zc");
        let arch = out.join("z.zip");
        {
            let mut zw = zip::ZipWriter::new(File::create(&arch).unwrap());
            use zip::unstable::write::FileOptionsExt;
            let o = zip::write::SimpleFileOptions::default().with_deprecated_encryption(b"pw").unwrap();
            zw.start_file("x.txt", o).unwrap();
            zw.write_all(b"zipcrypto icerik").unwrap();
            zw.finish().unwrap();
        }
        assert!(needs_password(&arch).unwrap());
        let e = extract(&arch, &out.join("d"), &mut |_| {}, &|| false).unwrap_err();
        assert!(is_pw(&e, PasswordError::Required));
        let e = extract_with(&arch, &out.join("d"), &pw_opts("nope"), &mut |_| {}, &|| false).unwrap_err();
        assert!(is_pw(&e, PasswordError::Wrong), "{e:?}");
        extract_with(&arch, &out.join("d"), &pw_opts("pw"), &mut |_| {}, &|| false).unwrap();
        assert_eq!(fs::read(out.join("d/x.txt")).unwrap(), b"zipcrypto icerik");
        let _ = fs::remove_dir_all(&out);
    }

    /// The password is checked up front (ZIP lists fine without one, so a listing can't tell).
    #[test]
    fn check_password_zip_and_7z() {
        let root = make_tree();
        for (fmt, name) in [(Format::Zip, "c.zip"), (Format::SevenZ, "c.7z")] {
            let out = tmp("chk");
            let arch = out.join(name);
            let co = CompressOptions { password: Some("doğru".into()), ..Default::default() };
            compress_with(&[root.clone()], &arch, fmt, 5, &co, &mut |_| {}, &|| false).unwrap();
            check_password(&arch, &pw_opts("doğru")).unwrap();
            let e = check_password(&arch, &pw_opts("yanlış")).unwrap_err();
            assert!(is_pw(&e, PasswordError::Wrong), "{name}: {e:?}");
            let _ = fs::remove_dir_all(&out);
        }
    }

    #[test]
    fn password_unsupported_for_tar_zst_and_plain_probe() {
        let root = make_tree();
        let out = tmp("pwz");
        let co = CompressOptions { password: Some("x".into()), ..Default::default() };
        let e = compress_with(&[root.clone()], &out.join("a.tar.zst"), Format::TarZst, 5, &co, &mut |_| {}, &|| false).unwrap_err();
        assert!(e.to_string().contains("parolayı desteklemiyor"));
        assert!(!out.join("a.tar.zst").exists());
        compress(&[root.clone()], &out.join("a.7z"), Format::SevenZ, 3, &mut |_| {}, &|| false).unwrap();
        compress(&[root.clone()], &out.join("a.zip"), Format::Zip, 3, &mut |_| {}, &|| false).unwrap();
        assert!(!needs_password(&out.join("a.7z")).unwrap() && !needs_password(&out.join("a.zip")).unwrap());
        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&out);
    }

    /// Splits `file` into `n` parts `<stem>.001`, `.002`, ... in `dir`; returns the first part.
    fn split_into(file: &Path, dir: &Path, stem: &str, n: usize) -> PathBuf {
        let data = fs::read(file).unwrap();
        let chunk = data.len().div_ceil(n);
        for (i, c) in data.chunks(chunk).enumerate() {
            fs::write(dir.join(format!("{stem}.{:03}", i + 1)), c).unwrap();
        }
        dir.join(format!("{stem}.001"))
    }

    fn split_roundtrip(format: Format, name: &str, split_stem: &str, password: Option<&str>) {
        let root = make_tree();
        let out = tmp("split");
        let arch = out.join(name);
        let co = CompressOptions { password: password.map(str::to_string), ..Default::default() };
        compress_with(&[root.clone()], &arch, format, 0, &co, &mut |_| {}, &|| false).unwrap();
        let parts = out.join("parts");
        fs::create_dir_all(&parts).unwrap();
        let first = split_into(&arch, &parts, split_stem, 3);
        assert_eq!(volume_set(&first).len(), 3);
        assert_eq!(volume_set(&parts.join(format!("{split_stem}.002"))).len(), 3);
        assert!(is_supported(&first), "{first:?}");
        assert!(!is_supported(&parts.join(format!("{split_stem}.002"))));
        let opts = Options { password: password.map(str::to_string), ..Default::default() };
        let l = list_with(&first, &opts).unwrap();
        assert!(l.iter().any(|e| e.path.trim_end_matches('/') == "proje/sub/b.txt"), "{l:?}");
        let dest = out.join("d");
        let es = extract_with(&first, &dest, &opts, &mut |_| {}, &|| false).unwrap();
        assert_eq!(es.files, 4);
        assert_same(&root, &dest.join("proje"));
        assert_eq!(needs_password(&first).unwrap(), password.is_some());
        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn split_7z_volumes() {
        split_roundtrip(Format::SevenZ, "a.7z", "a.7z", None);
    }

    #[test]
    fn split_zip_volumes() {
        split_roundtrip(Format::Zip, "a.zip", "a.zip", None);
    }

    #[test]
    fn split_name_without_inner_extension_uses_magic() {
        split_roundtrip(Format::SevenZ, "a.7z", "yedek", None);
        split_roundtrip(Format::Zip, "a.zip", "yedek", None);
    }

    #[test]
    fn split_encrypted_volumes() {
        split_roundtrip(Format::SevenZ, "a.7z", "s.7z", Some("pw 1"));
        split_roundtrip(Format::Zip, "a.zip", "s.zip", Some("pw 1"));
    }

    #[test]
    fn split_tar_zst_volumes_and_extract_dir_name() {
        let root = make_tree();
        let out = tmp("splittar");
        let arch = out.join("t.tar.zst");
        compress(&[root.clone()], &arch, Format::TarZst, 3, &mut |_| {}, &|| false).unwrap();
        let first = split_into(&arch, &out, "t.tar.zst", 2);
        assert_eq!(smart_extract_dir(&first).file_name().unwrap().to_string_lossy(), "t");
        let dest = out.join("d");
        assert_eq!(extract(&first, &dest, &mut |_| {}, &|| false).unwrap().files, 4);
        assert_same(&root, &dest.join("proje"));
        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn volume_reader_seek_and_read() {
        let out = tmp("vr");
        fs::write(out.join("x.001"), b"0123").unwrap();
        fs::write(out.join("x.002"), b"").unwrap();
        fs::write(out.join("x.003"), b"456789").unwrap();
        let set = volume_set(&out.join("x.001"));
        assert_eq!(set.len(), 3);
        let mut r = volume::VolumeReader::open(&set).unwrap();
        let mut all = Vec::new();
        r.read_to_end(&mut all).unwrap();
        assert_eq!(all, b"0123456789");
        r.seek(SeekFrom::Start(3)).unwrap();
        let mut b = [0u8; 3];
        r.read_exact(&mut b).unwrap();
        assert_eq!(&b, b"345");
        assert_eq!(r.seek(SeekFrom::End(-2)).unwrap(), 8);
        let mut t = Vec::new();
        r.read_to_end(&mut t).unwrap();
        assert_eq!(t, b"89");
        let _ = fs::remove_dir_all(&out);
    }

    // RAR fixtures are generated by the tiny RAR 5 "store" writer in rar::fixture (no UnRAR
    // binary / network needed). Encrypted RAR cannot be generated here, so password handling
    // for RAR is covered only by the error mapping, not by a round trip.
    #[test]
    fn rar_list_extract_single_volume() {
        use rar::fixture::{Item, volume};
        let out = tmp("rar");
        let arch = out.join("proje.rar");
        let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(
            &arch,
            volume(
                &[
                    Item::Dir("proje"),
                    Item::File("proje/a.txt", b"merhaba rar"),
                    Item::Dir("proje/sub"),
                    Item::File("proje/sub/b\u{15f}.bin", &big),
                ],
                0,
                false,
            ),
        )
        .unwrap();
        assert!(is_supported(&arch));
        assert!(!needs_password(&arch).unwrap());
        let l = list(&arch).unwrap();
        assert_eq!(l.len(), 4, "{l:?}");
        assert!(l.iter().any(|e| e.path == "proje" && e.is_dir));
        let b = l.iter().find(|e| e.path == "proje/sub/b\u{15f}.bin").unwrap();
        assert_eq!((b.size, b.is_dir), (300_000, false));

        let dest = smart_extract_dir(&arch);
        assert_eq!(dest.file_name().unwrap(), "proje");
        let es = extract(&arch, &dest, &mut |_| {}, &|| false).unwrap();
        assert_eq!(es.files, 2);
        assert_eq!(fs::read(dest.join("proje/a.txt")).unwrap(), b"merhaba rar");
        assert_eq!(fs::read(dest.join("proje/sub/b\u{15f}.bin")).unwrap(), big);
        // never overwrite
        let es = extract(&arch, &dest, &mut |_| {}, &|| false).unwrap();
        assert_eq!(es.renamed, 2);
        assert!(dest.join("proje/a (2).txt").exists());
        // cancellation leaves no temp / partial files
        let c = extract(&arch, &out.join("c"), &mut |_| {}, &|| true).unwrap_err();
        assert!(c.downcast_ref::<Cancelled>().is_some(), "{c:?}");
        let _ = fs::remove_dir_all(&out);
    }

    /// Real WinRAR archives (CC0 corpus in rarchive's tests) through our own decoder: contents,
    /// times, and the solid / compressed paths.
    #[test]
    fn rar_winrar_archives_via_rarchive() {
        // third-party (CC0) archives: not in the repository, see rarchive's tests/data/winrar
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/winrar");
        if !corpus.join("testfile.rar5.rar").exists() {
            eprintln!("skipped: tests/data/winrar is not in the repository");
            return;
        }
        // RAR 5 and RAR 3.x (WinRAR's own), plain, solid, with recovery record, locked
        for name in [
            "testfile.rar5.rar",
            "testfile.rar5.solid.cbr",
            "testfile.rar5.rr.cbr",
            "testfile.rar3.solid.rar",
            "testfile.rar3.rr.rar",
            "testfile.rar3.locked.rar",
            "testfile.rar3.av.rar",
        ] {
            let out = tmp("rarw");
            let es = extract(&corpus.join(name), &out, &mut |_| {}, &|| false).unwrap();
            assert!(es.files >= 1, "{name}");
            for e in list(&corpus.join(name)).unwrap() {
                let got = fs::read(out.join(&e.path)).unwrap();
                assert_eq!(got, fs::read(corpus.join(&e.path)).unwrap(), "{name}: {}", e.path);
                assert!(e.modified_ms > 946_684_800_000, "{name}: {} has no time", e.path);
                // the stored time lands on the file
                let mt = fs::metadata(out.join(&e.path)).unwrap().modified().unwrap();
                assert_eq!(mtime_ms(mt) / 1000, e.modified_ms / 1000, "{name}: {}", e.path);
            }
            let _ = fs::remove_dir_all(&out);
        }
    }

    /// Encrypted RAR 4 through rarchive: there is no check value, yet a wrong password is still
    /// refused up front (a small member is decoded to tell) and nothing gets written.
    #[test]
    fn rar4_encrypted_via_rarchive() {
        // made by the rars crate, checked with UnRAR (rarchive's tests/data/rar4/enc.rar)
        let arch = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/rar4-enc.rar");
        let pw = |p: &str| Options { password: Some(p.into()), ..Default::default() };
        assert!(needs_password(&arch).unwrap());
        let e = check_password(&arch, &pw("yanlış")).unwrap_err();
        assert_eq!(e.downcast_ref::<PasswordError>(), Some(&PasswordError::Wrong), "{e:?}");
        let out = tmp("rar4enc");
        let e = extract_with(&arch, &out, &pw("yanlış"), &mut |_| {}, &|| false).unwrap_err();
        assert_eq!(e.downcast_ref::<PasswordError>(), Some(&PasswordError::Wrong), "{e:?}");
        assert!(fs::read_dir(&out).map_or(true, |mut d| d.next().is_none()), "nothing written");
        check_password(&arch, &pw("parola ✓ 123")).unwrap();
        let es = extract_with(&arch, &out, &pw("parola ✓ 123"), &mut |_| {}, &|| false).unwrap();
        assert!(es.files >= 1);
        let _ = fs::remove_dir_all(&out);
    }

    /// Encrypted RAR 5 through rarchive: password asked, checked up front, contents right.
    #[test]
    fn rar_encrypted_via_rarchive() {
        let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/generated");
        let pw = |p: &str| Options { password: Some(p.into()), ..Default::default() };
        for name in ["enc-files.rar", "enc-solid-headers.rar"] {
            let arch = corpus.join(name);
            assert!(needs_password(&arch).unwrap(), "{name}");
            let out = tmp("rarenc");
            let e = extract_with(&arch, &out, &Options::default(), &mut |_| {}, &|| false).unwrap_err();
            assert_eq!(e.downcast_ref::<PasswordError>(), Some(&PasswordError::Required), "{name}: {e:?}");
            let e = check_password(&arch, &pw("yanlış")).unwrap_err();
            assert_eq!(e.downcast_ref::<PasswordError>(), Some(&PasswordError::Wrong), "{name}: {e:?}");
            let e = extract_with(&arch, &out, &pw("yanlış"), &mut |_| {}, &|| false).unwrap_err();
            assert_eq!(e.downcast_ref::<PasswordError>(), Some(&PasswordError::Wrong), "{name}: {e:?}");
            assert!(fs::read_dir(&out).map_or(true, |mut d| d.next().is_none()), "{name}: wrote files with a wrong password");
            check_password(&arch, &pw("şifre 123")).unwrap();
            let es = extract_with(&arch, &out, &pw("şifre 123"), &mut |_| {}, &|| false).unwrap();
            assert_eq!(es.files, 3, "{name}");
            for f in ["a.txt", "klasör/b.bin", "klasör/boş.txt"] {
                assert_eq!(fs::read(out.join(f)).unwrap(), fs::read(corpus.join("src").join(f)).unwrap(), "{name}: {f}");
            }
            let _ = fs::remove_dir_all(&out);
        }
    }

    /// Members split across volumes (and an encrypted set) through rarchive, from a middle volume.
    #[test]
    fn rar_split_volumes_via_rarchive() {
        let vols = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/volumes");
        for (open, pw) in [("vol.part2.rar", None), ("vol-solid.r00", None), ("vol-enc.part3.rar", Some("parça şifresi"))] {
            let out = tmp("rarvol");
            let opts = Options { password: pw.map(Into::into), ..Default::default() };
            let es = extract_with(&vols.join(open), &out, &opts, &mut |_| {}, &|| false).unwrap();
            assert_eq!(es.files, 3, "{open}");
            for f in ["gürültü.bin", "metin.txt", "küçük.txt"] {
                assert_eq!(fs::read(out.join(f)).unwrap(), fs::read(vols.join("src").join(f)).unwrap(), "{open}: {f}");
            }
            let _ = fs::remove_dir_all(&out);
        }
    }

    #[test]
    fn rar_multi_volume_part_naming() {
        use rar::fixture::{Item, volume};
        let out = tmp("rarmv");
        fs::write(out.join("m.part1.rar"), volume(&[Item::File("bir.txt", b"1")], 0, true)).unwrap();
        fs::write(out.join("m.part2.rar"), volume(&[Item::File("iki.txt", b"22")], 1, false)).unwrap();
        for open in ["m.part1.rar", "m.part2.rar"] {
            let p = out.join(open);
            assert!(is_supported(&p));
            let names: Vec<String> = list(&p).unwrap().into_iter().map(|e| e.path).collect();
            assert_eq!(names, ["bir.txt", "iki.txt"], "{open}");
        }
        assert_eq!(volume_set(&out.join("m.part2.rar")).len(), 2);
        assert_eq!(smart_extract_dir(&out.join("m.part1.rar")).file_name().unwrap(), "m");
        let dest = out.join("d");
        assert_eq!(extract(&out.join("m.part2.rar"), &dest, &mut |_| {}, &|| false).unwrap().files, 2);
        assert_eq!(fs::read(dest.join("iki.txt")).unwrap(), b"22");
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn rar_old_style_volume_names() {
        use rar::fixture::{Item, volume};
        let out = tmp("rarold");
        fs::write(out.join("o.rar"), volume(&[Item::File("a.txt", b"a")], 0, true)).unwrap();
        fs::write(out.join("o.r00"), volume(&[Item::File("b.txt", b"b")], 1, false)).unwrap();
        assert_eq!(volume_set(&out.join("o.r00")).len(), 2);
        assert_eq!(volume_set(&out.join("o.rar")).len(), 2);
        assert!(is_supported(&out.join("o.r00")));
        let names: Vec<String> = list(&out.join("o.r00")).unwrap().into_iter().map(|e| e.path).collect();
        assert_eq!(names, ["a.txt", "b.txt"]);
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn rar_garbage_is_an_error_not_a_panic() {
        let out = tmp("rarbad");
        fs::write(out.join("kotu.rar"), b"bu bir rar degil").unwrap();
        assert!(list(&out.join("kotu.rar")).is_err());
        let e = extract(&out.join("kotu.rar"), &out.join("d"), &mut |_| {}, &|| false).unwrap_err();
        assert!(e.to_string().contains("arşiv değil"), "{e}");
        let _ = fs::remove_dir_all(&out);
    }

    /// What can't be opened says why, in the user's words, and writes nothing.
    #[test]
    fn rar_refusals_explain_themselves() {
        let out = tmp("rarwhy");
        // a set with its last part missing
        let vols = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/data/volumes");
        for f in ["vol.part1.rar", "vol.part2.rar"] {
            fs::copy(vols.join(f), out.join(f)).unwrap();
        }
        let dest = out.join("d");
        let e = extract(&out.join("vol.part1.rar"), &dest, &mut |_| {}, &|| false).unwrap_err();
        assert!(e.to_string().contains("parçası eksik"), "{e}");
        assert!(!dest.exists() || fs::read_dir(&dest).unwrap().next().is_none(), "nothing written");
        // the names still list
        assert!(!list(&out.join("vol.part1.rar")).unwrap().is_empty());

        // RAR 1.3 / 1.4 (signature "RE~^")
        let mut old = b"RE~^".to_vec();
        old.extend_from_slice(&[0u8; 64]);
        fs::write(out.join("eski.rar"), &old).unwrap();
        let e = extract(&out.join("eski.rar"), &out.join("d2"), &mut |_| {}, &|| false).unwrap_err();
        assert!(e.to_string().contains("RAR 1.3/1.4"), "{e}");
        let _ = fs::remove_dir_all(&out);
    }

    /// Builds a tiny ISO with hadris-iso's writer (dev-dependency only).
    fn make_iso(path: &Path, joliet: bool, rock_ridge: bool) -> Vec<u8> {
        use hadris_fs::{Content, Node, Tree};
        use hadris_iso::{IsoId, IsoOptions};
        let big: Vec<u8> = (0..100_000u32).map(|i| (i % 253) as u8).collect();
        let mut tree = Tree::new();
        tree.insert("readme.txt", Node::file(Content::bytes("merhaba iso"))).unwrap();
        tree.insert("docs/big.bin", Node::file(Content::bytes(big.clone()))).unwrap();
        tree.insert("docs/T\u{fc}rk\u{e7}e uzun dosya ad\u{131}.txt", Node::file(Content::bytes("uzun ad"))).unwrap();
        tree.insert("bos", Node::dir()).unwrap();
        tree.insert("a/b/c/derin.txt", Node::file(Content::bytes("derin"))).unwrap();
        let mut o = IsoOptions::default().with_id(IsoId::Volume, "TEST");
        if joliet {
            o = o.with_joliet();
        }
        if rock_ridge {
            o = o.with_rock_ridge();
        }
        let file = fs::File::options().read(true).write(true).create(true).truncate(true).open(path).unwrap();
        hadris_iso::sync::write(hadris_storage::host::FileDevice::new(file).unwrap(), &tree, &o).unwrap();
        big
    }

    fn check_iso(first: &Path, big: &[u8], long_names: bool) {
        let l = list(first).unwrap();
        let find = |n: &str| l.iter().find(|e| e.path.eq_ignore_ascii_case(n));
        assert!(find("docs").is_some_and(|e| e.is_dir), "{l:?}");
        assert!(find("bos").is_some_and(|e| e.is_dir), "{l:?}");
        assert_eq!(find("docs/big.bin").map(|e| (e.size, e.is_dir)), Some((100_000, false)), "{l:?}");
        assert!(find("a/b/c/derin.txt").is_some(), "{l:?}");
        let long = "docs/T\u{fc}rk\u{e7}e uzun dosya ad\u{131}.txt";
        assert_eq!(find(long).is_some(), long_names, "{l:?}");
        assert!(l.iter().all(|e| !e.path.contains(';')), "{l:?}");

        let out = first.parent().unwrap().join("cikti");
        let es = extract(first, &out, &mut |_| {}, &|| false).unwrap();
        assert_eq!(es.files, if long_names { 4 } else { 3 + 1 });
        let docs = fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_lowercase()).collect::<Vec<_>>();
        assert!(docs.contains(&"docs".to_string()), "{docs:?}");
        let docs_dir = fs::read_dir(&out).unwrap().map(|e| e.unwrap().path()).find(|p| p.file_name().unwrap().to_string_lossy().eq_ignore_ascii_case("docs")).unwrap();
        let bigf = fs::read_dir(&docs_dir).unwrap().map(|e| e.unwrap().path()).find(|p| p.file_name().unwrap().to_string_lossy().eq_ignore_ascii_case("big.bin")).unwrap();
        assert_eq!(fs::read(bigf).unwrap(), big);
        // never overwrite
        let es2 = extract(first, &out, &mut |_| {}, &|| false).unwrap();
        assert_eq!(es2.renamed, es.files);
    }

    #[test]
    fn iso_joliet_and_rock_ridge_and_primary() {
        for (joliet, rr, long) in [(true, false, true), (true, true, true), (false, false, false)] {
            let out = tmp("iso");
            let iso = out.join("disk.iso");
            let big = make_iso(&iso, joliet, rr);
            assert!(is_supported(&iso));
            check_iso(&iso, &big, long);
            if joliet && !rr {
                // exact long Unicode name survives
                let l = list(&iso).unwrap();
                assert!(l.iter().any(|e| e.path == "docs/T\u{fc}rk\u{e7}e uzun dosya ad\u{131}.txt"), "{l:?}");
            }
            let _ = fs::remove_dir_all(&out);
        }
    }

    #[test]
    fn iso_split_volumes() {
        let out = tmp("isosplit");
        let iso = out.join("disk.iso");
        let big = make_iso(&iso, true, false);
        let parts = out.join("p");
        fs::create_dir_all(&parts).unwrap();
        let first = split_into(&iso, &parts, "disk.iso", 3);
        check_iso(&first, &big, true);
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn udf_only_image_in_iso_file() {
        use hadris_fs::{Content, Node, Tree};
        use hadris_udf::{UdfId, UdfOptions};
        let out = tmp("udf");
        let mut tree = Tree::new();
        tree.insert("Windows Kurulum/sources/install.wim", Node::file(Content::bytes(vec![9u8; 50_000]))).unwrap();
        tree.insert("T\u{fc}rk\u{e7}e.txt", Node::file(Content::bytes("udf"))).unwrap();
        let o = UdfOptions::default().with_id(UdfId::Volume, "UDFTEST");
        let file = fs::File::options().read(true).write(true).create(true).truncate(true).open(out.join("w.iso")).unwrap();
        hadris_udf::sync::write(hadris_storage::host::FileDevice::new(file).unwrap(), &tree, &o).unwrap();
        let l = list(&out.join("w.iso")).unwrap();
        assert!(l.iter().any(|e| e.path == "Windows Kurulum/sources/install.wim" && e.size == 50_000), "{l:?}");
        assert!(l.iter().any(|e| e.path == "T\u{fc}rk\u{e7}e.txt"), "{l:?}");
        let es = extract(&out.join("w.iso"), &out.join("d"), &mut |_| {}, &|| false).unwrap();
        assert_eq!(es.files, 2);
        assert_eq!(fs::read(out.join("d/Windows Kurulum/sources/install.wim")).unwrap(), vec![9u8; 50_000]);
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn iso_garbage_is_an_error() {
        let out = tmp("isobad");
        fs::write(out.join("x.iso"), vec![7u8; 100_000]).unwrap();
        assert!(list(&out.join("x.iso")).is_err());
        let _ = fs::remove_dir_all(&out);
    }

    // ------------------------------------------------------------ editing

    fn make_tar_variant(path: &Path, kind: &str, root: &Path) {
        let items = collect(&[root.to_path_buf()], &[]).unwrap();
        let mut sink = |_: Progress| {};
        let mut ctx = CompressCtx {
            progress: &mut sink,
            cancelled: &|| false,
            done: 0,
            total: 0,
            last_emit: 0,
            was_cancelled: false,
            current: String::new(),
        };
        let f = BufWriter::new(File::create(path).unwrap());
        macro_rules! fill {
            ($w:expr) => {{
                let mut tb = tar::Builder::new($w);
                for i in &items {
                    tar_put(&mut tb, i, &mut ctx).unwrap();
                }
                tb.into_inner().unwrap()
            }};
        }
        match kind {
            "tar" => fill!(f).flush().unwrap(),
            "tar.gz" => {
                fill!(flate2::write::GzEncoder::new(f, flate2::Compression::new(3))).finish().unwrap().flush().unwrap()
            }
            "tar.xz" => {
                fill!(lzma_rust2::XzWriter::new(f, lzma_rust2::XzOptions::with_preset(1)).unwrap())
                    .finish()
                    .unwrap()
                    .flush()
                    .unwrap()
            }
            _ => unreachable!(),
        }
    }

    fn paths_of(arch: &Path, opts: &Options) -> Vec<String> {
        let mut v: Vec<String> =
            list_with(arch, opts).unwrap().into_iter().map(|e| e.path.trim_end_matches('/').to_string()).collect();
        v.sort();
        v
    }

    /// Creates an archive from the sample tree (plus an empty file), then exercises add / delete.
    fn edit_roundtrip(name: &str, make: &dyn Fn(&Path, &Path), opts: &Options) {
        let root = make_tree();
        fs::write(root.join("sifir.txt"), b"").unwrap();
        let out = tmp("edit");
        let arch = out.join(name);
        make(&arch, &root);
        assert!(is_editable(&arch), "{name}");
        let before = paths_of(&arch, opts);

        // sources: folder "ek" (x.txt, a.txt), file "b.txt" (collides with proje/sub/b.txt)
        let src = tmp("editsrc");
        fs::create_dir_all(src.join("ek")).unwrap();
        fs::write(src.join("ek/x.txt"), "yeni x").unwrap();
        fs::write(src.join("ek/a.txt"), "yeni a").unwrap();
        fs::write(src.join("b.txt"), "yeni b").unwrap();

        // 1. add into a sub folder; collision gets "(2)"
        let st = add(&arch, &[src.join("ek"), src.join("b.txt")], "proje/sub", opts, &mut |_| {}, &|| false).unwrap();
        assert_eq!((st.added_files, st.added_dirs, st.renamed), (3, 1, 1), "{st:?}");
        let after = paths_of(&arch, opts);
        for want in ["proje/sub/ek", "proje/sub/ek/x.txt", "proje/sub/ek/a.txt", "proje/sub/b (2).txt", "proje/sub/b.txt", "proje/a.txt", "proje/sifir.txt"] {
            assert!(after.iter().any(|p| p == want), "{name}: {want} yok: {after:?}");
        }
        assert_eq!(after.len(), before.len() + 4, "{name}");
        assert!(!out.join(format!("{name}.part")).exists());

        // 2. adding the same folder again renames the folder, not the files
        let st = add(&arch, &[src.join("ek")], "proje/sub", opts, &mut |_| {}, &|| false).unwrap();
        assert_eq!(st.renamed, 1);
        assert!(paths_of(&arch, opts).iter().any(|p| p == "proje/sub/ek (2)/x.txt"));

        // 3. add at the root
        add(&arch, &[src.join("b.txt")], "", opts, &mut |_| {}, &|| false).unwrap();
        assert!(paths_of(&arch, opts).iter().any(|p| p == "b.txt"));

        // 4. content survives the rewrite
        let dest = out.join("d1");
        extract_with(&arch, &dest, opts, &mut |_| {}, &|| false).unwrap();
        assert_eq!(fs::read(dest.join("proje/sub/ek/x.txt")).unwrap(), b"yeni x");
        assert_eq!(fs::read(dest.join("proje/sub/b (2).txt")).unwrap(), b"yeni b");
        assert_eq!(fs::read(dest.join("proje/sub/b.txt")).unwrap(), b"ikinci");
        assert_eq!(fs::read(dest.join("proje/big.bin")).unwrap(), fs::read(root.join("big.bin")).unwrap());
        assert_eq!(fs::read(dest.join("proje/sifir.txt")).unwrap(), b"");
        assert_eq!(fs::read(dest.join("proje/sub/deep/c.txt")).unwrap(), "çğüşiö unicode içerik".as_bytes());
        assert!(dest.join("proje/empty").is_dir());

        // 5. delete a folder (everything below) and a file
        let bytes_before = fs::read(&arch).unwrap();
        let st = delete(&arch, &["proje/sub".into(), "proje/a.txt".into()], opts, &mut |_| {}, &|| false).unwrap();
        assert!(st.removed >= 6, "{name}: {st:?}");
        let left = paths_of(&arch, opts);
        assert!(!left.iter().any(|p| p.starts_with("proje/sub") || p == "proje/a.txt"), "{name}: {left:?}");
        assert!(left.iter().any(|p| p == "proje/big.bin") && left.iter().any(|p| p == "b.txt"), "{name}: {left:?}");
        let dest = out.join("d2");
        extract_with(&arch, &dest, opts, &mut |_| {}, &|| false).unwrap();
        assert!(!dest.join("proje/sub").exists() && !dest.join("proje/a.txt").exists());
        assert_eq!(fs::read(dest.join("proje/big.bin")).unwrap().len(), 700_000);
        assert_ne!(fs::read(&arch).unwrap(), bytes_before);

        // 6. nothing matches: archive untouched, no .part
        let same = fs::read(&arch).unwrap();
        let st = delete(&arch, &["yok/boyle/bir/yol".into()], opts, &mut |_| {}, &|| false).unwrap();
        assert_eq!(st.removed, 0);
        assert_eq!(fs::read(&arch).unwrap(), same);

        // 7. cancellation keeps the original and leaves no .part
        let e = add(&arch, &[src.join("ek")], "", opts, &mut |_| {}, &|| true).unwrap_err();
        assert!(e.downcast_ref::<Cancelled>().is_some(), "{name}: {e:?}");
        let e = delete(&arch, &["proje".into()], opts, &mut |_| {}, &|| true).unwrap_err();
        assert!(e.downcast_ref::<Cancelled>().is_some(), "{name}: {e:?}");
        assert_eq!(fs::read(&arch).unwrap(), same);
        assert!(!out.join(format!("{name}.part")).exists());
        assert_eq!(fs::read_dir(&out).unwrap().filter(|e| e.as_ref().unwrap().path().is_file()).count(), 1);

        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&src);
        let _ = fs::remove_dir_all(&out);
    }

    fn make_with(format: Format) -> impl Fn(&Path, &Path) {
        move |arch, root| {
            compress(&[root.to_path_buf()], arch, format, 3, &mut |_| {}, &|| false).unwrap();
        }
    }

    #[test]
    fn edit_zip() {
        edit_roundtrip("e.zip", &make_with(Format::Zip), &Options::default());
    }

    #[test]
    fn edit_7z() {
        edit_roundtrip("e.7z", &make_with(Format::SevenZ), &Options::default());
    }

    #[test]
    fn edit_tar_zst() {
        edit_roundtrip("e.tar.zst", &make_with(Format::TarZst), &Options::default());
    }

    /// tar.bz2 (we don't create it): made here with the tar + bzip2 crates, then the same
    /// list / extract / add / delete round trip as the others.
    #[test]
    fn edit_tar_bz2() {
        let make = |arch: &Path, root: &Path| {
            let f = fs::File::create(arch).unwrap();
            let enc = bzip2::write::BzEncoder::new(f, bzip2::Compression::new(6));
            let mut b = tar::Builder::new(enc);
            let name = root.file_name().unwrap().to_string_lossy().into_owned();
            b.append_dir_all(&name, root).unwrap();
            b.into_inner().unwrap().finish().unwrap();
        };
        edit_roundtrip("e.tar.bz2", &make, &Options::default());
    }

    #[test]
    fn single_bz2_file() {
        let d = tmp("bz2one");
        let arch = d.join("not defteri.txt.bz2");
        let data: Vec<u8> = (0..200_000u32).map(|i| (i % 97) as u8).collect();
        let mut enc = bzip2::write::BzEncoder::new(fs::File::create(&arch).unwrap(), bzip2::Compression::new(9));
        std::io::Write::write_all(&mut enc, &data).unwrap();
        enc.finish().unwrap();
        assert!(is_supported(&arch));
        let out = d.join("çıktı");
        extract(&arch, &out, &mut |_| {}, &|| false).unwrap();
        assert_eq!(fs::read(out.join("not defteri.txt")).unwrap(), data);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn edit_tar_family() {
        for (name, kind) in [("e.tar", "tar"), ("e.tar.gz", "tar.gz"), ("e.tar.xz", "tar.xz")] {
            edit_roundtrip(name, &|arch, root| make_tar_variant(arch, kind, root), &Options::default());
        }
    }

    #[test]
    fn edit_encrypted_archives_keep_protection() {
        let pw = Options { password: Some("edit-pw".into()), ..Default::default() };
        for (name, format) in [("p.zip", Format::Zip), ("p.7z", Format::SevenZ)] {
            let co = CompressOptions { password: Some("edit-pw".into()), ..Default::default() };
            edit_roundtrip(name, &|arch, root| {
                compress_with(&[root.to_path_buf()], arch, format, 3, &co, &mut |_| {}, &|| false).unwrap();
            }, &pw);

            // protection state survives an edit; wrong password leaves the archive alone
            let root = make_tree();
            let out = tmp("editpw");
            let arch = out.join(name);
            compress_with(&[root.clone()], &arch, format, 3, &co, &mut |_| {}, &|| false).unwrap();
            let src = out.join("n.txt");
            fs::write(&src, "gizli ek").unwrap();
            let orig = fs::read(&arch).unwrap();
            let bad = Options { password: Some("yanlis".into()), ..Default::default() };
            if format == Format::SevenZ {
                let e = add(&arch, &[src.clone()], "", &bad, &mut |_| {}, &|| false).unwrap_err();
                assert!(is_pw(&e, PasswordError::Wrong), "{e:?}");
                let e = add(&arch, &[src.clone()], "", &Options::default(), &mut |_| {}, &|| false).unwrap_err();
                assert!(is_pw(&e, PasswordError::Required), "{e:?}");
                assert_eq!(fs::read(&arch).unwrap(), orig);
            }
            add(&arch, &[src.clone()], "proje", &pw, &mut |_| {}, &|| false).unwrap();
            assert!(needs_password(&arch).unwrap(), "{name}");
            let dest = out.join("d");
            let e = extract(&arch, &dest, &mut |_| {}, &|| false).unwrap_err();
            assert!(is_pw(&e, PasswordError::Required), "{name}: {e:?}");
            extract_with(&arch, &dest, &pw, &mut |_| {}, &|| false).unwrap();
            assert_eq!(fs::read(dest.join("proje/n.txt")).unwrap(), b"gizli ek");
            assert_eq!(fs::read(dest.join("proje/a.txt")).unwrap(), b"merhaba dunya");
            let _ = fs::remove_dir_all(root.parent().unwrap());
            let _ = fs::remove_dir_all(&out);
        }
    }

    #[test]
    fn edit_unprotected_archive_stays_unprotected() {
        let root = make_tree();
        let out = tmp("editnopw");
        let pw = Options { password: Some("x".into()), ..Default::default() };
        for (name, format) in [("a.zip", Format::Zip), ("a.7z", Format::SevenZ)] {
            let arch = out.join(name);
            compress(&[root.clone()], &arch, format, 3, &mut |_| {}, &|| false).unwrap();
            add(&arch, &[root.join("a.txt")], "", &pw, &mut |_| {}, &|| false).unwrap();
            assert!(!needs_password(&arch).unwrap(), "{name}");
        }
        let _ = fs::remove_dir_all(root.parent().unwrap());
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn edit_rejects_unsupported_formats() {
        let out = tmp("editno");
        let gz = out.join("not.txt.gz");
        {
            let mut e = flate2::write::GzEncoder::new(File::create(&gz).unwrap(), flate2::Compression::default());
            e.write_all(b"x").unwrap();
            e.finish().unwrap();
        }
        fs::write(out.join("r.rar"), rar::fixture::volume(&[rar::fixture::Item::File("a", b"a")], 0, false)).unwrap();
        fs::write(out.join("d.iso"), b"x").unwrap();
        fs::write(out.join("s.zip.001"), b"PK\x03\x04").unwrap();
        let src = out.join("n.txt");
        fs::write(&src, "x").unwrap();
        for f in ["not.txt.gz", "r.rar", "d.iso", "s.zip.001", "yok.docx"] {
            let p = out.join(f);
            assert!(!is_editable(&p), "{f}");
            let e = add(&p, &[src.clone()], "", &Options::default(), &mut |_| {}, &|| false).unwrap_err();
            assert!(e.to_string().contains("düzenlenemez"), "{f}: {e}");
            let e = delete(&p, &["a".into()], &Options::default(), &mut |_| {}, &|| false).unwrap_err();
            assert!(e.to_string().contains("düzenlenemez"), "{f}: {e}");
        }
        assert!(is_editable(Path::new("x.zip")) && is_editable(Path::new("x.TAR.XZ")) && is_editable(Path::new("x.7z")));
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn edit_never_adds_archive_to_itself() {
        let root = make_tree();
        let arch = root.join("kendi.zip");
        compress(&[root.join("a.txt")], &arch, Format::Zip, 3, &mut |_| {}, &|| false).unwrap();
        // adding the folder that contains the archive must skip the archive itself
        add(&arch, &[root.clone()], "", &Options::default(), &mut |_| {}, &|| false).unwrap();
        let l = paths_of(&arch, &Options::default());
        assert!(!l.iter().any(|p| p.ends_with("kendi.zip")), "{l:?}");
        assert!(l.iter().any(|p| p == "proje/sub/b.txt"), "{l:?}");
        let _ = fs::remove_dir_all(root.parent().unwrap());
    }

    /// Packs `files` into one solid 7z (its small members are written by the pool).
    fn solid_7z(out: &Path, files: &[(String, Vec<u8>)]) -> PathBuf {
        let src = out.join("src");
        for (name, data) in files {
            let p = src.join(name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, data).unwrap();
            File::options().write(true).open(&p).unwrap().set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000)).unwrap();
        }
        let top: Vec<PathBuf> = fs::read_dir(&src).unwrap().map(|e| e.unwrap().path()).collect();
        let arch = out.join("solid.7z");
        compress(&top, &arch, Format::SevenZ, 1, &mut |_| {}, &|| false).unwrap();
        assert!(rarchive::Archive::open(&arch).unwrap().is_solid());
        arch
    }

    #[test]
    fn a_solid_7z_gives_every_file_its_content_date_and_a_free_name() {
        let out = tmp("solid-all");
        let mut files: Vec<(String, Vec<u8>)> = (0..300).map(|i| (format!("d{}/f{i}.txt", i % 7), format!("file {i} ").repeat(i).into_bytes())).collect();
        files.push(("d1/big.bin".into(), (0..5_000_000u32).map(|i| (i % 253) as u8).collect()));
        let arch = solid_7z(&out, &files);
        let dest = out.join("dest");
        for old in ["d3/f10.txt", "d1/big.bin"] {
            fs::create_dir_all(dest.join(old).parent().unwrap()).unwrap();
            fs::write(dest.join(old), b"was here").unwrap();
        }
        let st = extract(&arch, &dest, &mut |_| {}, &|| false).unwrap();
        assert_eq!((st.files, st.bytes, st.renamed), (301, files.iter().map(|f| f.1.len() as u64).sum(), 2));
        for (name, data) in &files {
            let got = match name.as_str() {
                "d3/f10.txt" => dest.join("d3/f10 (2).txt"),
                "d1/big.bin" => dest.join("d1/big (2).bin"),
                n => dest.join(n),
            };
            assert!(fs::read(&got).unwrap() == *data, "{name}");
            assert_eq!(fs::metadata(&got).unwrap().modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs(), 1_700_000_000, "{name}");
        }
        assert_eq!(fs::read(dest.join("d3/f10.txt")).unwrap(), b"was here");
        assert_eq!(fs::read(dest.join("d1/big.bin")).unwrap(), b"was here");
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn a_limit_a_failed_write_and_a_cancel_stop_a_solid_7z() {
        let out = tmp("solid-stop");
        let arch = solid_7z(&out, &[("a/one.bin".into(), vec![0; 3 << 20]), ("b/two.bin".into(), vec![1; 3 << 20])]);
        let opts = Options { max_bytes: Some(4 << 20), ..Default::default() };
        let err = extract_with(&arch, &out.join("capped"), &opts, &mut |_| {}, &|| false).unwrap_err();
        assert!(format!("{err:#}").contains("büyük"), "{err:#}");
        // a folder can't be made where a file is: the path check in begin fails on the second member
        // (b/two.bin) before the pool sees it
        let blocked = out.join("blocked");
        fs::create_dir_all(&blocked).unwrap();
        fs::write(blocked.join("b"), b"a file").unwrap();
        let opts = Options { only: vec!["a/one.bin".into(), "b/two.bin".into()], ..Default::default() };
        let err = extract_with(&arch, &blocked, &opts, &mut |_| {}, &|| false).unwrap_err();
        assert!(format!("{err:#}").contains("Klasör açılamadı"), "{err:#}");
        let dest = out.join("cancelled");
        let err = extract(&arch, &dest, &mut |_| {}, &|| true).unwrap_err();
        assert!(err.downcast_ref::<Cancelled>().is_some(), "{err:#}");
        assert_eq!(fs::read_dir(&dest).unwrap().count(), 0);
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn a_zip_whose_names_begin_with_dot_slash_lists_its_items_not_a_dot_folder() {
        // what Windows' `tar -a -c -f x.zip .` writes
        let out = tmp("dotroot");
        let arch = out.join("nokta.zip");
        {
            let mut zw = zip::ZipWriter::new(File::create(&arch).unwrap());
            let o = zip::write::SimpleFileOptions::default();
            zw.add_directory("./", o).unwrap();
            zw.start_file("./a.txt", o).unwrap();
            zw.write_all(b"a").unwrap();
            zw.add_directory("./sub/", o).unwrap();
            zw.start_file("./sub/b.txt", o).unwrap();
            zw.write_all(b"b").unwrap();
            zw.finish().unwrap();
        }
        let names: Vec<String> = list(&arch).unwrap().into_iter().map(|e| e.path.trim_end_matches('/').to_string()).collect();
        assert_eq!(names, ["a.txt", "sub", "sub/b.txt"]);
        // a listed name is what extraction takes
        let dest = out.join("hedef");
        let o = Options { only: vec!["sub/b.txt".into()], ..Default::default() };
        extract_with(&arch, &dest, &o, &mut |_| {}, &|| false).unwrap();
        assert_eq!(fs::read(dest.join("sub").join("b.txt")).unwrap(), b"b");
        assert!(!dest.join("a.txt").exists());
        let _ = fs::remove_dir_all(&out);
    }

    /// A 7z with only its content encrypted (7-Zip without "Encrypt file names"): the names list
    /// without a password, marked encrypted, and the probe asks for one.
    #[test]
    fn sevenz_content_only_encrypted() {
        let out = tmp("7zcontent");
        let arch = out.join("c.7z");
        let mut sw = sevenz_rust2::ArchiveWriter::create(&arch).unwrap();
        sw.set_content_methods(sz_content_methods(5, Some("gizli")));
        sw.set_encrypt_header(false);
        sw.push_archive_entry(sevenz_rust2::ArchiveEntry::new_file("a.txt"), Some(&b"merhaba"[..])).unwrap();
        sw.finish().unwrap();
        assert!(needs_password(&arch).unwrap());
        let l = list(&arch).unwrap();
        assert!(l.iter().any(|e| e.path == "a.txt" && e.encrypted), "{l:?}");
        assert!(check_password(&arch, &Options::default()).is_err());
        assert!(check_password(&arch, &Options { password: Some("gizli".into()), ..Default::default() }).is_ok());
        let _ = fs::remove_dir_all(&out);
    }

    #[test]
    fn formats_listed() {
        assert!(formats().contains(&"7z") && formats().contains(&"tar.zst"));
        assert!(is_supported(Path::new("a.TAR.GZ")) && !is_supported(Path::new("a.docx")));
    }
}
