// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A small read cache, for sources where each read costs a round trip (a host, a drive).

use std::collections::VecDeque;
use std::io;
use std::sync::{Arc, Mutex};

use witty_isofs::{Image, ReadAhead};

/// A block kept: its file, where it starts, and its bytes.
type Block = (u64, i64, Arc<Vec<u8>>);

/// What one disc keeps of what was read, shared by all its files: the last few blocks, and what is read ahead of a
/// reader that reads on. A disc of a hundred files holds no more than a disc of one: `block * blocks` and a
/// [`ReadAhead`] at most, 1.5 MiB at the usual size.
pub struct DiscCache {
    block: usize,
    blocks: usize,
    kept: Mutex<VecDeque<Block>>,
    ahead: ReadAhead,
}

impl DiscCache {
    /// A cache of `blocks` blocks of `block` bytes.
    pub fn new(block: usize, blocks: usize) -> Self {
        Self {
            block: block.max(512),
            blocks: blocks.max(1),
            kept: Mutex::new(VecDeque::new()),
            ahead: ReadAhead::default(),
        }
    }

    /// The usual size: 64 KiB blocks, 16 of them.
    pub fn small() -> Self {
        Self::new(64 * 1024, 16)
    }
}

/// A file read through a [`DiscCache`]. Disc tables are read in many small pieces close together; one block read
/// answers most of them.
pub struct CachedImage<I> {
    inner: I,
    file: u64,
    cache: Arc<DiscCache>,
}

impl<I: Image> CachedImage<I> {
    /// One of a disc's files, through the disc's own cache.
    pub fn of(cache: &Arc<DiscCache>, inner: I) -> Self {
        Self {
            inner,
            file: cache.ahead.file(),
            cache: cache.clone(),
        }
    }

    /// A disc of one file, with a cache of `blocks` blocks of `block` bytes.
    pub fn new(inner: I, block: usize, blocks: usize) -> Self {
        Self::of(&Arc::new(DiscCache::new(block, blocks)), inner)
    }

    /// A disc of one file, with a cache of the usual size.
    pub fn small(inner: I) -> Self {
        Self::of(&Arc::new(DiscCache::small()), inner)
    }

    /// Up to `len` bytes of the file itself.
    fn fetch(&self, start: i64, len: usize) -> io::Result<Vec<u8>> {
        let mut buf = vec![0u8; len];
        let n = self.inner.read_at(&mut buf, start)?;
        buf.truncate(n);
        Ok(buf)
    }

    fn block_at(&self, start: i64) -> io::Result<Arc<Vec<u8>>> {
        let poisoned = |_| io::Error::other("cache poisoned");
        {
            let mut kept = self.cache.kept.lock().map_err(poisoned)?;
            let at = kept
                .iter()
                .position(|(f, s, _)| *f == self.file && *s == start);
            if let Some(b) = at.and_then(|i| kept.remove(i)) {
                let data = b.2.clone();
                kept.push_front(b);
                return Ok(data);
            }
        }
        let data = Arc::new(self.fetch(start, self.cache.block)?);
        let mut kept = self.cache.kept.lock().map_err(poisoned)?;
        kept.push_front((self.file, start, data.clone()));
        kept.truncate(self.cache.blocks);
        Ok(data)
    }
}

impl<I: Image> Image for CachedImage<I> {
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize> {
        let Ok(off) = u64::try_from(offset) else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative offset",
            ));
        };
        // Where the file ends isn't known here: a read past it gives nothing.
        let mut got = self
            .cache
            .ahead
            .read(self.file, buf, off, i64::MAX as u64, |at, len| {
                self.fetch(at as i64, len)
            });
        // A long read (a stream) goes straight through rather than pushing the tables out.
        if buf.len() - got >= self.cache.block * 2 {
            return Ok(got + self.inner.read_at(&mut buf[got..], offset + got as i64)?);
        }
        let block = self.cache.block as i64;
        while got < buf.len() {
            let at = offset + got as i64;
            let start = at - at % block;
            let data = self.block_at(start)?;
            let from = (at - start) as usize;
            if from >= data.len() {
                break;
            }
            let n = (data.len() - from).min(buf.len() - got);
            buf[got..got + n].copy_from_slice(&data[from..from + n]);
            got += n;
            if data.len() < self.cache.block {
                break;
            }
        }
        Ok(got)
    }
}
