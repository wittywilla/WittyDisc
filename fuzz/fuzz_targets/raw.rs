// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A bare image with no sheet: the input is the start of the file, and zeros or a pattern follow.

#![no_main]

use libfuzzer_sys::fuzz_target;
use witty_disc_fuzz::{File, MemFs};

fuzz_target!(|data: &[u8]| {
    let Some((&form, rest)) = data.split_first() else {
        return;
    };
    let mut b = rest.to_vec();
    b.resize(b.len() + usize::from(form) * 1024, 0);
    let name = ["x.bin", "x.iso", "x.img", "x.mdf"][usize::from(form % 4)];
    MemFs::default().with(name, File::new(b)).open(name);
});
