// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The Go tests, ported with the same inputs. Each file is the Go file of the same name. They lean
//! on streams, FLAC and CD-TEXT, so they need the `audio` feature; `images` (the image readers and
//! user data) and `no_network` run with or without it.
#![allow(clippy::all)]

#[cfg(feature = "audio")]
pub(crate) mod util;

#[cfg(feature = "audio")]
mod audit;
#[cfg(feature = "audio")]
mod ccd;
#[cfg(feature = "audio")]
mod chd;
#[cfg(feature = "audio")]
mod flacdec;
#[cfg(feature = "audio")]
mod foreign;
#[cfg(feature = "audio")]
mod fuzz;
#[cfg(feature = "audio")]
mod fuzz_chd;
#[cfg(feature = "audio")]
mod fuzz_formats;
mod images;
mod no_network;
#[cfg(feature = "audio")]
mod nrg;
mod range;
// Against libcdio, libcdio-paranoia, libdiscid and flac; Windows has no packaged libcdio.
#[cfg(all(feature = "audio", not(windows)))]
mod reference;
#[cfg(feature = "audio")]
mod small_stack;
#[cfg(feature = "audio")]
mod tocfile;
#[cfg(feature = "audio")]
mod wittycd;
