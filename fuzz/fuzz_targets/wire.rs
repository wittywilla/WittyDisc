// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Frames between a disc program and its helper. An odd first byte opens the header for the
//! fuzzer, so that its bytes land among a good header's fields.

#![no_main]

use libfuzzer_sys::fuzz_target;
use witty_disc_wire::{Frame, read_frame, write_frame};

fuzz_target!(|data: &[u8]| {
    let Some((&form, rest)) = data.split_first() else {
        return;
    };
    let message = if form % 2 == 1 {
        [b"{\"v\":1,\"id\":1,".as_slice(), rest].concat()
    } else {
        rest.to_vec()
    };
    if let Ok(f) = Frame::decode(&message) {
        let _ = f.header.get::<i64>("from");
        if f.encode().is_ok() {
            let mut out = Vec::new();
            assert!(write_frame(&mut out, &f).is_ok());
            assert!(matches!(read_frame(&mut out.as_slice()), Ok(Some(_))));
        }
    }
    let mut stream = rest;
    while let Ok(Some(_)) = read_frame(&mut stream) {}
});
