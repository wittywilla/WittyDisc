// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Verified reads for a drive read with the system's own calls (Windows), done as paranoia does
//! them elsewhere. A block is read ahead of what is asked, twice, with the requests cut at
//! different places. Each request overlaps the one before, and is lined up with it by that
//! overlap, so a drive that lands a few samples off (jitter) leaves no click at a join. Sectors on
//! which the two readings differ are read again until two readings in a row agree.
//!
//! It knows nothing of Windows, so it is tested with a made-up drive on any system.

use std::collections::VecDeque;
use witty_disc_drive::{SECTOR_BYTES, flags};

/// What drives reliably take in one request.
pub const MAX_RAW_SECTORS: usize = 27;
/// Sectors read ahead at a time: four seconds.
const BLOCK: i64 = 300;
/// Sectors a request shares with the one before.
const OVERLAP: usize = 3;
/// The furthest off a drive may land, in stereo samples: a sector either way.
const JITTER: usize = 588;
/// Bytes in a stereo sample.
const SAMPLE: usize = 4;
/// Extra reads of a sector that read differently, before it is called unsure.
const VERIFY_TRIES: u32 = 8;

/// The drive, as this reads it.
pub trait Raw {
    /// Why a read stopped altogether (the disc is gone).
    type Fail;
    /// Sectors inside the disc, at most [`MAX_RAW_SECTORS`]; the second answer marks the ones that
    /// never read, which are silence.
    fn span(&self, lba: i64, count: usize) -> Result<(Vec<u8>, Vec<bool>), Self::Fail>;
    /// One sector, tried once.
    fn sector(&self, lba: i64) -> Result<Option<Vec<u8>>, Self::Fail>;
    /// Makes the drive forget what it has cached around a sector.
    fn flush(&self, lba: i64);
    /// The sector after the last one.
    fn lead_out(&self) -> i64;
}

/// What was read ahead: verified sectors from `next` on.
#[derive(Default)]
pub struct Ahead {
    next: i64,
    ready: VecDeque<(Vec<u8>, u8)>,
    /// The last sectors given or read, which the next block is lined up with.
    tail: Vec<u8>,
}

/// One reading of a block.
struct Pass {
    bytes: Vec<u8>,
    bad: Vec<bool>,
    /// Sectors from a request that had landed off and was lined up.
    moved: Vec<bool>,
}

impl Ahead {
    /// Verified sectors inside the disc into `out`, with a flag byte each into `marks`.
    pub fn read<R: Raw>(
        &mut self,
        raw: &R,
        lba: i64,
        out: &mut [u8],
        marks: &mut [u8],
    ) -> Result<(), R::Fail> {
        if lba != self.next {
            *self = Ahead {
                next: lba,
                ..Ahead::default()
            };
        }
        for (sector, mark) in out.chunks_exact_mut(SECTOR_BYTES).zip(marks) {
            if self.ready.is_empty() {
                self.fill(raw)?;
            }
            let Some((bytes, flag)) = self.ready.pop_front() else {
                break; // past the lead-out: silence
            };
            sector.copy_from_slice(&bytes);
            *mark = flag;
            self.next += 1;
        }
        Ok(())
    }

    /// Reads the next block ahead.
    fn fill<R: Raw>(&mut self, raw: &R) -> Result<(), R::Fail> {
        let from = self.next;
        let to = (from + BLOCK).min(raw.lead_out());
        if from >= to {
            return Ok(());
        }
        let count = (to - from) as usize;
        // With nothing before it, the block starts a little early, so the second reading has
        // something of the first's to be lined up with.
        let lead = if self.tail.is_empty() {
            (from.min(OVERLAP as i64)) as usize
        } else {
            OVERLAP
        };
        let start = from - lead as i64;
        let seed = std::mem::take(&mut self.tail);
        let a = pass(raw, start, to, &seed, MAX_RAW_SECTORS)?;
        raw.flush(from);
        // At the very start of the disc there is no earlier sector to line up with: the first few
        // are taken from the first reading, and read once more on their own below.
        let given = lead.max(OVERLAP).min(lead + count);
        let known = &a.bytes[..given * SECTOR_BYTES];
        let b = pass(raw, start, to, known, MAX_RAW_SECTORS / 2)?;
        for i in lead..lead + count {
            let r = i * SECTOR_BYTES..(i + 1) * SECTOR_BYTES;
            if i < given && !a.bad[i] {
                let x = &a.bytes[r];
                let got = match raw.sector(start + i as i64)? {
                    Some(now) if now == x => (now, 0),
                    now => settle(raw, start + i as i64, now)?,
                };
                self.ready.push_back(got);
                continue;
            }
            let (x, y) = (&a.bytes[r.clone()], &b.bytes[r]);
            let (sector, flag) = match (a.bad[i], b.bad[i]) {
                (true, true) => (vec![0; SECTOR_BYTES], flags::UNREADABLE),
                (false, false) if x == y => {
                    let moved = a.moved[i] || b.moved[i];
                    (x.to_vec(), if moved { flags::CORRECTED } else { 0 })
                }
                (a_bad, b_bad) => {
                    let last = if !b_bad {
                        Some(y)
                    } else if !a_bad {
                        Some(x)
                    } else {
                        None
                    };
                    settle(raw, start + i as i64, last.map(<[u8]>::to_vec))?
                }
            };
            self.ready.push_back((sector, flag));
        }
        let keep = self.ready.len().saturating_sub(OVERLAP);
        if self.ready.len() >= OVERLAP {
            self.tail = self
                .ready
                .iter()
                .skip(keep)
                .flat_map(|(s, _)| s.iter().copied())
                .collect();
        }
        Ok(())
    }
}

/// Reads one sector until two readings in a row agree.
fn settle<R: Raw>(raw: &R, lba: i64, mut last: Option<Vec<u8>>) -> Result<(Vec<u8>, u8), R::Fail> {
    for _ in 0..VERIFY_TRIES {
        raw.flush(lba);
        let Some(now) = raw.sector(lba)? else {
            continue;
        };
        if last.as_ref() == Some(&now) {
            return Ok((now, flags::CORRECTED));
        }
        last = Some(now);
    }
    Ok(match last {
        Some(s) => (s, flags::UNSURE),
        None => (vec![0; SECTOR_BYTES], flags::UNREADABLE),
    })
}

/// Sectors `from..to` in requests of up to `first` sectors, then of the most a drive takes, each
/// lined up with what came before. `seed` is what the first sectors are known to be, if anything.
fn pass<R: Raw>(raw: &R, from: i64, to: i64, seed: &[u8], first: usize) -> Result<Pass, R::Fail> {
    let count = (to - from) as usize;
    let want = count * SECTOR_BYTES;
    let mut p = Pass {
        bytes: Vec::with_capacity(want + MAX_RAW_SECTORS * SECTOR_BYTES),
        bad: vec![false; count],
        moved: vec![false; count],
    };
    p.bytes.extend_from_slice(&seed[..seed.len().min(want)]);
    let mut most = first;
    while p.bytes.len() < want {
        let have = p.bytes.len();
        let back = (have / SECTOR_BYTES).min(OVERLAP);
        let lo = from + (have / SECTOR_BYTES - back) as i64;
        let n = usize::try_from(raw.lead_out() - lo)
            .unwrap_or(0)
            .min(most.max(back + 1));
        most = MAX_RAW_SECTORS;
        if n <= back {
            break;
        }
        let (bytes, bad) = raw.span(lo, n)?;
        // Where the new sectors carry on from what is there, if the drive landed where it was sent.
        let at = have - (lo - from) as usize * SECTOR_BYTES;
        let shift = if back == OVERLAP && !bad[..back].contains(&true) {
            landed_off(&p.bytes[have - SECTOR_BYTES * 2..], &bytes, at)
        } else {
            0
        };
        let start = at.saturating_add_signed(shift * SAMPLE as isize);
        let new = bytes.get(start..).unwrap_or_default();
        if new.is_empty() {
            break;
        }
        p.bytes.extend_from_slice(new);
        let first_new = have / SECTOR_BYTES;
        for i in first_new..count.min(p.bytes.len().div_ceil(SECTOR_BYTES)) {
            p.moved[i] |= shift != 0;
        }
        for (i, b) in bad.iter().enumerate() {
            let s = (lo - from) as usize + i;
            if *b && s >= first_new && s < count {
                p.bad[s] = true;
            }
        }
    }
    // A drive that landed late has nothing for the disc's last samples.
    p.bytes.resize(want, 0);
    Ok(p)
}

/// How many samples off a request landed: where in `new` the first of the last two sectors read
/// before (`before`) is found, against where it should be, `at` being where `new` should carry on.
/// Nothing is said of silence, or when it isn't found: then the two readings of the block differ
/// and the sectors are read again.
fn landed_off(before: &[u8], new: &[u8], at: usize) -> isize {
    let window = &before[..SECTOR_BYTES];
    if window.chunks_exact(SAMPLE).all(|s| s == &window[..SAMPLE]) {
        return 0;
    }
    let Some(home) = at.checked_sub(before.len()) else {
        return 0;
    };
    let is_at = |shift: isize| {
        home.checked_add_signed(shift * SAMPLE as isize)
            .and_then(|i| new.get(i..i + SECTOR_BYTES))
            == Some(window)
    };
    if is_at(0) {
        return 0;
    }
    (1..=JITTER as isize)
        .flat_map(|d| [d, -d])
        .find(|&d| is_at(d))
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    /// A disc of noise in a drive that lands `jitter` samples off now and then, misreads some
    /// sectors the first time and can't read others at all.
    struct Fake {
        pcm: Vec<u8>,
        jitter: Vec<isize>,
        asked: Cell<usize>,
        misread: RefCell<Vec<i64>>,
        dead: Vec<i64>,
        requests: RefCell<Vec<(i64, usize)>>,
    }

    impl Fake {
        fn new(sectors: usize) -> Fake {
            let mut x = 0x2545_f491_4f6c_dd1du64;
            let pcm = (0..sectors * SECTOR_BYTES)
                .map(|_| {
                    x ^= x << 13;
                    x ^= x >> 7;
                    x ^= x << 17;
                    x as u8
                })
                .collect();
            Fake {
                pcm,
                jitter: vec![0],
                asked: Cell::new(0),
                misread: RefCell::default(),
                dead: Vec::new(),
                requests: RefCell::default(),
            }
        }

        fn at(&self, lba: i64, count: usize, off: isize) -> Vec<u8> {
            let from = lba as isize * SECTOR_BYTES as isize + off * SAMPLE as isize;
            (from..from + (count * SECTOR_BYTES) as isize)
                .map(|i| {
                    usize::try_from(i)
                        .ok()
                        .and_then(|i| self.pcm.get(i))
                        .copied()
                        .unwrap_or(0)
                })
                .collect()
        }
    }

    impl Raw for Fake {
        type Fail = ();
        fn span(&self, lba: i64, count: usize) -> Result<(Vec<u8>, Vec<bool>), ()> {
            assert!(count <= MAX_RAW_SECTORS && lba >= 0 && lba + count as i64 <= self.lead_out());
            self.requests.borrow_mut().push((lba, count));
            let n = self.asked.replace(self.asked.get() + 1);
            let mut b = self.at(lba, count, self.jitter[n % self.jitter.len()]);
            let mut bad = vec![false; count];
            for i in 0..count {
                let s = lba + i as i64;
                if self.dead.contains(&s) {
                    b[i * SECTOR_BYTES..(i + 1) * SECTOR_BYTES].fill(0);
                    bad[i] = true;
                }
                let hit = self.misread.borrow().iter().position(|&m| m == s);
                if let Some(at) = hit {
                    self.misread.borrow_mut().remove(at);
                    b[i * SECTOR_BYTES + 100] ^= 0x55;
                }
            }
            Ok((b, bad))
        }
        fn sector(&self, lba: i64) -> Result<Option<Vec<u8>>, ()> {
            Ok((!self.dead.contains(&lba)).then(|| self.at(lba, 1, 0)))
        }
        fn flush(&self, _: i64) {}
        fn lead_out(&self) -> i64 {
            (self.pcm.len() / SECTOR_BYTES) as i64
        }
    }

    fn read(a: &mut Ahead, f: &Fake, lba: i64, count: usize) -> (Vec<u8>, Vec<u8>) {
        let (mut b, mut m) = (vec![0; count * SECTOR_BYTES], vec![0; count]);
        a.read(f, lba, &mut b, &mut m).unwrap();
        (b, m)
    }

    #[test]
    fn a_good_drive_reads_ahead_and_joins_exactly() {
        let f = Fake::new(1000);
        let mut a = Ahead::default();
        let mut all = Vec::new();
        for lba in (0..1000).step_by(50) {
            let (b, m) = read(&mut a, &f, lba, 50);
            assert_eq!(m, vec![0; 50]);
            all.extend(b);
        }
        assert!(all == f.pcm);
        // 1000 sectors twice, in full requests with their overlaps: far fewer than one for each ask.
        let n = f.requests.borrow().len();
        assert!(n < 110, "{n} requests");
    }

    #[test]
    fn a_drive_that_lands_off_is_lined_up() {
        let mut f = Fake::new(700);
        f.jitter = vec![0, 7, -30, 0, 412, -1];
        let mut a = Ahead::default();
        let (b, m) = read(&mut a, &f, 0, 690);
        assert!(b == f.pcm[..690 * SECTOR_BYTES]);
        assert!(m.contains(&flags::CORRECTED) && m.iter().all(|&x| x & flags::UNREADABLE == 0));
    }

    #[test]
    fn misread_sectors_are_settled_and_dead_ones_told() {
        let mut f = Fake::new(400);
        f.misread = RefCell::new(vec![40, 200]);
        f.dead = vec![90];
        let mut a = Ahead::default();
        let (b, m) = read(&mut a, &f, 10, 300);
        assert_eq!(m[30], flags::CORRECTED);
        assert_eq!(m[190], flags::CORRECTED);
        assert_eq!(m[80], flags::UNREADABLE);
        assert_eq!(m.iter().filter(|&&x| x != 0).count(), 3);
        let mut want = f.pcm[10 * SECTOR_BYTES..310 * SECTOR_BYTES].to_vec();
        want[80 * SECTOR_BYTES..81 * SECTOR_BYTES].fill(0);
        assert!(b == want);
    }

    #[test]
    fn a_jump_and_the_lead_out() {
        let f = Fake::new(500);
        let mut a = Ahead::default();
        read(&mut a, &f, 0, 10);
        let (b, _) = read(&mut a, &f, 480, 20);
        assert!(b == f.pcm[480 * SECTOR_BYTES..]);
        let (b, m) = read(&mut a, &f, 500, 2);
        assert!(b.iter().all(|&x| x == 0) && m == [0, 0]);
    }
}
