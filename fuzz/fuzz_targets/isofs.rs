// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A data disc's file system (UDF or ISO 9660): open it, list it and read the first few files.

#![no_main]

use libfuzzer_sys::fuzz_target;
use witty_disc_fuzz::Sparse;
use witty_isofs::{Disc, Image};

/// Whole discs to write over, so that an empty corpus still starts inside the walk.
const BASES: &[&[u8]] = &[
    include_bytes!("../seeds/isofs/iso9660"),
    include_bytes!("../seeds/isofs/udf"),
    include_bytes!("../seeds/isofs/udf-metadata"),
    include_bytes!("../seeds/isofs/udf-sparable"),
    include_bytes!("../seeds/isofs/udf-virtual"),
];

fuzz_target!(|data: &[u8]| {
    let image = Sparse::from_input(data, BASES);
    let size = image.size();
    let Ok(d) = Disc::from_image("fuzz", image, size) else {
        return;
    };
    let mut buf = [0u8; 4096];
    for f in d.files().into_iter().take(8) {
        let _ = d.find(&f.path);
        let _ = d.read_file(&f.path, 1 << 16);
        let _ = d.read_at_file(f, &mut buf, f.size / 2);
        let _ = d.reader(f).read_at(&mut buf, f.size.saturating_sub(1));
    }
    let _ = d.read_sectors(16, 2);
});
