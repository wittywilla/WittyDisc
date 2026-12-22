// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! What a small crafted image may make the reader allocate. The bytes are counted, not guessed: this
//! test binary's allocator is wrapped by `cap`. One test, so nothing else is counted with it.

use std::alloc::System;

use cap::Cap;
use witty_isofs::Disc;

#[global_allocator]
static ALLOC: Cap<System> = Cap::new(System, usize::MAX);

const S: usize = 2048;

/// The most opening any image may take above the image itself.
const PEAK_MIB: usize = 128;

fn rec(name: &[u8], lba: u32, size: u32, dir: bool, su: &[u8]) -> Vec<u8> {
    let mut r = vec![0u8; 33];
    r[2..6].copy_from_slice(&lba.to_le_bytes());
    r[10..14].copy_from_slice(&size.to_le_bytes());
    r[25] = if dir { 2 } else { 0 };
    r[32] = name.len() as u8;
    r.extend_from_slice(name);
    if name.len().is_multiple_of(2) {
        r.push(0);
    }
    r.extend_from_slice(su);
    if r.len() % 2 == 1 {
        r.push(0);
    }
    r[0] = r.len() as u8;
    r
}

fn ce(block: u32, len: u32) -> Vec<u8> {
    let mut e = vec![0u8; 28];
    e[..4].copy_from_slice(b"CE\x1c\x01");
    e[4..8].copy_from_slice(&block.to_le_bytes());
    e[20..24].copy_from_slice(&len.to_le_bytes());
    e
}

/// An image whose root is `dir_size` bytes of records, each with a name of a kilobyte that all of
/// them share, and one more folder that claims to be far larger than the image.
fn shared_long_names(dir_size: usize) -> Vec<u8> {
    let mut img = vec![0u8; 24 * S + dir_size];
    img[16 * S] = 1;
    img[16 * S + 1..16 * S + 6].copy_from_slice(b"CD001");
    let root = rec(&[0], 24, dir_size as u32, true, &[]);
    img[16 * S + 156..16 * S + 190].copy_from_slice(&root[..34]);
    img[17 * S] = 255;
    img[17 * S + 1..17 * S + 6].copy_from_slice(b"CD001");
    // The shared continuation area: NM entries that each go on, then the last.
    let mut at = 20 * S;
    for k in 0..5u8 {
        img[at..at + 5].copy_from_slice(&[b'N', b'M', 205, 1, u8::from(k < 4)]);
        img[at + 5..at + 205].fill(b'a' + k);
        at += 205;
    }
    let shared = (at - 20 * S) as u32;
    let mut at = 24 * S;
    let mut put = |r: &[u8]| {
        if at % S + r.len() > S {
            at = (at / S + 1) * S;
        }
        let fits = at + r.len() <= 24 * S + dir_size;
        if fits {
            img[at..at + r.len()].copy_from_slice(r);
            at += r.len();
        }
        fits
    };
    put(&rec(
        &[0],
        24,
        dir_size as u32,
        true,
        &[b'S', b'P', 7, 1, 0xBE, 0xEF, 0],
    ));
    put(&rec(&[1], 24, dir_size as u32, true, &[]));
    put(&rec(b"BIG", 23, 16 << 20, true, &[]));
    let mut n = 0u32;
    loop {
        // The first characters differ, so no two are one file.
        let mut su = vec![b'N', b'M', 13, 1, 1];
        su.extend_from_slice(format!("{n:08}").as_bytes());
        su.extend(ce(20, shared));
        if !put(&rec(b"F", 20, 1, false, &su)) {
            return img;
        }
        n += 1;
    }
}

#[test]
fn a_small_image_cannot_make_the_reader_take_much_memory() {
    let small = shared_long_names(64 * S);
    let d =
        Disc::from_image("small", small, (24 + 64) as u64 * S as u64).expect("a small one opens");
    let long = d.files().iter().filter(|f| f.path.len() > 1000).count();
    assert!(long > 1000, "{long} long names");
    // A count from a disc's tables sets aside only what the image has.
    let before = ALLOC.allocated();
    assert!(d.read_sectors(80, 1 << 30).expect("what is there").len() <= 8 * S);
    assert!(d.read_sectors(1 << 40, 4).is_ok_and(|b| b.is_empty()));
    assert!(ALLOC.max_allocated().saturating_sub(before) < 32 << 20);
    drop(d);

    let img = shared_long_names(15 << 20);
    let size = img.len() as u64;
    let before = ALLOC.allocated();
    let r = Disc::from_image("hostile", img, size);
    assert!(r.is_err(), "an index past every real disc's is refused");
    let peak = ALLOC.max_allocated().saturating_sub(before) >> 20;
    eprintln!("hostile image: peak {peak} MiB above the image");
    assert!(peak <= PEAK_MIB, "peak {peak} MiB, limit {PEAK_MIB} MiB");
}
