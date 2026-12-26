// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Where an image's files come from. The engine reads nothing but through [`Fs`]: the module
//! gives it the files of a library item, the command line and the tests give it the disk
//! ([`StdFs`]), and a player may give it a drive.

mod ahead;
pub mod range;

pub use ahead::{AHEAD_AFTER, AHEAD_MOST, ReadAhead};

use std::{
    fs::File,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};

/// Bytes that can be read at any offset, by any number of readers at once.
pub trait ReadAt: Send + Sync {
    /// Reads into `buf` from `off`. It fills `buf` unless the data ends first, so a count short of
    /// `buf.len()` means the end was reached (0 at or past it). An error is a real failure.
    fn read_at(&self, buf: &mut [u8], off: u64) -> io::Result<usize>;
}

/// A shared source of bytes.
pub type Src = Arc<dyn ReadAt>;

impl ReadAt for [u8] {
    fn read_at(&self, buf: &mut [u8], off: u64) -> io::Result<usize> {
        let Ok(off) = usize::try_from(off) else {
            return Ok(0);
        };
        if off >= self.len() {
            return Ok(0);
        }
        let n = buf.len().min(self.len() - off);
        buf[..n].copy_from_slice(&self[off..off + n]);
        Ok(n)
    }
}

impl ReadAt for Vec<u8> {
    fn read_at(&self, buf: &mut [u8], off: u64) -> io::Result<usize> {
        self.as_slice().read_at(buf, off)
    }
}

impl ReadAt for File {
    fn read_at(&self, buf: &mut [u8], off: u64) -> io::Result<usize> {
        let mut done = 0;
        while done < buf.len() {
            #[cfg(unix)]
            let n = std::os::unix::fs::FileExt::read_at(self, &mut buf[done..], off + done as u64);
            #[cfg(windows)]
            let n =
                std::os::windows::fs::FileExt::seek_read(self, &mut buf[done..], off + done as u64);
            match n {
                Ok(0) => break,
                Ok(n) => done += n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(done)
    }
}

/// What a name is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Meta {
    /// A folder.
    pub is_dir: bool,
    /// A regular file.
    pub is_file: bool,
    /// A link (only from [`Fs::lstat`]).
    pub is_symlink: bool,
    /// Its size in bytes.
    pub len: u64,
}

/// One name in a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The name, without the folder.
    pub name: String,
    /// Whether it is a folder.
    pub is_dir: bool,
}

/// The files an image may be made of.
pub trait Fs: Send + Sync {
    /// What a path is, following links.
    fn stat(&self, path: &Path) -> io::Result<Meta>;
    /// What a path is, not following a last link.
    fn lstat(&self, path: &Path) -> io::Result<Meta>;
    /// Opens a file for reading.
    fn open(&self, path: &Path) -> io::Result<Src>;
    /// The names in a folder.
    fn read_dir(&self, path: &Path) -> io::Result<Vec<Entry>>;
    /// The path with every link on the way resolved (canonicalised).
    fn real_path(&self, path: &Path) -> io::Result<PathBuf>;
    /// Whether [`foreign_audio`](Fs::foreign_audio) can make anything (a host-supplied converter).
    fn has_foreign_audio(&self) -> bool {
        false
    }
    /// A FLAC file of CD audio made from a sound file the engine can't read itself (MP3, APE and
    /// so on), so that a cue sheet can split it into tracks. It may take a while the first time.
    /// The module asks the host for it; a player with FFmpeg may make it itself.
    fn foreign_audio(&self, path: &Path) -> Result<PathBuf, String> {
        let _ = path;
        Err("nothing here can convert sound files".into())
    }
}

/// The computer's own disks.
#[derive(Debug, Clone, Copy, Default)]
pub struct StdFs;

fn meta(m: std::fs::Metadata) -> Meta {
    Meta {
        is_dir: m.is_dir(),
        is_file: m.is_file(),
        is_symlink: m.file_type().is_symlink(),
        len: m.len(),
    }
}

impl Fs for StdFs {
    fn stat(&self, path: &Path) -> io::Result<Meta> {
        std::fs::metadata(path).map(meta)
    }

    fn lstat(&self, path: &Path) -> io::Result<Meta> {
        std::fs::symlink_metadata(path).map(meta)
    }

    fn open(&self, path: &Path) -> io::Result<Src> {
        Ok(Arc::new(File::open(path)?))
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<Entry>> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(path)? {
            let e = e?;
            let is_dir = e.file_type().map(|t| t.is_dir()).unwrap_or(false);
            out.push(Entry {
                name: e.file_name().to_string_lossy().into_owned(),
                is_dir,
            });
        }
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    fn real_path(&self, path: &Path) -> io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }
}

/// Reads exactly `buf.len()` bytes or fails with `UnexpectedEof`.
pub fn read_exact_at(r: &dyn ReadAt, buf: &mut [u8], off: u64) -> io::Result<()> {
    if r.read_at(buf, off)? < buf.len() {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(())
}
