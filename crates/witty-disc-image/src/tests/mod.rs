// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The Go tests, ported with the same inputs. Each file is the Go file of the same name.
#![allow(clippy::all)]

pub(crate) mod util;

mod audit;
mod ccd;
mod chd;
mod flacdec;
mod foreign;
mod images;
mod fuzz;
mod fuzz_chd;
mod fuzz_formats;
mod no_network;
mod nrg;
mod small_stack;
mod tocfile;
mod wittycd;
