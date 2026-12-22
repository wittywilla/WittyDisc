// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! What the targets share: a sparse sector image, files held in memory and a reader that goes over
//! an opened disc the way a player would.

use std::{
    collections::BTreeMap,
    io,
    path::{Path, PathBuf},
    sync::Arc,
};
use witty_disc_image::{
    Disc, Stream,
    fs::{Entry, Fs, Meta, ReadAt, Src},
};

/// Bytes in a sector of a data disc.
pub const SECTOR: usize = 2048;

/// A disc image with only the sectors something was written to. Its encoding is a list of records:
/// sector, offset in it and length (big-endian u16s), then that many bytes. It keeps a disc of
/// hundreds of sectors to a few kilobytes, and lets the fuzzer write anywhere on it.
#[derive(Default)]
pub struct Sparse {
    sectors: BTreeMap<usize, Box<[u8; SECTOR]>>,
    end: usize,
}

impl Sparse {
    /// Writes the records over what is there.
    pub fn apply(&mut self, mut b: &[u8]) {
        while b.len() >= 6 {
            let word = |i: usize| usize::from(u16::from_be_bytes([b[i], b[i + 1]]));
            let at = word(0) * SECTOR + word(2) % SECTOR;
            let n = word(4).min(b.len() - 6);
            for (i, &v) in b[6..6 + n].iter().enumerate() {
                let p = at + i;
                self.sectors.entry(p / SECTOR).or_insert_with(|| Box::new([0; SECTOR]))[p % SECTOR] = v;
            }
            self.end = self.end.max((at + n).div_ceil(SECTOR).max(word(0) + 1));
            b = &b[6 + n..];
        }
    }

    /// The image an input describes: its first byte picks a disc to start from (0 for a blank one,
    /// else one of `bases`, which are inputs themselves), and the rest is written over it.
    pub fn from_input(data: &[u8], bases: &[&[u8]]) -> Sparse {
        let mut s = Sparse::default();
        let Some((&first, rest)) = data.split_first() else {
            return s;
        };
        if let Some(base) = usize::from(first).checked_rem(bases.len() + 1).and_then(|i| i.checked_sub(1)) {
            s.apply(&bases[base][1..]);
        }
        s.apply(rest);
        s
    }

    /// The image's size in bytes.
    pub fn size(&self) -> u64 {
        (self.end * SECTOR) as u64
    }
}

impl witty_isofs::Image for Sparse {
    fn read_at(&self, buf: &mut [u8], offset: i64) -> io::Result<usize> {
        let off = u64::try_from(offset).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        let n = self.size().saturating_sub(off).min(buf.len() as u64) as usize;
        let mut done = 0;
        while done < n {
            let p = off as usize + done;
            let m = (SECTOR - p % SECTOR).min(n - done);
            match self.sectors.get(&(p / SECTOR)) {
                Some(s) => buf[done..done + m].copy_from_slice(&s[p % SECTOR..p % SECTOR + m]),
                None => buf[done..done + m].fill(0),
            }
            done += m;
        }
        Ok(n)
    }
}

/// A file that is `head` bytes of a made-up pattern (they take no memory) and then `tail`.
pub struct File {
    head: u64,
    tail: Vec<u8>,
}

impl File {
    /// A file of these bytes.
    pub fn new(tail: impl Into<Vec<u8>>) -> File {
        File { head: 0, tail: tail.into() }
    }

    /// A file of `head` pattern bytes followed by `tail`.
    pub fn after(head: u64, tail: impl Into<Vec<u8>>) -> File {
        File { head, tail: tail.into() }
    }

    fn len(&self) -> u64 {
        self.head + self.tail.len() as u64
    }
}

impl ReadAt for File {
    fn read_at(&self, buf: &mut [u8], off: u64) -> io::Result<usize> {
        let n = self.len().saturating_sub(off).min(buf.len() as u64) as usize;
        for (i, b) in buf[..n].iter_mut().enumerate() {
            let p = off + i as u64;
            *b = match p.checked_sub(self.head) {
                Some(t) => self.tail[t as usize],
                None => (p % 251) as u8 / 8,
            };
        }
        Ok(n)
    }
}

/// The folder `/d`, held in memory.
#[derive(Default)]
pub struct MemFs(BTreeMap<PathBuf, (Src, u64)>);

impl MemFs {
    /// Adds a file of the folder.
    pub fn with(mut self, name: &str, f: File) -> MemFs {
        let len = f.len();
        self.0.insert(Path::new("/d").join(name), (Arc::new(f), len));
        self
    }

    /// Opens one of the folder's files as a disc image and goes over whatever comes of it.
    pub fn open(self, name: &str) {
        if let Ok(d) = Disc::open(Arc::new(self), &Path::new("/d").join(name)) {
            exercise(d);
        }
    }
}

impl Fs for MemFs {
    fn stat(&self, path: &Path) -> io::Result<Meta> {
        if path == Path::new("/d") {
            return Ok(Meta { is_dir: true, ..Meta::default() });
        }
        let (_, len) = self.0.get(path).ok_or(io::ErrorKind::NotFound)?;
        Ok(Meta { is_file: true, len: *len, ..Meta::default() })
    }

    fn lstat(&self, path: &Path) -> io::Result<Meta> {
        self.stat(path)
    }

    fn open(&self, path: &Path) -> io::Result<Src> {
        Ok(self.0.get(path).ok_or(io::ErrorKind::NotFound)?.0.clone())
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<Entry>> {
        Ok(self
            .0
            .keys()
            .filter(|p| p.parent() == Some(path))
            .filter_map(|p| p.file_name())
            .map(|n| Entry { name: n.to_string_lossy().into_owned(), is_dir: false })
            .collect())
    }

    fn real_path(&self, path: &Path) -> io::Result<PathBuf> {
        self.stat(path).map(|_| path.to_path_buf())
    }
}

/// Reads what an opened disc says it has, the way a player would.
pub fn exercise(d: Disc) {
    let d = Arc::new(d);
    let _ = (d.duration_sec(), d.total_bytes(), d.audio_end());
    let _ = d.toc().music_brainz_id();
    let _ = d.toc().cddb_id();
    let _ = d.facts();
    let mut sector = [0u8; SECTOR];
    for t in d.tracks.iter().take(8) {
        for lba in [t.pregap, t.start, t.start.saturating_add(16), t.end.saturating_sub(1)] {
            let _ = d.read_user_data(lba, &mut sector);
        }
        if let Some(u) = d.user_data(t.number) {
            let _ = u.len();
        }
    }
    let mut buf = vec![0u8; 16 << 10];
    if d.has_graphics {
        let _ = d.read_graphics(0, 4);
    }
    let Ok(s) = Stream::new(d.clone(), None, 1, true) else {
        return;
    };
    for at in [0, 3, s.size() / 2, s.size() - 1, s.size()] {
        if at >= 0 {
            let _ = s.read_at(&mut buf, at);
        }
    }
    // And a stretch in order, as playing does.
    for i in 1..16 {
        let at = i * buf.len() as i64;
        let _ = s.read_at(&mut buf, at);
    }
    let _ = s.wav(s.samples() / 2).read_at(&mut buf, 0);
}
