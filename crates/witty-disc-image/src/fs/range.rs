// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Files read by range from somewhere else: the server's `readScanFile` during a scan, or an item's
//! files through `readItemFile` when it plays. The module gives a [`RangeSource`] (a few lines over
//! its host client); [`RangeFs`] makes it an [`Fs`] the engine reads like any other.
//!
//! Paths are the library's, relative and `/`-separated. A path that climbs out of the root is
//! never asked for. Nothing can be listed, so a sheet's file whose name differs only in letter case
//! is found only if the source finds it.

use super::{Entry, Fs, Meta, ReadAt, Src};
use std::{
    collections::HashMap,
    io,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex},
};

/// The most bytes one answer of the host holds.
pub const RANGE_PART: u64 = 1 << 20;

/// Small reads are served in blocks of this size, a few per file, so the many small reads of a
/// sheet or a container's header cost few round trips.
pub const RANGE_BLOCK: u64 = 64 << 10;

/// How many blocks each open file keeps.
pub const RANGE_BLOCKS: usize = 4;

/// How much must be read on from one place to the next before a file is read ahead. The few reads of
/// a sheet or a header never get there.
pub const AHEAD_AFTER: u64 = 2 * RANGE_BLOCK;

/// The most an open file holds of what it read ahead: one answer of the host. With its blocks, an open
/// file never holds more than 1.25 MiB.
pub const AHEAD_MOST: u64 = RANGE_PART;

/// A reader that skips this little is still reading on: the header, checksum or subcode of a sector.
const AHEAD_GAP: u64 = 4096;

/// The most file sizes kept.
const SIZES: usize = 256;

/// One answer: the bytes asked for (fewer only at the file's end) and the file's whole size.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RangePart {
    /// The bytes from the offset asked for.
    pub bytes: Vec<u8>,
    /// The file's size in bytes (from `Content-Range`).
    pub total: u64,
}

/// Where the bytes come from.
pub trait RangeSource: Send + Sync {
    /// Up to `len` bytes (at most [`RANGE_PART`]) of `path` from `off`; fewer only at its end, none
    /// from its end on. `path` is relative to the library and `/`-separated. A file that can't be
    /// read is [`io::ErrorKind::NotFound`].
    fn read_range(&self, path: &str, off: u64, len: u64) -> io::Result<RangePart>;

    /// A file's size when it is already known (an item's listing has them all), so that finding
    /// it costs no read. `None` when it isn't known; the file may still be there.
    fn size(&self, path: &str) -> Option<u64> {
        let _ = path;
        None
    }
}

/// The files of a [`RangeSource`] as an [`Fs`]. The engine's paths are rooted (`/Band/x.cue`).
pub struct RangeFs {
    src: Arc<dyn RangeSource>,
    sizes: Mutex<HashMap<String, u64>>,
}

impl RangeFs {
    /// Reads through `src`.
    pub fn new(src: Arc<dyn RangeSource>) -> Self {
        Self {
            src,
            sizes: Mutex::new(HashMap::new()),
        }
    }

    /// The rooted path the engine should be given for a library path, such as `Band/x.cue`.
    pub fn path_of(rel: &str) -> PathBuf {
        Path::new("/").join(rel.trim_start_matches('/'))
    }

    fn size_of(&self, rel: &str) -> io::Result<u64> {
        if let Some(n) = self.src.size(rel) {
            return Ok(n);
        }
        if let Some(&n) = self
            .sizes
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(rel)
        {
            return Ok(n);
        }
        let n = self.src.read_range(rel, 0, 1)?.total;
        let mut sizes = self.sizes.lock().unwrap_or_else(|e| e.into_inner());
        if sizes.len() >= SIZES {
            sizes.clear();
        }
        sizes.insert(rel.to_string(), n);
        Ok(n)
    }
}

/// A rooted path as the library's relative one: `.` dropped, `..` taken back. `None` for one that
/// climbs out of the root or names a drive. The root itself is `Some("")`.
pub fn relative(path: &Path) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for c in path.components() {
        match c {
            Component::RootDir | Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::Normal(p) => parts.push(p.to_str()?.to_string()),
            Component::Prefix(_) => return None,
        }
    }
    Some(parts.join("/"))
}

fn outside() -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, "outside the library")
}

impl Fs for RangeFs {
    fn stat(&self, path: &Path) -> io::Result<Meta> {
        let rel = relative(path).ok_or_else(outside)?;
        if rel.is_empty() {
            return Ok(Meta {
                is_dir: true,
                ..Meta::default()
            });
        }
        let len = self.size_of(&rel)?;
        Ok(Meta {
            is_file: true,
            len,
            ..Meta::default()
        })
    }

    fn lstat(&self, path: &Path) -> io::Result<Meta> {
        self.stat(path)
    }

    fn open(&self, path: &Path) -> io::Result<Src> {
        let rel = relative(path).ok_or_else(outside)?;
        if rel.is_empty() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let size = self.size_of(&rel)?;
        Ok(Arc::new(RangeFile {
            src: self.src.clone(),
            path: rel,
            size,
            blocks: Mutex::new(Vec::with_capacity(RANGE_BLOCKS)),
            ahead: Mutex::new(Ahead::default()),
        }))
    }

    fn read_dir(&self, _: &Path) -> io::Result<Vec<Entry>> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "files read by range can't be listed",
        ))
    }

    fn real_path(&self, path: &Path) -> io::Result<PathBuf> {
        relative(path)
            .map(|r| Self::path_of(&r))
            .ok_or_else(outside)
    }
}

/// Who reads a file from one place on, and what was read ahead for them.
#[derive(Default)]
struct Ahead {
    /// Where the last read ended.
    next: u64,
    /// How many bytes were read on without a jump.
    run: u64,
    /// Where `bytes` start in the file.
    start: u64,
    /// What was read ahead, empty for nothing.
    bytes: Arc<Vec<u8>>,
}

impl Ahead {
    /// Takes note of a read. A jump, back or far ahead, drops what was read ahead and starts over.
    fn note(&mut self, off: u64, len: u64) {
        let held = off >= self.start && off < self.start + self.bytes.len() as u64;
        let on = off >= self.next && off - self.next <= AHEAD_GAP;
        if !held && !on {
            self.run = 0;
            self.bytes = Arc::default();
        }
        if off + len > self.next || !held {
            self.run = self.run.saturating_add(len);
            self.next = off + len;
        }
    }

    /// The bytes held from `off` on, if any.
    fn held(&self, off: u64) -> Option<(Arc<Vec<u8>>, usize)> {
        let inside = usize::try_from(off.checked_sub(self.start)?).ok()?;
        (inside < self.bytes.len()).then(|| (self.bytes.clone(), inside))
    }
}

/// One open file: large reads go straight through in parts, small ones through a few blocks. Once it is
/// read from one place on (a track playing, a disc being checked), each answer brings more than was asked
/// for, up to [`AHEAD_MOST`], so a stream costs a round trip a megabyte and not one a read.
struct RangeFile {
    src: Arc<dyn RangeSource>,
    path: String,
    size: u64,
    /// The latest blocks, newest last: (block start, bytes).
    blocks: Mutex<Vec<(u64, Arc<Vec<u8>>)>>,
    ahead: Mutex<Ahead>,
}

impl RangeFile {
    fn block(&self, start: u64) -> io::Result<Arc<Vec<u8>>> {
        {
            let mut b = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = b.iter().position(|(s, _)| *s == start) {
                let hit = b.remove(i);
                let bytes = hit.1.clone();
                b.push(hit);
                return Ok(bytes);
            }
        }
        let len = RANGE_BLOCK.min(self.size - start);
        let bytes = Arc::new(self.src.read_range(&self.path, start, len)?.bytes);
        let mut b = self.blocks.lock().unwrap_or_else(|e| e.into_inner());
        if b.len() >= RANGE_BLOCKS {
            b.remove(0);
        }
        b.push((start, bytes.clone()));
        Ok(bytes)
    }

    /// Reads ahead from `off`, where at least `want` bytes are wanted: twice what was read on so far, at
    /// most [`AHEAD_MOST`]. `None` when nobody reads on, or when the source fails: the plain read then
    /// says what is wrong, and a fault further on is nobody's yet.
    fn read_ahead(&self, off: u64, want: u64) -> Option<(Arc<Vec<u8>>, usize)> {
        let run = {
            let a = self.ahead.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(held) = a.held(off) {
                return Some(held);
            }
            a.run
        };
        if run < AHEAD_AFTER || want >= AHEAD_MOST {
            return None;
        }
        let len = run
            .saturating_mul(2)
            .clamp(want, AHEAD_MOST)
            .min(self.size - off);
        let got = self.src.read_range(&self.path, off, len);
        let mut a = self.ahead.lock().unwrap_or_else(|e| e.into_inner());
        let bytes = match got {
            Ok(part) if !part.bytes.is_empty() => Arc::new(part.bytes),
            _ => {
                // Not tried again at every small read on the way to the fault.
                a.run = 0;
                return None;
            }
        };
        a.start = off;
        a.bytes = bytes.clone();
        Some((bytes, 0))
    }

    /// Straight from the source, in parts of at most [`RANGE_PART`].
    fn direct(&self, buf: &mut [u8], off: u64) -> io::Result<usize> {
        let mut done = 0;
        while done < buf.len() {
            let want = ((buf.len() - done) as u64).min(RANGE_PART);
            let got = self
                .src
                .read_range(&self.path, off + done as u64, want)?
                .bytes;
            let n = got.len().min(buf.len() - done);
            buf[done..done + n].copy_from_slice(&got[..n]);
            done += n;
            if (n as u64) < want {
                break;
            }
        }
        Ok(done)
    }
}

impl ReadAt for RangeFile {
    fn read_at(&self, buf: &mut [u8], off: u64) -> io::Result<usize> {
        if off >= self.size || buf.is_empty() {
            return Ok(0);
        }
        let want = (buf.len() as u64).min(self.size - off) as usize;
        let buf = &mut buf[..want];
        self.ahead
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .note(off, want as u64);
        let mut done = 0;
        while done < want {
            let Some((have, inside)) = self.read_ahead(off + done as u64, (want - done) as u64)
            else {
                break;
            };
            let n = (have.len() - inside).min(want - done);
            buf[done..done + n].copy_from_slice(&have[inside..inside + n]);
            done += n;
        }
        if done == want {
            return Ok(done);
        }
        if (want - done) as u64 >= RANGE_BLOCK {
            return Ok(done + self.direct(&mut buf[done..], off + done as u64)?);
        }
        while done < want {
            let at = off + done as u64;
            let start = at - at % RANGE_BLOCK;
            let block = self.block(start)?;
            let inside = (at - start) as usize;
            let Some(have) = block.get(inside..) else {
                break; // the file is shorter than it said
            };
            let n = have.len().min(want - done);
            if n == 0 {
                break;
            }
            buf[done..done + n].copy_from_slice(&have[..n]);
            done += n;
        }
        Ok(done)
    }
}
