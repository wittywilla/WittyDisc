// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The contract between a player and a disc engine's module: what a player
//! should show right now, which bytes to decode, what to draw over them and
//! where the buttons are. WittyDVD and WittyBluray each implement it in their
//! own player module, so either can be updated without the other or the player.
//!
//! It follows the same rules as WittyMediaServer's disc sessions, with one
//! difference: nothing is transcoded. Where the server starts an HLS stream, a
//! session hands the player a list of byte ranges to decode itself.

mod host;
mod types;

#[cfg(test)]
mod tests;

pub use host::{Host, HostError, OpenReply, Reply};
pub use types::*;

/// This module's manifest (`docs/MODULES.md`, "The manifest").
pub const MANIFEST_JSON: &[u8] = include_bytes!("../../../module.json");
