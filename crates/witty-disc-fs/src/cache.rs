// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A small read cache, for sources where each read costs a round trip (a host, a drive).

use std::collections::VecDeque;
use std::io;
use std::sync::Mutex;

use witty_isofs::Image;

/// Keeps the last few blocks read. Disc tables are read in many small pieces close together; one block read
/// answers most of them. Memory is `block * blocks` at most: 64 KiB by 16 is 1 MiB.
pub struct CachedImage<I> {
    inner: I,
    block: usize,
    blocks: usize,
    kept: Mutex<VecDeque<(i64, Vec<u8>)>>,
}

impl<I: Image> CachedImage<I> {
    /// A cache of `blocks` blocks of `block` bytes.
    pub fn new(inner: I, block: usize, blocks: usize) -> Self {
        Self {
            inner,
            block: block.max(512),
            blocks: blocks.max(1),
            kept: Mutex::new(VecDeque::new()),
        }
    }

    /// The usual size: 64 KiB blocks, 16 of them.
    pub fn small(inner: I) -> Self {
        Self::new(inner, 64 * 1024, 16)
    }

    fn block_at(&self, start: i64) -> io::Result<Vec<u8>> {
        {
            let mut kept = self
                .kept
                .lock()
                .map_err(|_| io::Error::other("cache poisoned"))?;
            if let Some(i) = kept.iter().position(|(s, _)| *s == start) {
                let b = kept.remove(i).expect("found");
                let data = b.1.clone();
                kept.push_front(b);
                return Ok(data);
            }
        }
        let mut buf = vec![0u8; self.block];
        let n = self.inner.read_at(&mut buf, start)?;
        buf.truncate(n);
        let mut kept = self
            .kept
            .lock()
            .map_err(|_| io::Error::other("cache poisoned"))?;
        kept.push_front((start, buf.clone()));
        kept.truncate(self.blocks);
        Ok(buf)
    }
}

impl<I: Image> Image for CachedImage<I> {
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize> {
        if offset < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "negative offset",
            ));
        }
        // A long read (a stream) goes straight through rather than pushing the tables out.
        if buf.len() >= self.block * 2 {
            return self.inner.read_at(buf, offset);
        }
        let block = self.block as i64;
        let mut got = 0usize;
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
            if data.len() < self.block {
                break;
            }
        }
        Ok(got)
    }
}
