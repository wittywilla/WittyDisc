// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Reading bits from the top of each byte down (FLAC, and CHD's map and Huffman data, which are
//! packed the same way), and the FLAC checksums. Reading past the end gives zeroes and sets
//! `short`, so a loop over hostile data ends without a check in every step.

/// A bit reader over bytes.
#[derive(Debug, Clone, Default)]
pub(crate) struct FlacBits<'a> {
    pub(crate) b: &'a [u8],
    pos: usize,
    acc: u64,
    n: u32,
    /// Set once a read went past the end.
    pub(crate) short: bool,
}

impl<'a> FlacBits<'a> {
    pub(crate) fn new(b: &'a [u8]) -> Self {
        Self {
            b,
            ..Self::default()
        }
    }

    fn fill(&mut self) {
        while self.n <= 56 && self.pos < self.b.len() {
            self.acc |= u64::from(self.b[self.pos]) << (56 - self.n);
            self.pos += 1;
            self.n += 8;
        }
    }

    /// Takes up to 32 bits.
    pub(crate) fn read(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        if self.n < n {
            self.fill();
            if self.n < n {
                self.short = true;
                self.acc = 0;
                self.n = 0;
                return 0;
            }
        }
        let v = (self.acc >> (64 - n)) as u32;
        self.acc = if n == 64 { 0 } else { self.acc << n };
        self.n -= n;
        v
    }

    /// Takes up to 32 bits as a two's complement number.
    #[cfg(feature = "audio")]
    pub(crate) fn signed(&mut self, n: u32) -> i32 {
        if n == 0 {
            return 0;
        }
        ((self.read(n) << (32 - n)) as i32) >> (32 - n)
    }

    /// Looks at up to 32 bits without taking them. Past the end they read as zero.
    pub(crate) fn peek(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        if self.n < n {
            self.fill();
        }
        (self.acc >> (64 - n)) as u32
    }

    /// Gives up bits already seen with peek.
    pub(crate) fn skip(&mut self, n: u32) {
        if self.n < n {
            self.short = true;
            self.acc = 0;
            self.n = 0;
            return;
        }
        self.acc = if n == 64 { 0 } else { self.acc << n };
        self.n -= n;
    }

    /// Counts zero bits up to the next one bit, and takes them all.
    #[cfg(feature = "audio")]
    pub(crate) fn unary(&mut self) -> u32 {
        let mut count = 0u32;
        loop {
            if self.acc != 0 {
                let z = self.acc.leading_zeros();
                self.acc = if z + 1 >= 64 { 0 } else { self.acc << (z + 1) };
                self.n -= z + 1;
                return count.wrapping_add(z);
            }
            count = count.wrapping_add(self.n);
            self.n = 0;
            self.fill();
            if self.n == 0 {
                self.short = true;
                return count;
            }
        }
    }

    /// Drops bits up to the next whole byte.
    #[cfg(feature = "audio")]
    pub(crate) fn align(&mut self) {
        let drop = self.n & 7;
        self.acc = if drop == 0 {
            self.acc
        } else {
            self.acc << drop
        };
        self.n -= drop;
    }

    /// How many whole bytes have been taken. Call it after align.
    #[cfg(feature = "audio")]
    pub(crate) fn byte_pos(&self) -> usize {
        self.pos - (self.n / 8) as usize
    }
}

#[cfg(feature = "audio")]
const fn crc_tables() -> ([u8; 256], [u16; 256]) {
    let mut t8 = [0u8; 256];
    let mut t16 = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut c8 = i as u8;
        let mut c16 = (i as u16) << 8;
        let mut b = 0;
        while b < 8 {
            c8 = if c8 & 0x80 != 0 {
                (c8 << 1) ^ 0x07
            } else {
                c8 << 1
            };
            c16 = if c16 & 0x8000 != 0 {
                (c16 << 1) ^ 0x8005
            } else {
                c16 << 1
            };
            b += 1;
        }
        t8[i] = c8;
        t16[i] = c16;
        i += 1;
    }
    (t8, t16)
}

#[cfg(feature = "audio")]
const TABLES: ([u8; 256], [u16; 256]) = crc_tables();

/// FLAC's frame header checksum (polynomial 0x07).
#[cfg(feature = "audio")]
pub(crate) fn crc8(b: &[u8]) -> u8 {
    b.iter().fold(0u8, |c, &x| TABLES.0[usize::from(c ^ x)])
}

/// FLAC's frame checksum (polynomial 0x8005).
#[cfg(feature = "audio")]
pub(crate) fn crc16(b: &[u8]) -> u16 {
    b.iter().fold(0u16, |c, &x| {
        (c << 8) ^ TABLES.1[usize::from(((c >> 8) as u8) ^ x)]
    })
}

#[cfg(all(test, feature = "audio"))]
mod tests {
    use super::*;

    #[test]
    fn bits_read_from_the_top() {
        let mut r = FlacBits::new(&[0b1010_0000, 0b1000_0000, 0xff]);
        assert_eq!(r.read(3), 0b101);
        assert_eq!(r.unary(), 5);
        r.align();
        assert_eq!(r.byte_pos(), 2);
        assert_eq!(r.signed(8), -1);
        assert!(!r.short);
        assert_eq!(r.read(1), 0);
        assert!(r.short);
    }

    #[test]
    fn checksums_match_flac() {
        // The check values of CRC-8 (0x07) and CRC-16/UMTS (0x8005) for "123456789".
        assert_eq!(crc8(b"123456789"), 0xf4);
        assert_eq!(crc16(b"123456789"), 0xfee8);
    }
}
