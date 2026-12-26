// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Reads files out of optical disc images (ISO 9660 and UDF) without mounting
//! them. It is WittyDisc, shared by WittyDVD and WittyBluray. DVD-Video discs
//! are UDF/ISO 9660 "bridge" discs, so UDF is tried first and ISO 9660 is the
//! fallback.
//!
//! Files are described as byte extents inside the image. That lets callers hand
//! the raw VOB ranges to a decoder or read them directly. The image is read
//! with positioned reads and is never loaded whole.

mod image;
mod iso9660;
mod udf;

#[cfg(test)]
mod long_name_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod udf_tests;

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub use image::Image;
// Reading ahead lives with the image reader, which depends on nothing else of ours.
pub use witty_disc_image::fs::{AHEAD_AFTER, AHEAD_MOST, ReadAhead};

/// Bytes in one sector of a disc image.
pub const SECTOR: i64 = 2048;

/// A real disc holds hundreds of files. These bound what a crafted image can
/// make the walk do.
const MAX_FILES: usize = 200_000;
/// All directories together: about a million entries, far past any real disc.
const MAX_DIR_BYTES: i64 = 64 << 20;
/// One directory.
pub(crate) const MAX_ONE_DIR: i64 = 16 << 20;
/// What the index itself may take: every path is kept twice (as it is and as it is looked up), and
/// a small image can give all its entries one long name, nested many folders deep.
const MAX_INDEX_BYTES: usize = 64 << 20;
const MAX_ENTRIES: usize = 1 << 20;

fn is_false(b: &bool) -> bool {
    !*b
}

/// A contiguous byte range inside the image file.
///
/// An extent with `zero` set is part of the file that the disc does not record
/// (UDF "allocated but not recorded" or "not allocated"): it reads as `length`
/// zero bytes, and its `offset` is -1 so that it can't be mistaken for bytes of
/// the image. A file's size may also run past the end of its extents, and that
/// rest reads as zeros too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Extent {
    /// Where the range starts in the image, or -1 for a zero extent.
    pub offset: i64,
    /// How many bytes it covers.
    pub length: i64,
    /// The disc does not record these bytes: they read as zeros.
    #[serde(skip_serializing_if = "is_false")]
    pub zero: bool,
}

impl Extent {
    /// An extent of recorded bytes.
    pub const fn new(offset: i64, length: i64) -> Self {
        Self {
            offset,
            length,
            zero: false,
        }
    }

    /// An extent the disc does not record.
    pub const fn zeros(length: i64) -> Self {
        Self {
            offset: -1,
            length,
            zero: true,
        }
    }
}

/// A file (or directory) found on the disc.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct File {
    /// Forward-slash path, e.g. `VIDEO_TS/VTS_01_0.IFO`.
    pub path: String,
    /// Size in bytes, as the disc states it.
    pub size: i64,
    /// Where the bytes are.
    pub extents: Vec<Extent>,
    /// The entry is a directory.
    #[serde(rename = "isDir", skip_serializing_if = "is_false")]
    pub is_dir: bool,
}

/// How a disc's file system was read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Format {
    /// UDF, in any of its forms.
    #[default]
    Udf,
    /// Plain ISO 9660.
    Iso9660,
}

impl Format {
    /// The name used in JSON and logs: `udf` or `iso9660`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Format::Udf => "udf",
            Format::Iso9660 => "iso9660",
        }
    }
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Everything that can go wrong reading a disc.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The path names no file on the disc.
    #[error("isofs: file not found: {0}")]
    NotFound(String),
    /// The image or the file ends before the bytes asked for.
    #[error("EOF")]
    Eof,
    /// The operating system refused a read.
    #[error(transparent)]
    Io(#[from] io::Error),
    /// A directory was already read while indexing (internal; never returned).
    #[error("isofs: directory already read")]
    Seen,
    /// The walk hit a bound.
    #[error("isofs: the directory tree is too large")]
    Limit,
    /// The walk hit a bound, and which one.
    #[error("isofs: the directory tree is too large: {0}")]
    LimitAt(&'static str),
    /// The image is not what it should be.
    #[error("{0}")]
    Invalid(String),
}

impl Error {
    pub(crate) fn invalid(msg: impl Into<String>) -> Self {
        Error::Invalid(msg.into())
    }

    /// Says the error is a walk bound being hit.
    pub fn is_limit(&self) -> bool {
        matches!(self, Error::Limit | Error::LimitAt(_))
    }
}

/// Result of a disc operation.
pub type Result<T> = std::result::Result<T, Error>;

/// What indexing builds, and the counters that bound it.
#[derive(Default)]
struct Index {
    /// Upper-cased path to file.
    files: HashMap<String, File>,
    /// Directories already read while indexing.
    walked: HashSet<i64>,
    dir_bytes: i64,
    /// What the paths and their entries take, for the limit.
    index_bytes: usize,
    entries: usize,
    /// UDF extents of all files, for the limit.
    extent_count: usize,
    /// UDF entries that could not be read.
    udf_skipped: usize,
}

/// An opened disc image.
pub struct Disc {
    /// Where the image came from.
    pub path: PathBuf,
    /// How its file system was read.
    pub format: Format,
    /// The volume label.
    pub label: String,
    image: Box<dyn Image>,
    size: i64,
    idx: Index,
}

impl fmt::Debug for Disc {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Disc")
            .field("path", &self.path)
            .field("format", &self.format)
            .field("label", &self.label)
            .field("size", &self.size)
            .field("files", &self.idx.files.len())
            .finish()
    }
}

/// Upper-cases a path the way lookups do: one character to one character.
pub(crate) fn upper(s: &str) -> String {
    s.chars()
        .map(|c| {
            let mut up = c.to_uppercase();
            match (up.next(), up.next()) {
                (Some(u), None) => u,
                _ => c,
            }
        })
        .collect()
}

/// Cleans a rooted path the way Go's `path.Clean` does.
fn clean_rooted(p: &str) -> String {
    let mut parts: Vec<&str> = Vec::new();
    for seg in p.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

impl Disc {
    /// Opens an image file and indexes its directory tree.
    pub fn open(path: impl AsRef<Path>) -> Result<Disc> {
        let p = path.as_ref();
        let file = std::fs::File::open(p)?;
        let size = file.metadata()?.len();
        Disc::from_image(p, image::FileImage::new(file), size)
    }

    /// Indexes an image that is not a file (memory, a drive).
    pub fn from_image(
        path: impl Into<PathBuf>,
        image: impl Image + 'static,
        size: u64,
    ) -> Result<Disc> {
        let mut d = Disc {
            path: path.into(),
            format: Format::Udf,
            label: String::new(),
            image: Box::new(image),
            size: i64::try_from(size).unwrap_or(i64::MAX),
            idx: Index::default(),
        };
        d.index()?;
        Ok(d)
    }

    /// The image size in bytes.
    pub fn size(&self) -> i64 {
        self.size
    }

    /// All files on the disc, sorted by path.
    pub fn files(&self) -> Vec<&File> {
        let mut out: Vec<&File> = self.idx.files.values().collect();
        out.sort_by(|a, b| a.path.cmp(&b.path));
        out
    }

    /// Finds a file by case-insensitive path.
    pub fn find(&self, p: &str) -> Option<&File> {
        self.idx.files.get(&upper(&clean_rooted(p)))
    }

    /// Reads a whole file, bounded by `max` bytes (0 = unlimited). On a short
    /// read the bytes got come back with the error, as `read_at_file` does.
    pub fn read_file(&self, p: &str, max: i64) -> (Vec<u8>, Result<()>) {
        let Some(f) = self.find(p) else {
            return (Vec::new(), Err(Error::NotFound(p.to_string())));
        };
        // Nothing can be longer than the image itself, so that is all the
        // memory a read may ask for, whatever a directory entry says.
        let mut n = f.size.min(self.size);
        if max > 0 && n > max {
            n = max;
        }
        if n < 0 {
            return (
                Vec::new(),
                Err(Error::invalid(format!("isofs: {p} has a negative size"))),
            );
        }
        let mut buf = vec![0u8; n as usize];
        let (got, res) = self.read_at_file(f, &mut buf, 0);
        buf.truncate(got);
        (buf, res)
    }

    /// Reads from a file at a logical offset, spanning extents as needed.
    /// Extents the disc does not record, and whatever of the file's size lies
    /// past its extents, read as zeros. Returns the bytes read and `Err(Eof)`
    /// when fewer than `buf.len()` could be.
    pub fn read_at_file(&self, f: &File, buf: &mut [u8], off: i64) -> (usize, Result<()>) {
        if off < 0 {
            return (0, Err(Error::invalid("isofs: negative offset")));
        }
        let mut off = off;
        let mut total = 0usize;
        let mut at = off; // the file's position of buf[total]
        let mut end = 0i64;
        for e in &f.extents {
            end = end.saturating_add(e.length);
            if total >= buf.len() {
                break;
            }
            if off >= e.length {
                off -= e.length;
                continue;
            }
            let want = ((buf.len() - total) as i64).min(e.length - off) as usize;
            if e.zero {
                buf[total..total + want].fill(0);
                total += want;
            } else {
                match self
                    .image
                    .read_at(&mut buf[total..total + want], e.offset.wrapping_add(off))
                {
                    Ok(n) => {
                        total += n;
                        if n < want {
                            return (total, Err(Error::Eof)); // the image ends early
                        }
                    }
                    Err(err) => return (total, Err(err.into())),
                }
            }
            off = 0;
        }
        at = at.saturating_add(total as i64);
        if total < buf.len() && at >= end && at < f.size {
            let n = ((buf.len() - total) as i64).min(f.size - at) as usize;
            buf[total..total + n].fill(0);
            total += n;
        }
        if total < buf.len() {
            return (total, Err(Error::Eof));
        }
        (total, Ok(()))
    }

    /// Reads raw sectors from the image (absolute sector numbers). Reading past
    /// the end of the image returns what is there.
    pub fn read_sectors(&self, first: i64, count: i64) -> Result<Vec<u8>> {
        let len = count
            .checked_mul(SECTOR)
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| Error::invalid("isofs: bad sector count"))?;
        // Memory only for what the image has, whatever count a disc's tables lead to.
        let at = first.checked_mul(SECTOR).filter(|&at| at >= 0);
        let at = at.ok_or_else(|| Error::invalid("isofs: bad sector number"))?;
        let left = usize::try_from(self.size.saturating_sub(at)).unwrap_or(0);
        let mut buf = vec![0u8; len.min(left)];
        let n = self.image.read_at(&mut buf, at)?;
        buf.truncate(n);
        Ok(buf)
    }

    /// A positioned reader over a file's logical bytes.
    pub fn reader<'a>(&'a self, f: &'a File) -> FileReader<'a> {
        FileReader { d: self, f }
    }

    fn index(&mut self) -> Result<()> {
        let udf_err = self.index_udf();
        if udf_err.is_ok() && !self.idx.files.is_empty() {
            self.format = Format::Udf;
            return Ok(());
        }
        let udf_text = match udf_err {
            Ok(()) => "no files".to_string(),
            Err(e) => e.to_string(),
        };
        self.idx = Index::default();
        if let Err(e) = self.index_iso9660() {
            return Err(Error::invalid(format!(
                "isofs: not a readable UDF ({udf_text}) or ISO 9660 ({e}) image"
            )));
        }
        self.format = Format::Iso9660;
        Ok(())
    }

    /// Lists a file or directory, unless the index is as large as it may get.
    pub(crate) fn add(&mut self, mut f: File) -> Result<()> {
        f.path = f.path.trim_matches('/').to_string();
        self.idx.index_bytes += 2 * f.path.len() + size_of::<File>() + size_of::<String>();
        if self.idx.index_bytes > MAX_INDEX_BYTES || self.idx.files.len() >= MAX_FILES {
            return Err(Error::LimitAt("too many files"));
        }
        self.idx.files.insert(upper(&f.path), f);
        Ok(())
    }

    /// Says whether to read a directory at this place in the image.
    pub(crate) fn enter_dir(&mut self, at: i64, size: i64) -> Result<()> {
        if !self.idx.walked.insert(at) {
            return Err(Error::Seen);
        }
        self.idx.dir_bytes = self.idx.dir_bytes.saturating_add(size);
        if self.idx.dir_bytes > MAX_DIR_BYTES {
            return Err(Error::Limit);
        }
        Ok(())
    }

    /// Counts a directory entry. A UDF entry means reading another sector, so a
    /// few megabytes of crafted directory could otherwise keep a disk busy for
    /// minutes.
    pub(crate) fn next_entry(&mut self) -> Result<()> {
        self.idx.entries += 1;
        if self.idx.entries > MAX_ENTRIES {
            return Err(Error::Limit);
        }
        Ok(())
    }

    /// Reads from the image, `buf` filled unless the image ends.
    pub(crate) fn read_image(&self, buf: &mut [u8], off: i64) -> io::Result<usize> {
        self.image.read_at(buf, off)
    }

    pub(crate) fn sector(&self, n: i64) -> Result<Vec<u8>> {
        if n < 0 || n.checked_mul(SECTOR).is_none_or(|o| o >= self.size) {
            return Err(Error::invalid(format!("isofs: sector {n} outside image")));
        }
        let mut b = vec![0u8; SECTOR as usize];
        self.image.read_at(&mut b, n * SECTOR)?;
        Ok(b)
    }
}

/// A positioned reader over one file's logical bytes.
pub struct FileReader<'a> {
    d: &'a Disc,
    f: &'a File,
}

impl Image for FileReader<'_> {
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize> {
        match self.d.read_at_file(self.f, buf, offset) {
            (n, Ok(())) => Ok(n),
            (n, Err(Error::Eof)) => Ok(n),
            (_, Err(Error::Io(e))) => Err(e),
            (_, Err(e)) => Err(io::Error::new(io::ErrorKind::InvalidInput, e.to_string())),
        }
    }
}

pub(crate) fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

pub(crate) fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

pub(crate) fn le64(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(a)
}
