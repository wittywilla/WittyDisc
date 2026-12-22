// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Raw LZMA as CHD stores it.
//!
//! A decoder written from the published description of the format, for the audio inside CHD
//! images. There is no stream header: the caller knows the settings and exactly how many bytes
//! should come out. Output goes straight into the buffer it was asked to fill, which is also the
//! history that matches copy from, so a hostile stream can't reach past what has already been
//! written or make it use more memory than the caller gave it.

use std::fmt;

/// The error for LZMA data that is cut short, damaged or asks for something impossible.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LzmaError;

impl fmt::Display for LzmaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("this LZMA data is damaged")
    }
}

impl std::error::Error for LzmaError {}

const STATES: usize = 12;
/// The most position bits a stream can use.
const POS_BITS: u32 = 4;
const ALIGN: u32 = 4;
const LEN_LOW: u32 = 3;
const LEN_MID: u32 = 3;
const LEN_HIGH: u32 = 8;
const END_MODEL: u32 = 14;
const FULL_DIST: usize = 128;

// Where each table starts in the one array of probabilities.
const IS_MATCH: usize = 0;
const IS_REP: usize = IS_MATCH + (STATES << POS_BITS);
const IS_REP_G0: usize = IS_REP + STATES;
const IS_REP_G1: usize = IS_REP_G0 + STATES;
const IS_REP_G2: usize = IS_REP_G1 + STATES;
const IS_REP0_LONG: usize = IS_REP_G2 + STATES;
const POS_SLOT: usize = IS_REP0_LONG + (STATES << POS_BITS);
const POS_SPECIAL: usize = POS_SLOT + (4 << 6);
const POS_ALIGN: usize = POS_SPECIAL + 1 + FULL_DIST - END_MODEL as usize;
const LEN_MATCH: usize = POS_ALIGN + (1 << ALIGN);
const LEN_SIZE: usize = 2 + (2 << POS_BITS << LEN_LOW) + (1 << LEN_HIGH);
const LEN_REP: usize = LEN_MATCH + LEN_SIZE;
const LITERAL: usize = LEN_REP + LEN_SIZE;

const PROB_INIT: u16 = 1 << 10;

/// Keeps its probability tables between calls, since there is one call for every block of a disc.
#[derive(Debug, Default)]
pub(crate) struct LzmaDecoder {
    probs: Vec<u16>,
}

/// One decode in progress: the tables, the input and the range coder's state.
struct Run<'a> {
    probs: &'a mut [u16],
    src: &'a [u8],
    pos: usize,
    rng: u32,
    code: u32,
    short: bool,
}

impl Run<'_> {
    fn next(&mut self) -> u32 {
        match self.src.get(self.pos) {
            Some(&v) => {
                self.pos += 1;
                u32::from(v)
            }
            None => {
                self.short = true;
                0
            }
        }
    }

    fn normalize(&mut self) {
        if self.rng < 1 << 24 {
            self.rng <<= 8;
            self.code = self.code << 8 | self.next();
        }
    }

    /// Decodes one bit against a probability, and moves the probability toward it.
    fn bit(&mut self, at: usize) -> u32 {
        self.normalize();
        let p = u32::from(self.probs[at]);
        let bound = (self.rng >> 11).wrapping_mul(p);
        if self.code < bound {
            self.rng = bound;
            self.probs[at] = (p + (((1 << 11) - p) >> 5)) as u16;
            return 0;
        }
        self.rng = self.rng.wrapping_sub(bound);
        self.code = self.code.wrapping_sub(bound);
        self.probs[at] = (p - (p >> 5)) as u16;
        1
    }

    /// Decodes bits that are equally likely either way.
    fn direct(&mut self, n: u32) -> u32 {
        let mut v = 0u32;
        for _ in 0..n {
            self.normalize();
            self.rng >>= 1;
            v <<= 1;
            if self.code >= self.rng {
                self.code = self.code.wrapping_sub(self.rng);
                v |= 1;
            }
        }
        v
    }

    /// Decodes `n` bits through a tree of probabilities, top bit first.
    fn tree(&mut self, base: usize, n: u32) -> u32 {
        let mut m = 1u32;
        for _ in 0..n {
            m = m << 1 | self.bit(base + m as usize);
        }
        m - (1 << n)
    }

    /// The same with the lowest bit first.
    fn tree_reverse(&mut self, base: usize, n: u32) -> u32 {
        let (mut m, mut v) = (1u32, 0u32);
        for i in 0..n {
            let b = self.bit(base + m as usize);
            m = m << 1 | b;
            v |= b << i;
        }
        v
    }

    fn length(&mut self, base: usize, pos_state: u32) -> u32 {
        let ps = pos_state as usize;
        if self.bit(base) == 0 {
            return self.tree(base + 2 + (ps << LEN_LOW), LEN_LOW);
        }
        if self.bit(base + 1) == 0 {
            return (1 << LEN_LOW)
                + self.tree(
                    base + 2 + (1 << POS_BITS << LEN_LOW) + (ps << LEN_MID),
                    LEN_MID,
                );
        }
        (1 << LEN_LOW) + (1 << LEN_MID) + self.tree(base + 2 + (2 << POS_BITS << LEN_LOW), LEN_HIGH)
    }
}

impl LzmaDecoder {
    /// Fills `dst` from `src`, with the settings given. It is an error if `src` runs out or asks
    /// for anything impossible before `dst` is full.
    pub(crate) fn decode(
        &mut self,
        dst: &mut [u8],
        src: &[u8],
        lc: u32,
        lp: u32,
        pb: u32,
    ) -> Result<(), LzmaError> {
        if lc > 8 || lp > 4 || pb > POS_BITS {
            return Err(LzmaError);
        }
        let need = LITERAL + (0x300usize << (lc + lp));
        self.probs.clear();
        self.probs.resize(need, PROB_INIT);
        if src.len() < 5 || src[0] != 0 {
            return Err(LzmaError);
        }
        let code = u32::from_be_bytes([src[1], src[2], src[3], src[4]]);
        if code == 0xffff_ffff {
            return Err(LzmaError);
        }
        let mut z = Run {
            probs: &mut self.probs,
            src,
            pos: 5,
            rng: 0xffff_ffff,
            code,
            short: false,
        };
        z.run(dst, lc, lp, pb)
    }
}

impl Run<'_> {
    fn run(&mut self, dst: &mut [u8], lc: u32, lp: u32, pb: u32) -> Result<(), LzmaError> {
        let mut state = 0u32;
        let (mut rep0, mut rep1, mut rep2, mut rep3) = (0u32, 0u32, 0u32, 0u32);
        let (pb_mask, lp_mask) = ((1u32 << pb) - 1, (1u32 << lp) - 1);
        let mut at = 0usize;
        while at < dst.len() {
            if self.short {
                return Err(LzmaError);
            }
            let pos_state = at as u32 & pb_mask;
            if self.bit(IS_MATCH + ((state << POS_BITS) + pos_state) as usize) == 0 {
                // A literal byte, predicted from the one before it.
                let prev = if at > 0 { u32::from(dst[at - 1]) } else { 0 };
                let lit = LITERAL
                    + 0x300 * ((((at as u32 & lp_mask) << lc) + (prev >> (8 - lc))) as usize);
                let mut sym = 1u32;
                if state >= 7 {
                    // Just after a match, the byte the match would have given next is a good guess.
                    if u64::from(rep0) >= at as u64 {
                        return Err(LzmaError);
                    }
                    let mut matched = u32::from(dst[at - rep0 as usize - 1]);
                    while sym < 0x100 {
                        let mb = matched >> 7 & 1;
                        matched <<= 1;
                        let b = self.bit(lit + (((1 + mb) << 8) + sym) as usize);
                        sym = sym << 1 | b;
                        if mb != b {
                            break;
                        }
                    }
                }
                while sym < 0x100 {
                    sym = sym << 1 | self.bit(lit + sym as usize);
                }
                dst[at] = sym as u8;
                at += 1;
                state = match state {
                    0..=3 => 0,
                    4..=9 => state - 3,
                    _ => state - 6,
                };
                continue;
            }

            let mut n;
            if self.bit(IS_REP + state as usize) != 0 {
                // A match at one of the last four distances.
                if at == 0 {
                    return Err(LzmaError);
                }
                if self.bit(IS_REP_G0 + state as usize) == 0 {
                    if self.bit(IS_REP0_LONG + ((state << POS_BITS) + pos_state) as usize) == 0 {
                        // One byte, from the last distance.
                        if u64::from(rep0) >= at as u64 {
                            return Err(LzmaError);
                        }
                        dst[at] = dst[at - rep0 as usize - 1];
                        at += 1;
                        state = if state < 7 { 9 } else { 11 };
                        continue;
                    }
                } else {
                    let d;
                    if self.bit(IS_REP_G1 + state as usize) == 0 {
                        d = rep1;
                    } else {
                        if self.bit(IS_REP_G2 + state as usize) == 0 {
                            d = rep2;
                        } else {
                            d = rep3;
                            rep3 = rep2;
                        }
                        rep2 = rep1;
                    }
                    rep1 = rep0;
                    rep0 = d;
                }
                n = self.length(LEN_REP, pos_state);
                state = if state < 7 { 8 } else { 11 };
            } else {
                // A match at a new distance.
                (rep3, rep2, rep1) = (rep2, rep1, rep0);
                n = self.length(LEN_MATCH, pos_state);
                state = if state < 7 { 7 } else { 10 };
                let ls = n.min(3) as usize;
                let slot = self.tree(POS_SLOT + (ls << 6), 6);
                if slot < 4 {
                    rep0 = slot;
                } else {
                    let footer = (slot >> 1) - 1;
                    rep0 = (2 | (slot & 1)) << footer;
                    if slot < END_MODEL {
                        let base = (POS_SPECIAL + rep0 as usize).wrapping_sub(slot as usize);
                        rep0 = rep0.wrapping_add(self.tree_reverse(base, footer));
                    } else {
                        rep0 = rep0.wrapping_add(self.direct(footer - ALIGN) << ALIGN);
                        rep0 = rep0.wrapping_add(self.tree_reverse(POS_ALIGN, ALIGN));
                    }
                }
                if rep0 == 0xffff_ffff {
                    // An end marker before the end: something is missing.
                    return Err(LzmaError);
                }
            }
            if u64::from(rep0) >= at as u64 {
                return Err(LzmaError);
            }
            n += 2;
            if u64::from(n) > (dst.len() - at) as u64 {
                return Err(LzmaError);
            }
            // One byte at a time on purpose: a match can overlap what it is writing.
            let from = at - rep0 as usize - 1;
            for i in 0..n as usize {
                dst[at + i] = dst[from + i];
            }
            at += n as usize;
        }
        if self.short {
            return Err(LzmaError);
        }
        Ok(())
    }
}
