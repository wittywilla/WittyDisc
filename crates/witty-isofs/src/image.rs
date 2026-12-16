// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Where a disc's bytes come from.

use std::io;

/// A source of image bytes, read at positions. A read fills the buffer unless
/// the image ends first, and then returns what there was.
pub trait Image: Send + Sync {
    /// Reads into `buf` from byte `offset` and returns how many bytes it got.
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize>;
}

fn negative() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, "negative offset")
}

impl Image for Vec<u8> {
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize> {
        let off = usize::try_from(offset).map_err(|_| negative())?;
        if off >= self.len() {
            return Ok(0);
        }
        let n = buf.len().min(self.len() - off);
        buf[..n].copy_from_slice(&self[off..off + n]);
        Ok(n)
    }
}

/// An image file on disk, read with positioned reads.
pub(crate) struct FileImage {
    #[cfg(any(unix, windows))]
    file: std::fs::File,
    #[cfg(not(any(unix, windows)))]
    file: std::sync::Mutex<std::fs::File>,
}

impl FileImage {
    pub(crate) fn new(file: std::fs::File) -> Self {
        #[cfg(not(any(unix, windows)))]
        let file = std::sync::Mutex::new(file);
        Self { file }
    }

    #[cfg(unix)]
    fn once(&self, buf: &mut [u8], off: u64) -> io::Result<usize> {
        std::os::unix::fs::FileExt::read_at(&self.file, buf, off)
    }

    #[cfg(windows)]
    fn once(&self, buf: &mut [u8], off: u64) -> io::Result<usize> {
        std::os::windows::fs::FileExt::seek_read(&self.file, buf, off)
    }

    #[cfg(not(any(unix, windows)))]
    fn once(&self, buf: &mut [u8], off: u64) -> io::Result<usize> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = self.file.lock().map_err(|_| io::Error::other("poisoned"))?;
        f.seek(SeekFrom::Start(off))?;
        f.read(buf)
    }
}

impl Image for FileImage {
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize> {
        let mut off = u64::try_from(offset).map_err(|_| negative())?;
        let mut got = 0;
        while got < buf.len() {
            match self.once(&mut buf[got..], off) {
                Ok(0) => break,
                Ok(n) => {
                    got += n;
                    off += n as u64;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        Ok(got)
    }
}
