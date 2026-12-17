//! Our own ZIP writer: files are read, checksummed and Deflate-compressed on a pool of
//! threads; the calling thread writes the results in order (and reports progress, polls
//! cancellation). The `zip` crate compresses one file after another.
//!
//! * Memory: files up to [`IN_MEMORY`] are compressed whole in memory. Work is handed out in
//!   file order and its memory reserved in that order, so the next file to write always has
//!   its share: no deadlock, at most [`BUDGET`] (or one big file) in flight.
//! * Bigger files are compressed by the writer itself, streaming, and their local header is
//!   patched afterwards (the output is a file, so it can seek back).
//! * Format: UTF-8 names (flag bit 11), DOS time + the Unix "UT" extra field, Deflate or
//!   stored (whatever is smaller), ZIP64 where sizes, offsets or the entry count need it.
//! * A password goes through the `zip` crate (WinZip AES), see [`write_aes`]: the same pool
//!   has it seal each small file alone, so the key derivation every file needs runs in parallel.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::SystemTime;

use anyhow::{Context, Result, bail};
use flate2::Compression;
use flate2::write::DeflateEncoder;

use super::{CompressCtx, CompressStats, Item, SplitLimits, timeconv};

// tests use a small threshold so the streaming path runs on small files
const IN_MEMORY: u64 = if cfg!(test) { 64 << 10 } else { 64 << 20 };
const BUDGET: u64 = 512 << 20;
const STORED: u16 = 0;
const DEFLATE: u16 = 8;

/// One file, compressed.
struct Packed {
    method: u16,
    crc: u32,
    size: u64,
    data: Vec<u8>,
}

/// What the writer needs to know about a written entry (for the central directory).
#[derive(Clone)]
struct Written {
    name: Vec<u8>,
    method: u16,
    crc: u32,
    size: u64,
    packed: u64,
    offset: u64,
    dos: (u16, u16),
    unix: Option<u32>,
    is_dir: bool,
    /// The local header was written with the ZIP64 extra field (streamed files always are), so its
    /// length is 20 bytes more than the sizes alone would need.
    local64: bool,
}

fn dos_time(t: Option<SystemTime>) -> (u16, u16) {
    match t.and_then(timeconv::systemtime_to_local_fields) {
        Some((y, mo, d, h, mi, s)) if y >= 1980 => {
            let y = (y - 1980).min(127);
            ((u16::from(h) << 11) | (u16::from(mi) << 5) | (u16::from(s) / 2), (y << 9) | (u16::from(mo) << 5) | u16::from(d))
        }
        _ => (0, (1 << 5) | 1), // 1980-01-01
    }
}

fn unix_secs(t: Option<SystemTime>) -> Option<u32> {
    t?.duration_since(SystemTime::UNIX_EPOCH).ok().and_then(|d| u32::try_from(d.as_secs()).ok())
}

/// Reads and compresses one file in memory (stored when Deflate doesn't help).
fn pack(item: &Item, level: u32) -> Result<Packed> {
    let path = &item.path;
    // A file growing after the walk must not bypass the pool's memory reservation.
    let mut raw = Vec::with_capacity(item.size as usize);
    File::open(path).and_then(|f| f.take(item.size + 1).read_to_end(&mut raw))
        .with_context(|| format!("Dosya okunamadı: {}", path.display()))?;
    super::check_source(item, raw.len() as u64)?;
    let crc = crc32fast::hash(&raw);
    let size = raw.len() as u64;
    if level == 0 || raw.is_empty() {
        return Ok(Packed { method: STORED, crc, size, data: raw });
    }
    let mut enc = DeflateEncoder::new(Vec::with_capacity(raw.len() / 2 + 64), Compression::new(level.min(9)));
    enc.write_all(&raw)?;
    let data = enc.finish()?;
    if data.len() as u64 >= size {
        Ok(Packed { method: STORED, crc, size, data: raw })
    } else {
        Ok(Packed { method: DEFLATE, crc, size, data })
    }
}

/// Hands out work in item order, with memory reserved in that order.
struct Dispatch {
    next: usize,
    reserved: u64,
}

struct Pool<'a, T> {
    items: &'a [Item],
    work: &'a (dyn Fn(&Item) -> Result<T> + Sync),
    dispatch: Mutex<Dispatch>,
    room: Condvar,
    done: Mutex<BTreeMap<usize, Result<T>>>,
    ready: Condvar,
    stop: AtomicBool,
}

impl<'a, T> Pool<'a, T> {
    fn new(items: &'a [Item], work: &'a (dyn Fn(&Item) -> Result<T> + Sync)) -> Self {
        Pool {
            items,
            work,
            dispatch: Mutex::new(Dispatch { next: 0, reserved: 0 }),
            room: Condvar::new(),
            done: Mutex::new(BTreeMap::new()),
            ready: Condvar::new(),
            stop: AtomicBool::new(false),
        }
    }

    fn in_memory(&self, i: usize) -> bool {
        let it = &self.items[i];
        !it.is_dir && it.size <= IN_MEMORY
    }

    /// Memory reserved while item `i`'s result waits to be written: twice its size (a sealed
    /// one-entry archive's vector can grow to twice its length), a little for Deflate's slight
    /// growth, and a fixed allowance for headers, salt, MAC and the map node. Without the fixed
    /// part a million empty files would reserve two bytes each and pile up in `done` past
    /// [`BUDGET`] (review fix).
    fn need(&self, i: usize) -> u64 {
        let size = self.items[i].size;
        size.max(1) * 2 + size / 512 + 4096
    }

    fn worker(&self) {
        loop {
            // take the next in-memory file, once its memory fits (or nothing else is held)
            let i = {
                let mut d = self.dispatch.lock().unwrap();
                loop {
                    if self.stop.load(Ordering::Relaxed) {
                        return;
                    }
                    while d.next < self.items.len() && !self.in_memory(d.next) {
                        d.next += 1;
                    }
                    if d.next >= self.items.len() {
                        return;
                    }
                    let need = self.need(d.next);
                    if d.reserved == 0 || d.reserved + need <= BUDGET {
                        d.reserved += need;
                        d.next += 1;
                        break d.next - 1;
                    }
                    d = self.room.wait(d).unwrap();
                }
            };
            let r = (self.work)(&self.items[i]);
            self.done.lock().unwrap().insert(i, r);
            self.ready.notify_all();
        }
    }

    fn shutdown(&self) {
        // Synchronize with room.wait so cancellation cannot lose the last wakeup.
        let _guard = self.dispatch.lock().unwrap();
        self.stop.store(true, Ordering::Relaxed);
        self.room.notify_all();
    }

    fn release(&self, i: usize) {
        let need = self.need(i);
        let mut d = self.dispatch.lock().unwrap();
        d.reserved = d.reserved.saturating_sub(need);
        drop(d);
        self.room.notify_all();
    }

    /// Waits for item `i`'s result, polling `cancelled` meanwhile.
    fn take(&self, i: usize, cancelled: &dyn Fn() -> bool) -> Option<Result<T>> {
        let mut done = self.done.lock().unwrap();
        loop {
            if let Some(r) = done.remove(&i) {
                return Some(r);
            }
            if cancelled() {
                return None;
            }
            done = self.ready.wait_timeout(done, std::time::Duration::from_millis(25)).unwrap().0;
        }
    }
}

/// Counts bytes written (the output position, for header offsets).
struct Out<W: Write + Seek> {
    w: W,
    pos: u64,
}

impl<W: Write + Seek> Out<W> {
    fn put(&mut self, b: &[u8]) -> io::Result<()> {
        self.w.write_all(b)?;
        self.pos += b.len() as u64;
        Ok(())
    }
}

/// Little-endian field writer.
#[derive(Default)]
struct Le(Vec<u8>);

impl Le {
    fn u16(&mut self, v: u16) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u32(&mut self, v: u32) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn u64(&mut self, v: u64) -> &mut Self {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }
    fn bytes(&mut self, v: &[u8]) -> &mut Self {
        self.0.extend_from_slice(v);
        self
    }
}

const U32_MAX: u64 = 0xFFFF_FFFF;

/// "UT" extra field with the modification time.
fn ut_extra(unix: Option<u32>) -> Vec<u8> {
    match unix {
        Some(t) => {
            let mut e = Le::default();
            e.u16(0x5455).u16(5).bytes(&[1]).u32(t);
            e.0
        }
        None => Vec::new(),
    }
}

/// Local header. `zip64`: sizes go in a ZIP64 extra field (0xFFFFFFFF in the header).
fn local_header(w: &Written, zip64: bool) -> Vec<u8> {
    let mut extra = ut_extra(w.unix);
    let (s32, p32) = if zip64 {
        let mut z = Le::default();
        z.u16(1).u16(16).u64(w.size).u64(w.packed);
        extra.extend_from_slice(&z.0);
        (U32_MAX as u32, U32_MAX as u32)
    } else {
        (w.size as u32, w.packed as u32)
    };
    let mut h = Le::default();
    h.u32(0x0403_4b50)
        .u16(if zip64 { 45 } else { 20 })
        .u16(1 << 11)
        .u16(w.method)
        .u16(w.dos.0)
        .u16(w.dos.1)
        .u32(w.crc)
        .u32(p32)
        .u32(s32)
        .u16(w.name.len() as u16)
        .u16(extra.len() as u16)
        .bytes(&w.name)
        .bytes(&extra);
    h.0
}

fn central_entry(w: &Written, force64: bool) -> Vec<u8> {
    let mut z = Le::default();
    let big_size = force64 || w.size >= U32_MAX;
    let big_packed = force64 || w.packed >= U32_MAX;
    let big_off = force64 || w.offset >= U32_MAX;
    if big_size {
        z.u64(w.size);
    }
    if big_packed {
        z.u64(w.packed);
    }
    if big_off {
        z.u64(w.offset);
    }
    let mut extra = ut_extra(w.unix);
    let zip64 = !z.0.is_empty();
    if zip64 {
        let mut x = Le::default();
        x.u16(1).u16(z.0.len() as u16).bytes(&z.0);
        extra.extend_from_slice(&x.0);
    }
    let pick = |big: bool, v: u64| if big { U32_MAX as u32 } else { v as u32 };
    let mut h = Le::default();
    h.u32(0x0201_4b50)
        .u16(45) // made by: MS-DOS, spec 4.5
        .u16(if zip64 { 45 } else { 20 })
        .u16(1 << 11)
        .u16(w.method)
        .u16(w.dos.0)
        .u16(w.dos.1)
        .u32(w.crc)
        .u32(pick(big_packed, w.packed))
        .u32(pick(big_size, w.size))
        .u16(w.name.len() as u16)
        .u16(extra.len() as u16)
        .u16(0)
        .u16(0)
        .u16(0)
        .u32(if w.is_dir { 0x10 } else { 0x20 })
        .u32(pick(big_off, w.offset))
        .bytes(&w.name)
        .bytes(&extra);
    h.0
}

/// Writes `items` as a ZIP to `part`. `force64` (tests) writes every ZIP64 record.
pub(crate) fn write(items: &[Item], file: File, part: &Path, level: u32, ctx: &mut CompressCtx, force64: bool) -> Result<()> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 32);
    let pack_one = |item: &Item| pack(item, level);
    let pool = Pool::new(items, &pack_one);
    let mut out = Out { w: BufWriter::with_capacity(1 << 20, file), pos: 0 };
    let mut written: Vec<Written> = Vec::with_capacity(items.len());
    let res = std::thread::scope(|s| -> Result<()> {
        for _ in 0..threads {
            s.spawn(|| pool.worker());
        }
        let r = (|| -> Result<()> {
            for (i, item) in items.iter().enumerate() {
                if (ctx.cancelled)() {
                    ctx.was_cancelled = true;
                    bail!("iptal");
                }
                let name = if item.is_dir { format!("{}/", item.name.trim_end_matches('/')) } else { item.name.clone() };
                let mut w = Written {
                    name: name.into_bytes(),
                    method: STORED,
                    crc: 0,
                    size: 0,
                    packed: 0,
                    offset: out.pos,
                    dos: dos_time(item.mtime),
                    unix: unix_secs(item.mtime),
                    is_dir: item.is_dir,
                    local64: false,
                };
                ctx.current = item.name.clone();
                if item.is_dir {
                    out.put(&local_header(&w, force64))?;
                } else if pool.in_memory(i) {
                    let Some(p) = pool.take(i, ctx.cancelled) else {
                        ctx.was_cancelled = true;
                        bail!("iptal");
                    };
                    let p = p?;
                    (w.method, w.crc, w.size, w.packed) = (p.method, p.crc, p.size, p.data.len() as u64);
                    let zip64 = force64 || w.size >= U32_MAX || w.packed >= U32_MAX;
                    out.put(&local_header(&w, zip64))?;
                    out.put(&p.data).with_context(|| format!("Yazılamadı: {}", part.display()))?;
                    drop(p);
                    pool.release(i);
                    ctx.done += w.size;
                } else {
                    stream_big(&mut out, &mut w, item, level, ctx)?;
                }
                ctx.emit(false);
                written.push(w);
            }
            Ok(())
        })();
        // workers stop at their next file (after an error / cancel), or ran out of work
        pool.shutdown();
        r
    });
    res?;
    // central directory
    let cd_start = out.pos;
    for w in &written {
        out.put(&central_entry(w, force64))?;
    }
    let cd_size = out.pos - cd_start;
    let n = written.len() as u64;
    if force64 || n >= 0xFFFF || cd_start >= U32_MAX || cd_size >= U32_MAX {
        let z64 = out.pos;
        let mut e = Le::default();
        e.u32(0x0606_4b50).u64(44).u16(45).u16(45).u32(0).u32(0).u64(n).u64(n).u64(cd_size).u64(cd_start);
        e.u32(0x0706_4b50).u32(0).u64(z64).u32(1);
        out.put(&e.0)?;
    }
    let mut e = Le::default();
    let c16 = |v: u64| if force64 || v >= 0xFFFF { 0xFFFF } else { v as u16 };
    let c32 = |v: u64| if force64 || v >= U32_MAX { U32_MAX as u32 } else { v as u32 };
    e.u32(0x0605_4b50).u16(0).u16(0).u16(c16(n)).u16(c16(n)).u32(c32(cd_size)).u32(c32(cd_start)).u16(0);
    out.put(&e.0)?;
    out.w.flush()?;
    Ok(())
}

/// A big file: Deflate-streamed by the writer, then its local header patched in place.
fn stream_big<W: Write + Seek>(out: &mut Out<W>, w: &mut Written, item: &Item, level: u32, ctx: &mut CompressCtx) -> Result<()> {
    // ZIP64 header layout from the start, so the patch has room for any size
    w.method = if level == 0 { STORED } else { DEFLATE };
    w.local64 = true;
    let header = local_header(w, true);
    out.put(&header)?;
    let data_start = out.pos;
    let mut src = File::open(&item.path).with_context(|| format!("Dosya açılamadı: {}", item.path.display()))?;
    let mut crc = crc32fast::Hasher::new();
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0u64;
    let mut feed = |sink: &mut dyn Write| -> Result<()> {
        loop {
            if (ctx.cancelled)() {
                ctx.was_cancelled = true;
                bail!("iptal");
            }
            let k = src.read(&mut buf).with_context(|| format!("Okunamadı: {}", item.path.display()))?;
            if k == 0 {
                return Ok(());
            }
            crc.update(&buf[..k]);
            sink.write_all(&buf[..k])?;
            size += k as u64;
            ctx.done += k as u64;
            ctx.emit(false);
        }
    };
    if level == 0 {
        feed(&mut out.w)?;
    } else {
        let mut enc = crate::pardeflate::ParDeflate::new(&mut out.w, level);
        feed(&mut enc)?;
        enc.finish()?;
    }
    // where the encoder stopped = the end of the data
    out.w.flush()?;
    let end = out.w.seek(SeekFrom::Current(0))?;
    out.pos = end;
    (w.crc, w.size, w.packed) = (crc.finalize(), size, end - data_start);
    let patched = local_header(w, true);
    debug_assert_eq!(patched.len(), header.len());
    out.w.seek(SeekFrom::Start(w.offset))?;
    out.w.write_all(&patched)?;
    out.w.seek(SeekFrom::Start(end))?;
    Ok(())
}

/// A ZIP with WinZip AES-256: the pool seals small files alone, this thread merges them in order.
pub(crate) fn write_aes(items: &[Item], file: File, part: &Path, level: u32, password: &str, ctx: &mut CompressCtx) -> Result<()> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 32);
    let seal_one = |item: &Item| seal(item, level, password);
    let pool = Pool::new(items, &seal_one);
    let mut zw = zip::ZipWriter::new(BufWriter::with_capacity(crate::CHUNK, file));
    std::thread::scope(|s| -> Result<()> {
        for _ in 0..threads {
            s.spawn(|| pool.worker());
        }
        let r = (|| -> Result<()> {
            for (i, item) in items.iter().enumerate() {
                ctx.current = item.name.clone();
                if !pool.in_memory(i) {
                    // a big file reports its own bytes while it streams; a folder is just emitted once
                    crate::zip_put(&mut zw, item, level, Some(password), ctx)?;
                    ctx.emit(false);
                    continue;
                }
                if (ctx.cancelled)() {
                    ctx.was_cancelled = true;
                    bail!("iptal");
                }
                let Some(sealed) = pool.take(i, ctx.cancelled) else {
                    ctx.was_cancelled = true;
                    bail!("iptal");
                };
                let (one, size) = sealed?;
                // its local header and data are copied as they are
                zw.merge_archive(zip::ZipArchive::new(io::Cursor::new(one))?)?;
                pool.release(i);
                ctx.done += size;
                ctx.emit(false);
            }
            Ok(())
        })();
        // workers stop at their next file (after an error / cancel), or ran out of work
        pool.shutdown();
        r
    })?;
    zw.finish()?.flush().with_context(|| format!("Yazılamadı: {}", part.display()))?;
    Ok(())
}

/// One file as a one-entry archive in memory, with a salt of its own; and the bytes read.
fn seal(item: &Item, level: u32, password: &str) -> Result<(Vec<u8>, u64)> {
    let src = File::open(&item.path).with_context(|| format!("Dosya açılamadı: {}", item.path.display()))?;
    let mut zw = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    zw.start_file(item.name.clone(), crate::zip_options(item, level).with_aes_encryption(zip::AesMode::Aes256, password))?;
    // no bigger than the walk saw: a file growing now must not bypass the pool's memory reservation
    let mut reader = io::BufReader::with_capacity(crate::CHUNK, src.take(item.size + 1));
    let n = io::copy(&mut reader, &mut zw).with_context(|| format!("Eklenemedi: {}", item.path.display()))?;
    super::check_source(item, n)?;
    Ok((zw.finish()?.into_inner(), n))
}

// ------------------------------------------------- SF-025: independent archives under a limit

/// One archive of a limited run: the reserved file, the entries written so far and the exact number
/// of bytes its central directory will take.
struct Part {
    dest: PathBuf,
    part: PathBuf,
    out: Out<BufWriter<File>>,
    written: Vec<Written>,
    /// Sum of the central directory records of `written` (their exact lengths).
    cd: u64,
    /// Names already in this archive (a folder may be added again by [`roll`]).
    names: HashSet<Vec<u8>>,
    files: usize,
    dirs: usize,
    bytes: u64,
    max: u64,
}

impl Drop for Part {
    /// Only `finish` gives a part its final name; anything still here was cancelled or failed and
    /// must never be left behind as an archive.
    fn drop(&mut self) {
        if !self.part.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.part);
        }
    }
}

/// The exact bytes an entry takes outside its data: its local header and its central directory
/// record. `central_entry` decides the ZIP64 fields from the sizes and the offset, so the sum of
/// these lengths is the central directory the archive will really have.
fn cost(w: &Written) -> (u64, u64) {
    let zip64 = w.local64 || w.size >= U32_MAX || w.packed >= U32_MAX;
    (local_header(w, zip64).len() as u64, central_entry(w, false).len() as u64)
}

/// Bytes of the end records: the ZIP64 end of central directory and its locator when the counts or
/// offsets need them, plus the plain end record.
fn tail(pos: u64, cd: u64, entries: u64) -> u64 {
    if entries >= 0xFFFF || pos >= U32_MAX || cd >= U32_MAX { 98 } else { 22 }
}

impl Part {
    fn open(index: usize, part_name: &dyn Fn(usize) -> PathBuf, max: u64) -> Result<Part> {
        let (dest, part, file) = super::reserve_archive(&part_name(index), false)?;
        Ok(Part {
            dest,
            part,
            out: Out { w: BufWriter::with_capacity(1 << 20, file), pos: 0 },
            written: Vec::new(),
            cd: 0,
            names: HashSet::new(),
            files: 0,
            dirs: 0,
            bytes: 0,
            max,
        })
    }

    /// Whether an entry that takes `local` bytes of local header, `data` bytes of data and `central`
    /// bytes of central directory still keeps the finished archive within `max`.
    fn fits(&self, local: u64, data: u64, central: u64, max: u64) -> bool {
        let pos = self.out.pos + local + data;
        let cd = self.cd + central;
        pos + cd + tail(pos, cd, self.written.len() as u64 + 1) <= max
    }

    /// The size the archive would have if it were closed right now, with `central` more bytes of
    /// central directory (for an entry already written into it).
    fn size_with(&self, central: u64) -> u64 {
        let cd = self.cd + central;
        self.out.pos + cd + tail(self.out.pos, cd, self.written.len() as u64 + 1)
    }

    /// Drops everything written from `at` on (a big file that turned out not to fit).
    fn truncate(&mut self, at: u64) -> Result<()> {
        self.out.w.flush()?;
        self.out.w.get_ref().set_len(at)?;
        self.out.w.seek(SeekFrom::Start(at))?;
        self.out.pos = at;
        Ok(())
    }

    /// Writes the central directory and the end records, then gives the file its final name. A name
    /// taken in the meantime is never replaced (`publish_new`). Called once per part: by `finish`,
    /// or by [`stop`] to keep a part that already holds files.
    fn publish(&mut self) -> Result<CompressStats> {
        let cd_start = self.out.pos;
        for w in &self.written {
            let record = central_entry(w, false);
            self.out.put(&record)?;
        }
        let cd_size = self.out.pos - cd_start;
        let n = self.written.len() as u64;
        if n >= 0xFFFF || cd_start >= U32_MAX || cd_size >= U32_MAX {
            let z64 = self.out.pos;
            let mut e = Le::default();
            e.u32(0x0606_4b50).u64(44).u16(45).u16(45).u32(0).u32(0).u64(n).u64(n).u64(cd_size).u64(cd_start);
            e.u32(0x0706_4b50).u32(0).u64(z64).u32(1);
            self.out.put(&e.0)?;
        }
        let mut e = Le::default();
        let c16 = |v: u64| if v >= 0xFFFF { 0xFFFF } else { v as u16 };
        let c32 = |v: u64| if v >= U32_MAX { U32_MAX as u32 } else { v as u32 };
        e.u32(0x0605_4b50).u16(0).u16(0).u16(c16(n)).u16(c16(n)).u32(c32(cd_size)).u32(c32(cd_start)).u16(0);
        self.out.put(&e.0)?;
        self.out.w.flush()?;
        let archive_bytes = self.out.w.get_ref().metadata()?.len();
        if archive_bytes != self.out.pos || archive_bytes > self.max {
            bail!("Arşiv boyutu: {}", self.dest.display());
        }
        let dest = std::mem::take(&mut self.dest);
        super::publish_new(&self.part, &dest).with_context(|| format!("Arşiv kaydedilemedi: {}", dest.display()))?;
        self.part.clear();
        Ok(CompressStats { path: dest, files: self.files as u64, dirs: self.dirs as u64, bytes: self.bytes, archive_bytes })
    }

    /// Closes the part for good: the last archive of a run.
    fn finish(mut self) -> Result<CompressStats> {
        self.publish()
    }
}

/// Keeps the part that is open when a run stops because a file cannot fit anywhere: one that already
/// holds files is closed and published, so the work done so far is not lost. A part with only
/// folders is dropped (the next archive would write those folders again).
fn stop(part: &mut Part, parts: &mut Vec<CompressStats>) -> Result<()> {
    if part.files > 0 {
        parts.push(part.publish()?);
    }
    Ok(())
}

/// The folder entry written for `name` at `offset`: one place for the prediction ([`dir_fits`],
/// [`fits_fresh`]) and the real entry ([`put_dir`]), so the two can never disagree about the
/// modification-time field or the name's trailing slash.
fn dir_entry(name: &str, mtime: Option<SystemTime>, offset: u64) -> Written {
    Written {
        name: format!("{}/", name.trim_end_matches('/')).into_bytes(),
        method: STORED,
        crc: 0,
        size: 0,
        packed: 0,
        offset,
        dos: dos_time(mtime),
        unix: unix_secs(mtime),
        is_dir: true,
        local64: false,
    }
}

/// Whether a fresh archive holding the folders above `item` and `w` would stay within `max`. When
/// this is false no later archive can take the entry either, so the run stops instead of trying.
fn fits_fresh(w: &Written, item: &Item, max: u64) -> bool {
    let mut pos = 0u64;
    let mut cd = 0u64;
    let mut n = 0u64;
    for (name, mtime) in super::ancestors(item) {
        let d = dir_entry(&name, mtime, pos);
        let (local, central) = cost(&d);
        pos += local;
        cd += central;
        n += 1;
    }
    let at = Written { offset: pos, ..w.clone() };
    let (local, central) = cost(&at);
    pos += local + at.packed;
    cd += central;
    pos + cd + tail(pos, cd, n + 1) <= max
}

/// Whether the folder entry `name` still fits in the open archive (a folder that is already there
/// always does: [`put_dir`] writes nothing for it).
fn dir_fits(part: &Part, name: &str, mtime: Option<SystemTime>, max: u64) -> bool {
    let w = dir_entry(name, mtime, part.out.pos);
    if part.names.contains(&w.name) {
        return true;
    }
    let (local, central) = cost(&w);
    part.fits(local, 0, central, max)
}

/// Writes one folder entry. Empty folders are kept, and [`roll`] writes the folders above a file
/// again into the archive that starts with it, so every archive opens with the same relative paths.
fn put_dir(part: &mut Part, name: &str, mtime: Option<SystemTime>, max: u64) -> Result<()> {
    let w = dir_entry(name, mtime, part.out.pos);
    if part.names.contains(&w.name) {
        return Ok(());
    }
    let (local, central) = cost(&w);
    if !part.fits(local, 0, central, max) {
        bail!("Klasör arşiv sınırına sığmıyor: {}", name.trim_end_matches('/'));
    }
    part.out.put(&local_header(&w, false))?;
    part.cd += central;
    part.names.insert(w.name.clone());
    part.written.push(w);
    part.dirs += 1;
    Ok(())
}

/// Closes the current archive and opens the next one. `file`: the file that will open it; the
/// folders above it are written first, so an archive whose first file is deep in a tree still
/// carries its paths.
fn roll(part: &mut Part, parts: &mut Vec<CompressStats>, part_name: &dyn Fn(usize) -> PathBuf, file: &Item, max: u64) -> Result<()> {
    let next = Part::open(parts.len() + 1, part_name, max)?;
    let old = std::mem::replace(part, next);
    parts.push(old.finish()?);
    for (name, mtime) in super::ancestors(file) {
        put_dir(part, &name, mtime, max)?;
    }
    Ok(())
}

/// [`write`] with limits (SF-025): fills an archive until the next file would pass `limits.max_files`
/// or the finished archive would pass `limits.max_bytes`, then starts the next one.
///
/// Every file is compressed once: the pool packs them ahead in item order, and an archive boundary
/// only changes where the packed bytes go. Only a file too big to be held in memory (over 64 MiB) is
/// streamed into the current archive, so one that turns out not to fit is written a second time into
/// the next one — at most one such file per boundary.
pub(crate) fn write_split(
    items: &[Item],
    part_name: &dyn Fn(usize) -> PathBuf,
    level: u32,
    limits: SplitLimits,
    ctx: &mut CompressCtx,
) -> Result<Vec<CompressStats>> {
    let max = limits.max_bytes.unwrap_or(u64::MAX);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 32);
    let pack_one = |item: &Item| pack(item, level);
    let pool = Pool::new(items, &pack_one);
    let mut parts: Vec<CompressStats> = Vec::new();
    let mut part = Part::open(0, part_name, max)?;
    let res = std::thread::scope(|s| -> Result<()> {
        for _ in 0..threads {
            s.spawn(|| pool.worker());
        }
        let r = (|| -> Result<()> {
            for (i, item) in items.iter().enumerate() {
                if (ctx.cancelled)() {
                    ctx.was_cancelled = true;
                    bail!("iptal");
                }
                ctx.current = item.name.clone();
                if item.is_dir {
                    // A directory-only archive can fill up too. Do not publish a useless
                    // prefix if even a fresh archive cannot contain this path.
                    if !part.written.is_empty() && !dir_fits(&part, &item.name, item.mtime, max) {
                        if !fits_fresh(&dir_entry(&item.name, item.mtime, 0), item, max) {
                            bail!("Klasör arşiv sınırına sığmıyor: {}", item.name);
                        }
                        roll(&mut part, &mut parts, part_name, item, max)?;
                    }
                    put_dir(&mut part, &item.name, item.mtime, max)?;
                    ctx.emit(false);
                    continue;
                }
                // a file count limit starts the next archive before this file
                if limits.max_files.is_some_and(|m| part.files >= m) {
                    roll(&mut part, &mut parts, part_name, item, max)?;
                }
                let name = item.name.clone().into_bytes();
                let (w, central) = if pool.in_memory(i) {
                    let Some(p) = pool.take(i, ctx.cancelled) else {
                        ctx.was_cancelled = true;
                        bail!("iptal");
                    };
                    let p = p?;
                    let mut w = Written {
                        name,
                        method: p.method,
                        crc: p.crc,
                        size: p.size,
                        packed: p.data.len() as u64,
                        offset: part.out.pos,
                        dos: dos_time(item.mtime),
                        unix: unix_secs(item.mtime),
                        is_dir: false,
                        local64: false,
                    };
                    let (mut local, mut central) = cost(&w);
                    if !part.fits(local, w.packed, central, max) {
                        if !fits_fresh(&w, item, max) {
                            // no archive can hold it: keep what is complete and name the file
                            stop(&mut part, &mut parts)?;
                            bail!("{}", super::too_big_message(&item.name, w.size, max));
                        }
                        // the packed bytes are still here: the file is not compressed a second time
                        roll(&mut part, &mut parts, part_name, item, max)?;
                        w.offset = part.out.pos;
                        (local, central) = cost(&w);
                        if !part.fits(local, w.packed, central, max) {
                            stop(&mut part, &mut parts)?;
                            bail!("{}", super::too_big_message(&item.name, w.size, max));
                        }
                    }
                    let zip64 = w.local64 || w.size >= U32_MAX || w.packed >= U32_MAX;
                    part.out.put(&local_header(&w, zip64))?;
                    part.out.put(&p.data).with_context(|| format!("Yazılamadı: {}", item.path.display()))?;
                    ctx.done += w.size;
                    drop(p);
                    pool.release(i);
                    (w, central)
                } else {
                    // a big file: its packed size is only known once it has been written
                    let stored = Written {
                        name,
                        method: STORED,
                        crc: 0,
                        size: item.size,
                        packed: item.size,
                        offset: part.out.pos,
                        dos: dos_time(item.mtime),
                        unix: unix_secs(item.mtime),
                        is_dir: false,
                        local64: true,
                    };
                    let (local, central) = cost(&stored);
                    if level == 0 && !part.fits(local, stored.packed, central, max) && !fits_fresh(&stored, item, max) {
                        stop(&mut part, &mut parts)?;
                        bail!("{}", super::too_big_message(&item.name, item.size, max));
                    }
                    // no room for even an empty entry: the file starts the next archive
                    if !part.fits(local, if level == 0 { stored.packed } else { 0 }, central, max) && part.files > 0 {
                        roll(&mut part, &mut parts, part_name, item, max)?;
                    }
                    let mut w = Written { offset: part.out.pos, ..stored };
                    let start = part.out.pos;
                    stream_big(&mut part.out, &mut w, item, level, ctx)?;
                    super::check_source(item, w.size)?;
                    let (_, central) = cost(&w);
                    if part.size_with(central) > max {
                        part.truncate(start)?;
                        ctx.done = ctx.done.saturating_sub(w.size);
                        if !fits_fresh(&w, item, max) {
                            stop(&mut part, &mut parts)?;
                            bail!("{}", super::too_big_message(&item.name, w.size, max));
                        }
                        // the packed bytes are gone: this one file is read and compressed again
                        roll(&mut part, &mut parts, part_name, item, max)?;
                        let start = part.out.pos;
                        w.offset = start;
                        stream_big(&mut part.out, &mut w, item, level, ctx)?;
                        super::check_source(item, w.size)?;
                        let (_, central) = cost(&w);
                        if part.size_with(central) > max {
                            part.truncate(start)?;
                            ctx.done = ctx.done.saturating_sub(w.size);
                            stop(&mut part, &mut parts)?;
                            bail!("{}", super::too_big_message(&item.name, w.size, max));
                        }
                        (w, central)
                    } else {
                        (w, central)
                    }
                };
                part.cd += central;
                part.bytes += w.size;
                part.names.insert(w.name.clone());
                part.written.push(w);
                part.files += 1;
                ctx.emit(false);
            }
            Ok(())
        })();
        // workers stop at their next file (after an error / cancel), or ran out of work
        pool.shutdown();
        r
    });
    res?;
    if (ctx.cancelled)() {
        return Err(super::Cancelled.into());
    }
    parts.push(part.finish()?);
    Ok(parts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    fn tree(root: &Path) {
        let _ = fs::remove_dir_all(root);
        fs::create_dir_all(root.join("alt klasör/boş")).unwrap();
        fs::write(root.join("şiir.txt"), "Gökyüzü ışıl ışıl
".repeat(500)).unwrap();
        fs::write(root.join("boş.dat"), b"").unwrap();
        let rnd: Vec<u8> = (0..300_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8).collect();
        fs::write(root.join("alt klasör/büyük-rastgele.bin"), &rnd).unwrap(); // > test threshold: streamed
        for i in 0..200 {
            fs::write(root.join(format!("alt klasör/f{i:03}.txt")), format!("satır {i}
").repeat(i + 1)).unwrap();
        }
    }

    fn items(root: &Path) -> Vec<Item> {
        super::super::collect(&[root.to_path_buf()], &[]).unwrap()
    }

    fn ctx<'a>(p: &'a mut dyn FnMut(super::super::Progress), c: &'a dyn Fn() -> bool) -> CompressCtx<'a> {
        CompressCtx { progress: p, cancelled: c, done: 0, total: 0, last_emit: 0, was_cancelled: false, current: String::new() }
    }

    /// Reads the archive back with the zip crate (an independent reader) and compares.
    fn check(arch: &Path, root: &Path) {
        let mut za = zip::ZipArchive::new(fs::File::open(arch).unwrap()).unwrap();
        let base = root.file_name().unwrap().to_string_lossy().into_owned();
        let mut files = 0;
        for i in 0..za.len() {
            let mut f = za.by_index(i).unwrap();
            let name = f.name().unwrap().to_string();
            let on_disk = root.parent().unwrap().join(name.trim_end_matches('/'));
            if f.is_dir() {
                assert!(on_disk.is_dir(), "{name}");
                continue;
            }
            let mut got = Vec::new();
            f.read_to_end(&mut got).unwrap();
            assert_eq!(got, fs::read(&on_disk).unwrap(), "{name}");
            assert!(name.starts_with(&base));
            files += 1;
        }
        assert_eq!(files, 203);
        // and with our own reader (rarchive), through extract
        let out = arch.with_extension("out");
        let _ = fs::remove_dir_all(&out);
        super::super::extract(arch, &out, &mut |_| {}, &|| false).unwrap();
        let a = out.join(&base).join("alt klasör/büyük-rastgele.bin");
        assert_eq!(fs::read(a).unwrap(), fs::read(root.join("alt klasör/büyük-rastgele.bin")).unwrap());
        assert!(out.join(&base).join("alt klasör/boş").is_dir());
        let _ = fs::remove_dir_all(&out);
    }

    fn base(tag: &str) -> PathBuf {
        let b = std::env::temp_dir().join(format!("rf-zipwrite-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&b);
        fs::create_dir_all(&b).unwrap();
        b
    }

    #[test]
    fn writes_a_zip_both_readers_accept() {
        let b = base("plain");
        let root = b.join("kaynak");
        tree(&root);
        for level in [0, 1, 6, 9] {
            let arch = b.join(format!("a{level}.zip"));
            let (mut p, c) = (|_| {}, || false);
            write(&items(&root), File::create_new(&arch).unwrap(), &arch, level, &mut ctx(&mut p, &c), false).unwrap();
            check(&arch, &root);
        }
        let _ = fs::remove_dir_all(&b);
    }

    #[test]
    fn sf025_zip64_count_boundary() {
        let b = base("sf025-count64");
        let names = |i| b.join(format!("{i}.zip"));
        let mut part = Part::open(0, &names, u64::MAX).unwrap();
        for i in 0..65534 {
            put_dir(&mut part, &format!("d{i}"), None, u64::MAX).unwrap();
        }
        let (local, central) = cost(&dir_entry("last", None, part.out.pos));
        let exact = part.out.pos + local + part.cd + central + 98;
        assert!(!dir_fits(&part, "last", None, exact - 1));
        put_dir(&mut part, "last", None, exact).unwrap();
        let stats = part.finish().unwrap();
        assert_eq!(stats.archive_bytes, exact);
        assert_eq!(zip::ZipArchive::new(File::open(stats.path).unwrap()).unwrap().len(), 65535);
        assert_eq!(tail(U32_MAX, 0, 1), 98);
        assert_eq!(tail(0, U32_MAX, 1), 98);
        std::fs::remove_dir_all(b).unwrap();
    }

    #[test]
    fn zip64_records_are_readable() {
        let b = base("z64");
        let root = b.join("kaynak");
        tree(&root);
        let arch = b.join("z64.zip");
        let (mut p, c) = (|_| {}, || false);
        write(&items(&root), File::create_new(&arch).unwrap(), &arch, 6, &mut ctx(&mut p, &c), true).unwrap();
        check(&arch, &root);
        let _ = fs::remove_dir_all(&b);
    }

    #[test]
    fn cancel_stops_cleanly() {
        let b = base("cancel");
        let root = b.join("kaynak");
        tree(&root);
        let arch = b.join("c.zip");
        let n = std::cell::Cell::new(0);
        let (mut p, c) = (|_| {}, || {
            n.set(n.get() + 1);
            n.get() > 20
        });
        let mut cx = ctx(&mut p, &c);
        assert!(write(&items(&root), File::create_new(&arch).unwrap(), &arch, 6, &mut cx, false).is_err());
        assert!(cx.was_cancelled);
        let _ = fs::remove_dir_all(&b);
    }

    const PW: &str = "gizli şifre ✓";

    /// [`write_aes`] into `arch` itself.
    fn write_aes_at(items: &[Item], arch: &Path, level: u32, cx: &mut CompressCtx) -> Result<()> {
        write_aes(items, File::create_new(arch).unwrap(), arch, level, PW, cx)
    }

    /// The zip crate writing every entry itself, one after the other.
    fn write_aes_alone(items: &[Item], arch: &Path, level: u32) {
        let (mut p, c) = (|_| {}, || false);
        let mut cx = ctx(&mut p, &c);
        let mut zw = zip::ZipWriter::new(BufWriter::new(fs::File::create(arch).unwrap()));
        for item in items {
            crate::zip_put(&mut zw, item, level, Some(PW), &mut cx).unwrap();
        }
        zw.finish().unwrap().flush().unwrap();
    }

    /// The archive is the zip crate's own, byte for byte, but for each entry's salted data.
    #[test]
    fn aes_is_what_the_zip_crate_writes_alone() {
        let b = base("aes-same");
        let root = b.join("kaynak");
        tree(&root);
        // incompressible and under the test threshold: sealed on the pool
        let rnd: Vec<u8> = (0..100_000u32).map(|i| (i.wrapping_mul(2246822519).rotate_left(13) >> 7) as u8).collect();
        fs::write(root.join("rastgele küçük.bin"), &rnd[..40_000]).unwrap();
        // over it, streamed between sealed files
        fs::write(root.join("zz büyük.bin"), &rnd).unwrap();
        let items = items(&root);
        let z = items.iter().position(|i| i.name.ends_with("zz büyük.bin")).unwrap();
        assert!(!items[z - 1].is_dir && !items[z + 1].is_dir);
        for level in [0, 5, 9] {
            let (ours, alone) = (b.join(format!("p{level}.zip")), b.join(format!("s{level}.zip")));
            let (mut p, c) = (|_| {}, || false);
            write_aes_at(&items, &ours, level, &mut ctx(&mut p, &c)).unwrap();
            write_aes_alone(&items, &alone, level);
            let (x, y) = (fs::read(&ours).unwrap(), fs::read(&alone).unwrap());
            assert_eq!(x.len(), y.len(), "level {level}");
            let mut zx = zip::ZipArchive::new(io::Cursor::new(&x)).unwrap();
            let mut zy = zip::ZipArchive::new(io::Cursor::new(&y)).unwrap();
            assert_eq!(zx.len(), items.len());
            let (mut mx, mut my) = (x.clone(), y.clone());
            let mut salts = std::collections::HashSet::new();
            for i in 0..zx.len() {
                let (fx, fy) = (zx.by_index_raw(i).unwrap(), zy.by_index_raw(i).unwrap());
                let at = |f: &zip::read::ZipFile<_>| (f.name_raw().to_vec(), f.header_start(), f.data_start(), f.compressed_size());
                assert_eq!(at(&fx), at(&fy), "level {level}, #{i}");
                let (s, n) = (fx.data_start().unwrap() as usize, fx.compressed_size() as usize);
                if fx.encrypted() {
                    assert!(salts.insert(x[s..s + 16].to_vec()), "level {level}: salt used twice");
                    assert_ne!(x[s..s + 16], y[s..s + 16]);
                }
                mx[s..s + n].fill(0);
                my[s..s + n].fill(0);
            }
            assert_eq!(salts.len(), 205, "level {level}");
            let first = mx.iter().zip(&my).position(|(a, b)| a != b);
            assert_eq!(first, None, "level {level}: headers differ");
        }
        let _ = fs::remove_dir_all(&b);
    }

    /// Both readers open every file with the password and none with a wrong one.
    #[test]
    fn aes_reads_back_with_both_readers() {
        use zip::HasZipMetadata;
        let b = base("aes-read");
        let root = b.join("kaynak");
        tree(&root);
        let items = items(&root);
        let (arch, plain) = (b.join("p.zip"), b.join("a.zip"));
        let (mut p, c) = (|_| {}, || false);
        write_aes_at(&items, &arch, 5, &mut ctx(&mut p, &c)).unwrap();
        write(&items, File::create_new(&plain).unwrap(), &plain, 5, &mut ctx(&mut p, &c), false).unwrap();
        let names = |a: &Path| {
            let mut z = zip::ZipArchive::new(fs::File::open(a).unwrap()).unwrap();
            (0..z.len()).map(|i| z.by_index_raw(i).unwrap().name().unwrap().to_string()).collect::<Vec<_>>()
        };
        assert_eq!(names(&arch), names(&plain));

        let mut za = zip::ZipArchive::new(fs::File::open(&arch).unwrap()).unwrap();
        let mut files = 0;
        for i in 0..za.len() {
            let mut f = za.by_index_decrypt(i, PW.as_bytes()).unwrap();
            let name = f.name().unwrap().to_string();
            let on_disk = root.parent().unwrap().join(name.trim_end_matches('/'));
            if f.is_dir() {
                assert!(on_disk.is_dir(), "{name}");
                continue;
            }
            assert_eq!(f.get_metadata().aes_settings().map(|a| a.0), Some(zip::AesMode::Aes256), "{name}");
            let mut got = Vec::new();
            f.read_to_end(&mut got).unwrap();
            assert_eq!(got, fs::read(&on_disk).unwrap(), "{name}");
            files += 1;
        }
        assert_eq!(files, 203);
        for i in 0..za.len() {
            // the 2-byte check value can pass a wrong password by chance; the MAC then fails
            if let Ok(mut f) = za.by_index_decrypt(i, "gizli şifre".as_bytes()) {
                assert!(f.is_dir() || f.read_to_end(&mut Vec::new()).is_err(), "#{i}");
            }
        }

        let opts = |p: &str| crate::Options { password: Some(p.into()), ..Default::default() };
        let e = crate::check_password(&arch, &opts("gizli şifre")).unwrap_err();
        assert_eq!(e.downcast_ref::<crate::PasswordError>(), Some(&crate::PasswordError::Wrong));
        let out = b.join("out");
        assert!(crate::extract_with(&arch, &out, &opts("gizli şifre"), &mut |_| {}, &|| false).is_err());
        crate::check_password(&arch, &opts(PW)).unwrap();
        let listed = crate::list_with(&arch, &opts(PW)).unwrap();
        assert_eq!(listed.len(), items.len());
        assert!(listed.iter().all(|e| e.encrypted != e.is_dir), "{listed:?}");
        let st = crate::extract_with(&arch, &out, &opts(PW), &mut |_| {}, &|| false).unwrap();
        assert_eq!(st.files, 203);
        for item in items.iter().filter(|i| !i.is_dir) {
            assert_eq!(fs::read(out.join(&item.name)).unwrap(), fs::read(&item.path).unwrap(), "{}", item.name);
        }
        assert!(out.join("kaynak/alt klasör/boş").is_dir());
        let _ = fs::remove_dir_all(&b);
    }

    #[test]
    fn aes_cancel_stops_cleanly() {
        let b = base("aes-cancel");
        let root = b.join("kaynak");
        tree(&root);
        let arch = b.join("c.zip");
        let n = std::cell::Cell::new(0);
        let (mut p, c) = (|_| {}, || {
            n.set(n.get() + 1);
            n.get() > 20
        });
        let mut cx = ctx(&mut p, &c);
        assert!(write_aes_at(&items(&root), &arch, 6, &mut cx).is_err());
        assert!(cx.was_cancelled);
        let _ = fs::remove_dir_all(&b);
    }

    /// A file over 4 GiB (ZIP64) with small ones after it, past 4 GiB in the archive.
    #[test]
    #[ignore = "writes a 4 GiB archive"]
    fn aes_zip64_past_4_gib() {
        let b = base("aes-z64");
        let root = b.join("kaynak");
        fs::create_dir_all(root.join("sonra")).unwrap();
        // zeros without writing them: NTFS reads past a file's written data as zeros
        let big = (4u64 << 30) + 12_345;
        fs::File::create(root.join("büyük.bin")).unwrap().set_len(big).unwrap();
        for i in 0..20 {
            fs::write(root.join(format!("sonra/f{i:02}.txt")), format!("satır {i}\n").repeat(i + 1)).unwrap();
        }
        let items = items(&root);
        let arch = b.join("z64.zip");
        let (mut p, c) = (|_| {}, || false);
        write_aes_at(&items, &arch, 0, &mut ctx(&mut p, &c)).unwrap();
        assert!(fs::metadata(&arch).unwrap().len() > 4 << 30);

        let mut za = zip::ZipArchive::new(fs::File::open(&arch).unwrap()).unwrap();
        assert_eq!(za.len(), items.len());
        for item in items.iter().filter(|i| !i.is_dir) {
            let mut f = za.by_name_decrypt(&item.name, PW.as_bytes()).unwrap();
            if item.size == big {
                assert_eq!(f.size(), big);
                // to the end, where the CRC and the MAC are checked
                assert_eq!(io::copy(&mut f, &mut io::sink()).unwrap(), big);
            } else {
                assert!(f.header_start() > 4 << 30, "{}", item.name);
                let mut got = Vec::new();
                f.read_to_end(&mut got).unwrap();
                assert_eq!(got, fs::read(&item.path).unwrap(), "{}", item.name);
            }
        }
        let opts = crate::Options { password: Some(PW.into()), only: vec!["kaynak/sonra".into()], ..Default::default() };
        let out = b.join("out");
        let st = crate::extract_with(&arch, &out, &opts, &mut |_| {}, &|| false).unwrap();
        assert_eq!(st.files, 20);
        for item in items.iter().filter(|i| !i.is_dir && i.size != big) {
            assert_eq!(fs::read(out.join(&item.name)).unwrap(), fs::read(&item.path).unwrap(), "{}", item.name);
        }
        let _ = fs::remove_dir_all(&b);
    }
}
