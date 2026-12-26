// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Reading ahead, for sources where each read costs a round trip (a host, a drive).

use std::io;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// The most a disc's [`ReadAhead`] holds: half a megabyte, about half a second of a DVD.
pub const AHEAD_MOST: usize = 512 * 1024;
/// How much is read on without a jump before anything is read ahead.
pub const AHEAD_AFTER: u64 = 128 * 1024;
/// How far ahead a read may start and still count as reading on (a sector's subcode skipped).
const AHEAD_GAP: u64 = 4096;

/// What one disc reads ahead, shared by all its files, so that a disc of a hundred files holds no more than a disc
/// of one. Once a file is read from one place on, each round trip brings more than was asked for. A jump, or a read
/// of another file, drops it, and so does the next piece before it is fetched: it never holds more than its most.
pub struct ReadAhead {
    most: usize,
    files: AtomicU64,
    state: Mutex<State>,
}

/// Who reads on, and what was read ahead for them.
#[derive(Default)]
struct State {
    file: u64,
    /// Where the last read ended.
    next: u64,
    /// How many bytes were read on without a jump.
    run: u64,
    /// Where `bytes` start in the file.
    start: u64,
    /// What was read ahead, empty for nothing.
    bytes: Arc<Vec<u8>>,
}

impl State {
    /// Takes note of a read. A jump, back or far ahead, or another file drops what was read ahead and starts over.
    fn note(&mut self, file: u64, off: u64, len: u64) {
        let same = file == self.file;
        let held =
            same && off >= self.start && off < self.start.saturating_add(self.bytes.len() as u64);
        let on = same && off >= self.next && off - self.next <= AHEAD_GAP;
        if !held && !on {
            *self = Self {
                file,
                ..Self::default()
            };
        }
        let end = off.saturating_add(len);
        if !held || end > self.next {
            self.run = self.run.saturating_add(len);
            self.next = end;
        }
    }

    /// The bytes held of a file from `off` on, if any.
    fn held(&self, file: u64, off: u64) -> Option<(Arc<Vec<u8>>, usize)> {
        if file != self.file {
            return None;
        }
        let inside = usize::try_from(off.checked_sub(self.start)?).ok()?;
        (inside < self.bytes.len()).then(|| (self.bytes.clone(), inside))
    }
}

impl Default for ReadAhead {
    fn default() -> Self {
        Self::new(AHEAD_MOST)
    }
}

impl ReadAhead {
    /// One disc's, holding at most `most` bytes; with 0 it never reads ahead.
    pub fn new(most: usize) -> Self {
        Self {
            most,
            files: AtomicU64::new(1),
            state: Mutex::default(),
        }
    }

    /// A number for one of the disc's files, to give [`read`](Self::read).
    pub fn file(&self) -> u64 {
        self.files.fetch_add(1, Ordering::Relaxed)
    }

    /// How many bytes it holds now.
    pub fn held(&self) -> usize {
        self.state().bytes.len()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Fills `buf` from `off` of `file` as far as that is read ahead, or worth reading ahead now, and says how much
    /// it filled. The rest is the caller's to read its own way: everything for a reader that jumps about, that has
    /// only just begun, or that asks for a quarter of the most or more at a time. `buf` ends at `size`, the file's
    /// end, at the latest. `fetch` reads up to so many bytes from an offset. A fault in it isn't the reader's yet:
    /// the caller's own read says what is wrong when it gets there.
    pub fn read(
        &self,
        file: u64,
        buf: &mut [u8],
        off: u64,
        size: u64,
        fetch: impl Fn(u64, usize) -> io::Result<Vec<u8>>,
    ) -> usize {
        self.state().note(file, off, buf.len() as u64);
        let mut done = 0;
        while done < buf.len() {
            let at = off.saturating_add(done as u64);
            let Some((have, inside)) = self.more(file, at, buf.len() - done, size, &fetch) else {
                break;
            };
            let n = (have.len() - inside).min(buf.len() - done);
            buf[done..done + n].copy_from_slice(&have[inside..inside + n]);
            done += n;
        }
        done
    }

    /// The bytes from `off` on, held or fetched now: twice what was read on so far, at most the most.
    fn more(
        &self,
        file: u64,
        off: u64,
        want: usize,
        size: u64,
        fetch: &impl Fn(u64, usize) -> io::Result<Vec<u8>>,
    ) -> Option<(Arc<Vec<u8>>, usize)> {
        let run = {
            let mut s = self.state();
            if let Some(held) = s.held(file, off) {
                return Some(held);
            }
            if s.file != file || s.run < AHEAD_AFTER || off >= size {
                return None;
            }
            if want >= self.most / 4 {
                // The reader holds that much itself: nothing is held twice.
                s.bytes = Arc::default();
                return None;
            }
            // Gone before the next piece comes, so there are never two.
            s.bytes = Arc::default();
            s.run
        };
        let len = usize::try_from(run.saturating_mul(2).min(size - off))
            .unwrap_or(self.most)
            .min(self.most);
        // Not locked while it reads: another file of the disc doesn't wait for this one.
        let got = fetch(off, len);
        let mut s = self.state();
        match got {
            Ok(mut bytes) if !bytes.is_empty() => {
                bytes.truncate(len);
                let bytes = Arc::new(bytes);
                // Somebody may have jumped meanwhile: then it is this reader's only.
                if s.file == file && s.run >= run {
                    s.start = off;
                    s.bytes = bytes.clone();
                }
                Some((bytes, 0))
            }
            _ => {
                // Not tried again at every small read on the way to the fault.
                if s.file == file {
                    s.run = 0;
                }
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// Reads as a caller does: what isn't read ahead comes by a read of its own.
    struct Disc {
        bytes: Vec<u8>,
        ahead: ReadAhead,
        asked: RefCell<Vec<(u64, usize)>>,
    }

    impl Disc {
        fn new(len: u32) -> Self {
            Self {
                bytes: (0..len).map(|i| (i % 251) as u8).collect(),
                ahead: ReadAhead::default(),
                asked: RefCell::default(),
            }
        }
        fn fetch(&self, off: u64, len: usize) -> io::Result<Vec<u8>> {
            self.asked.borrow_mut().push((off, len));
            let from = (off as usize).min(self.bytes.len());
            let to = (from + len).min(self.bytes.len());
            Ok(self.bytes[from..to].to_vec())
        }
        fn read(&self, file: u64, off: u64, len: usize) {
            let mut b = vec![0; len];
            let done = self
                .ahead
                .read(file, &mut b, off, self.bytes.len() as u64, |o, n| {
                    self.fetch(o, n)
                });
            if done < len {
                let rest = self.fetch(off + done as u64, len - done).unwrap();
                b[done..].copy_from_slice(&rest);
            }
            assert_eq!(b, self.bytes[off as usize..off as usize + len], "at {off}");
            assert!(self.ahead.held() <= AHEAD_MOST);
        }
        fn calls(&self) -> usize {
            self.asked.borrow().len()
        }
    }

    #[test]
    fn reading_on_takes_few_round_trips_and_a_jump_drops_what_is_held() {
        let d = Disc::new(4 << 20);
        let f = d.ahead.file();
        for i in 0..1500u64 {
            d.read(f, i * 2048, 2048);
        }
        // 64 reads before it reads ahead, then half a megabyte at a time.
        assert!(d.calls() <= 64 + 8, "{}", d.calls());
        assert!(d.ahead.held() > 0);
        d.read(f, 5, 100);
        assert_eq!(d.ahead.held(), 0, "a jump drops it");
        let before = d.calls();
        d.read(f, 3 << 20, 2048);
        assert_eq!(*d.asked.borrow().last().unwrap(), (3 << 20, 2048));
        assert_eq!(d.calls(), before + 1);
    }

    #[test]
    fn another_file_of_the_disc_takes_its_place() {
        let d = Disc::new(2 << 20);
        let (a, b) = (d.ahead.file(), d.ahead.file());
        for i in 0..100u64 {
            d.read(a, i * 2048, 2048);
        }
        assert!(d.ahead.held() > 0);
        d.read(b, 100 * 2048, 2048);
        assert_eq!(d.ahead.held(), 0, "one disc holds one file's bytes");
    }

    #[test]
    fn a_reader_that_asks_for_much_or_a_disc_that_holds_nothing_reads_by_itself() {
        let d = Disc::new(4 << 20);
        let f = d.ahead.file();
        for i in 0..16u64 {
            d.read(f, i << 18, 1 << 18);
        }
        assert_eq!((d.calls(), d.ahead.held()), (16, 0));
        // One that read a little at a time before leaves nothing behind either.
        for i in 0..100u64 {
            d.read(f, i * 2048, 2048);
        }
        assert!(d.ahead.held() > 0);
        d.read(f, 100 * 2048, 1 << 20);
        d.read(f, (100 * 2048) + (1 << 20), 1 << 18);
        assert_eq!(d.ahead.held(), 0);
        let none = ReadAhead::new(0);
        let f = none.file();
        let mut b = [0; 2048];
        for i in 0..200u64 {
            let got = none.read(f, &mut b, i * 2048, u64::MAX, |_, _| panic!("read ahead"));
            assert_eq!(got, 0);
        }
    }
}
