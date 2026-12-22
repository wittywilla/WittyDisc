// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Disc images read as discs, shared by WittyCD, WittyDVD, WittyBluray and WittyMediaPlayer.
//!
//! It reads cue sheets (with BIN, WAV, AIFF or FLAC audio), cdrdao TOC files, CloneCD CCD, Nero NRG,
//! MAME CHD (LZMA, zlib and FLAC hunks) and bare raw images into a [`Disc`]: its tracks, with the
//! sectors behind them, CD-TEXT and the rest of what the image says. A data track's user data is read
//! with [`Disc::read_user_data`] whatever its sector mode, so a DVD or Blu-ray file system can be read
//! from inside an image. With the `audio` feature, an audio CD's tracks play as one gapless
//! `Stream`, readable at any offset by any number of listeners, as PCM, WAV or FLAC (its own
//! encoder), with de-emphasis and loops, and it also reads CD-TEXT and CD+G graphics, works out an
//! audio disc's ids for album lookups and checks a whole disc. Without it (the DVD and Blu-ray
//! modules) none of that is compiled, and CD-TEXT and graphics are simply not read.
//!
//! No reader recurses on what an image says, and every chain an image controls is capped, so a
//! crafted image can't run a small stack out (see the small-stack tests).
//!
//! It is pure Rust with no network and no `unsafe`, and reads files only through [`fs::Fs`].

mod bits;
mod ccd;
mod cdtext;
mod chd;
#[cfg(feature = "audio")]
mod check;
mod cue;
mod disc;
#[cfg(feature = "audio")]
mod discid;
mod error;
#[cfg(feature = "audio")]
pub mod flac;
pub mod fs;
#[cfg(feature = "audio")]
mod graphics;
mod inspect;
mod lzma;
mod mds;
mod nrg;
#[cfg(feature = "audio")]
pub mod ripsum;
mod sheetfiles;
mod source;
#[cfg(feature = "audio")]
mod stream;
mod toc;
mod userdata;

#[cfg(test)]
mod tests;

#[cfg(feature = "audio")]
pub use check::{Facts, Finding, Report, Severity};
pub use disc::{is_image_name, may_be_raw};
#[cfg(feature = "audio")]
pub use discid::Toc;
pub use error::{Error, ErrorKind, Result};
#[cfg(feature = "audio")]
pub use ripsum::{ACCURATE_RIP_HOST, CTDB_HOST, VERIFY_HOSTS, VERIFY_NOTICE};
pub use sheetfiles::sheet_files;
#[cfg(feature = "audio")]
pub use stream::{HIDDEN_TRACK_NUMBER, MAX_LOOPS, Stream, Wav};
pub use userdata::UserData;

use fs::{Fs, Src};
use serde::{Deserialize, Serialize};
use std::{collections::HashMap, path::PathBuf, sync::Arc};

/// One sector of CD audio: 1/75 of a second.
pub const SECTOR_BYTES: i64 = 2352;
/// The stereo samples in a sector.
pub const SECTOR_SAMPLES: i64 = 588;
/// One stereo sample: two 16-bit values.
pub const SAMPLE_BYTES: i64 = 4;
/// What every audio CD plays at.
pub const SAMPLE_RATE: i64 = 44100;
/// Sectors per second, the F of MM:SS:FF.
pub const FRAMES_PER_SECOND: i64 = 75;
/// The 2 seconds before LBA 0, in sectors: MM:SS:FF counts them on a real disc, and disc IDs add
/// them to every offset.
pub const LEAD_IN: i64 = 150;
/// The longest audio CD there can be: 99:59:74.
pub const MAX_SECTORS: i64 = 450_000;
/// The most sectors any image may describe: a 128 GB Blu-ray in 2048-byte sectors, with room to
/// spare. Data tracks can run this far; audio stops at [`MAX_SECTORS`].
pub const MAX_DISC_SECTORS: i64 = 1 << 26;
/// The user data in one data sector, whatever the mode it is stored in.
pub const USER_DATA_BYTES: usize = 2048;
/// The most a disc's table of contents can hold.
pub const MAX_TRACKS: i64 = 99;
pub(crate) const MAX_INDEXES: usize = 100;
/// Bounds any text or chunk read whole from a sheet or footer.
pub(crate) const MAX_SHEET: i64 = 4 << 20;
/// The lead-out and lead-in between a CD-Extra's two sessions.
pub(crate) const SESSION_GAP: i64 = 11400;

/// An index point inside a track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Index {
    /// Its number, 2 and up.
    pub number: i64,
    /// Where it starts, in sectors from LBA 0.
    pub lba: i64,
}

/// One track of the table of contents, data tracks included.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    /// 1 to 99.
    pub number: i64,
    /// False for a data track, which is listed and never played.
    pub audio: bool,
    /// AUDIO, MODE1/2352 and so on.
    pub mode: String,
    /// Where index 0 starts, in sectors from LBA 0.
    pub pregap: i64,
    /// Where index 1 starts.
    pub start: i64,
    /// Where the next track's pregap starts.
    pub end: i64,
    /// Indexes above 1.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub indexes: Vec<Index>,
    /// Mastered with pre-emphasis.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pre_emphasis: bool,
    /// The copy-permitted flag.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub copy_allowed: bool,
    /// The four-channel flag.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub four_channel: bool,
    /// The track's ISRC.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub isrc: String,
    /// The session it is in, 0 when the image doesn't say.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub session: i64,
    /// What the disc says about the track.
    pub text: Text,
}

#[cfg(feature = "audio")]
pub(crate) fn is_zero_ref(v: &i64) -> bool {
    *v == 0
}

fn is_zero(v: &i64) -> bool {
    *v == 0
}

impl Track {
    /// The track's length from index 1 to its end.
    pub fn sectors(&self) -> i64 {
        self.end - self.start
    }
}

/// What a disc says about itself or about one track.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    /// TITLE.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    /// PERFORMER.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub performer: String,
    /// SONGWRITER.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub songwriter: String,
    /// COMPOSER.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub composer: String,
    /// ARRANGER.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub arranger: String,
    /// MESSAGE.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
}

/// Something worth telling the owner about an image that still plays.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Warning {
    /// A short code, such as `truncated`.
    pub code: String,
    /// A sentence.
    pub message: String,
}

/// A run of sectors on the disc and where its audio comes from.
#[derive(Clone, Default)]
pub(crate) struct Extent {
    pub(crate) lba: i64,
    pub(crate) sectors: i64,
    /// `None`: silence.
    pub(crate) src: Option<Src>,
    /// Of the first sector in `src`.
    pub(crate) offset: i64,
    /// Bytes from one sector to the next; 0 means [`SECTOR_BYTES`].
    pub(crate) stride: i64,
    pub(crate) big_endian: bool,
    /// The image states the byte order, so it isn't guessed.
    pub(crate) declared: bool,
    /// A data track's sectors, never read as audio.
    pub(crate) data: bool,
}

/// Where a disc's CD+G subcode packets are.
#[cfg(feature = "audio")]
#[derive(Clone)]
pub(crate) struct Subcode {
    pub(crate) src: Src,
    pub(crate) offset: i64,
    /// Bytes from one sector's packets to the next.
    pub(crate) stride: i64,
    /// The sector the packets start at; -1 until it is settled (a `.cdg` file).
    pub(crate) first: i64,
    pub(crate) size: i64,
}

/// An opened CD image.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Disc {
    /// The path it was opened by.
    #[serde(skip)]
    pub path: PathBuf,
    /// The image's form: cue, toc, ccd, nrg, chd or raw.
    pub format: String,
    /// Its tracks, data tracks included.
    pub tracks: Vec<Track>,
    /// What it says about itself.
    pub text: Text,
    /// The disc's barcode, if it says.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub catalog: String,
    /// REM GENRE.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub genre: String,
    /// REM DATE.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub date: String,
    /// From the sheet (REM DISCNUMBER), 0 when it doesn't say.
    #[serde(skip_serializing_if = "is_zero")]
    pub disc_number: i64,
    /// 2 for a CD-Extra.
    pub sessions: i64,
    /// Track 1's pregap holds audio that is not silence.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub hidden_track: bool,
    /// Why this disc would not sound like music: "dts" or "noise" with a plain warning alongside
    /// it, "" for a normal disc.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub problem: String,
    /// What is worth telling the owner.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<Warning>,
    /// The image holds CD+G subcode (a karaoke disc).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub has_graphics: bool,

    #[serde(skip)]
    pub(crate) fs: Arc<dyn Fs>,
    #[serde(skip)]
    pub(crate) extents: Vec<Extent>,
    /// The files opened, by path, with their sizes.
    #[serde(skip)]
    pub(crate) files: HashMap<PathBuf, (Src, u64)>,
    #[cfg(feature = "audio")]
    #[serde(skip)]
    pub(crate) sub: Option<Subcode>,
}

impl std::fmt::Debug for Disc {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Disc")
            .field("path", &self.path)
            .field("format", &self.format)
            .field("tracks", &self.tracks)
            .field("warnings", &self.warnings)
            .finish_non_exhaustive()
    }
}
