// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The contract between a player and a disc engine's module: what a player
//! should show right now, which bytes to decode, what to draw over them and
//! where the buttons are. WittyDVD and WittyBluray each implement it in their
//! engine crate, which both their module and WittyMediaPlayer use.
//!
//! A session hands a player byte ranges to decode itself. WittyMediaPlayer decodes them directly; a module's
//! routes (`witty-disc-routes`) have the host transcode them for the apps.

pub mod log;
mod types;

#[cfg(test)]
mod tests;

pub use types::*;
