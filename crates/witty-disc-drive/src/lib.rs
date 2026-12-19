// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Optical drives through a native helper.
//!
//! Drive code (libcdio and paranoia on Linux and macOS, the system's own calls on Windows) runs
//! only in the helper program `witty-cd-drive`, a process of its own with a memory cap, so a stuck
//! drive can't hang the program reading it. This crate has no native code: it is the messages
//! between the two ([`witty_disc_wire`] frames), a [`Client`] for the program and [`serve`] for the
//! helper, which answers with a [`Backend`].
//!
//! The crate never finds or starts the helper. A module's helper is one of its declared processes
//! (`native: true`) and the module gets a socket to it from the server; WittyMediaPlayer starts
//! `witty-cd-drive` from its own folder and gives the client the child's stdin and stdout.
//!
//! Operations (`op`, then the header's fields; answers name what they carry):
//!
//! | op | asks | answer |
//! |---|---|---|
//! | `list` | | `drives`: [`Drive`]s |
//! | `open` | `path` | `toc`: the [`Toc`] of the disc in it |
//! | `read` | `from`, `count`, `verify` | the sectors as payload, then with `verify` one [`flags`] byte each |
//! | `protection` | `path` | `protection`: [`PROTECTION_NONE`], [`PROTECTION_CSS`] or [`PROTECTION_UNKNOWN`] |
//! | `size` | `path` | `bytes`: the size of a data disc, for an image of it |
//! | `readData` | `offset`, `length` | the bytes as payload |
//! | `eject` | `path` | nothing |
//! | `close` | | nothing |
//!
//! Detection only: a protected disc is reported, never unlocked.

use serde::{Deserialize, Serialize};
use witty_disc_wire::link::{self, Link};
use witty_disc_wire::{Frame, Header, WireError};

pub use link::{LinkError as DriveError, MessageSocket, Messages, Stream, Transport};

/// Bytes in a raw audio sector.
pub const SECTOR_BYTES: usize = 2352;

/// The most sectors in one `read`: with a flag byte each and the header, under a frame's 1 MiB.
pub const MAX_READ: u32 = 400;

/// The most bytes in one `readData`.
pub const MAX_DATA: u32 = 512 << 10;

/// A disc with no copy protection.
pub const PROTECTION_NONE: i32 = 0;
/// A DVD scrambled with CSS.
pub const PROTECTION_CSS: i32 = 1;
/// The drive couldn't say.
pub const PROTECTION_UNKNOWN: i32 = -1;

/// The flag byte of each sector of a verified read.
pub mod flags {
    /// The sector read differently on two reads, and was settled.
    pub const CORRECTED: u8 = 1;
    /// The sector never read the same twice; it may be wrong.
    pub const UNSURE: u8 = 2;
    /// The sector never read; it is silence.
    pub const UNREADABLE: u8 = 4;
}

/// Refusal codes, as [`WireError::code`] carries them: those every helper shares, and the drives'
/// own.
pub mod codes {
    pub use witty_disc_wire::link::codes::*;
    /// No disc in the drive, or it was taken out.
    pub const NO_DISC: &str = "no-disc";
    /// No such drive.
    pub const NO_DRIVE: &str = "no-drive";
    /// The disc has no audio track.
    pub const NOT_AUDIO: &str = "not-audio";
    /// This system gives no raw access to the drive.
    pub const NO_RAW_ACCESS: &str = "no-raw-access";
}

/// An optical drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Drive {
    /// What to open it by: `D:\` on Windows, `/dev/sr0` on Linux, `/dev/disk2` on macOS.
    pub path: String,
    /// The drive's own name, as its maker gives it.
    pub name: String,
    /// The disc's volume label.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    /// A disc is in it.
    pub media: bool,
    /// The disc in it is an audio CD.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub audio: bool,
}

/// A track of a disc in a drive. Addresses are sectors from the start of track 1's pregap
/// (`LBA`), as the drive reads them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    /// 1–99.
    pub number: u8,
    /// Its first sector.
    pub start: i64,
    /// The sector after its last.
    pub end: i64,
    /// Audio, not data.
    pub audio: bool,
    /// Recorded with pre-emphasis.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub pre_emphasis: bool,
    /// Its ISRC, when the drive gives it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub isrc: String,
}

/// A CD-TEXT field: track 0 is the disc.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Text {
    /// 0 for the disc.
    pub track: u8,
    /// `title`, `performer`, `songwriter`, `composer`, `arranger`, `message`.
    pub field: String,
    /// What it says.
    pub value: String,
}

/// The table of contents of a disc in a drive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Toc {
    /// Its tracks, in order.
    pub tracks: Vec<Track>,
    /// The lead-out's first sector.
    pub lead_out: i64,
    /// Its CD-TEXT, first block, when the drive gives it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub text: Vec<Text>,
    /// The disc's catalogue number (MCN), when the drive gives it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mcn: String,
}

/// Sectors a verified read gave.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Sectors {
    /// [`SECTOR_BYTES`] for each sector, little-endian 16-bit stereo for audio.
    pub bytes: Vec<u8>,
    /// One [`flags`] byte for each sector; all 0 for a read that wasn't verified.
    pub flags: Vec<u8>,
}

/// What the helper does, on one system. Errors are refusals ([`DriveError::refused`]).
pub trait Backend {
    /// The optical drives.
    fn list(&mut self) -> Result<Vec<Drive>, DriveError>;
    /// Opens the disc in the drive at `path`, closing any open before, and reads its TOC.
    fn open(&mut self, path: &str) -> Result<Toc, DriveError>;
    /// Reads `count` audio sectors from `from`; with `verify`, each read until it reads the same
    /// twice (paranoia, where there is one), and its flags. Sectors outside the disc are silence.
    fn read(&mut self, from: i64, count: u32, verify: bool) -> Result<Sectors, DriveError>;
    /// The copy protection the drive reports for the disc at `path`; detection only.
    fn protection(&mut self, path: &str) -> Result<i32, DriveError>;
    /// The size in bytes of the data disc at `path`, opening it for [`Backend::read_data`].
    fn size(&mut self, path: &str) -> Result<u64, DriveError>;
    /// Reads `length` bytes from `offset` of the data disc [`Backend::size`] opened.
    fn read_data(&mut self, offset: u64, length: u32) -> Result<Vec<u8>, DriveError>;
    /// Opens the tray of the drive at `path`.
    fn eject(&mut self, path: &str) -> Result<(), DriveError>;
    /// Closes what is open.
    fn close(&mut self);
}

/// A [`Backend`] as the shared serve loop's handler.
struct Drives<'a>(&'a mut dyn Backend);

impl link::Handler for Drives<'_> {
    fn handle(&mut self, req: &Frame, _: &mut dyn link::Sink) -> Result<Frame, WireError> {
        answer(self.0, &req.header)
    }
    fn close(&mut self) {
        self.0.close();
    }
}

/// Answers requests with `b` until the other end closes, then closes it.
pub fn serve(t: &mut dyn Transport, b: &mut dyn Backend) -> Result<(), witty_disc_wire::Error> {
    link::serve(t, &mut Drives(b))
}

fn answer(b: &mut dyn Backend, h: &Header) -> Result<Frame, WireError> {
    let id = h.id;
    let ok = || Header::answer(id);
    let path = || {
        h.get::<String>("path")
            .ok_or_else(|| DriveError::refused(codes::BAD_REQUEST, "No drive was named."))
    };
    let done: Result<Frame, DriveError> = match h.op.as_str() {
        "list" => b.list().map(|d| Frame::new(ok().with("drives", d))),
        "open" => path()
            .and_then(|p| b.open(&p))
            .map(|t| Frame::new(ok().with("toc", t))),
        "read" => match (h.get::<i64>("from"), h.get::<u32>("count")) {
            (Some(from), Some(count)) if count <= MAX_READ => {
                let verify = h.get::<bool>("verify").unwrap_or(false);
                b.read(from, count, verify).and_then(|s| {
                    if s.bytes.len() != count as usize * SECTOR_BYTES
                        || (verify && s.flags.len() != count as usize)
                    {
                        return Err(DriveError::refused(
                            codes::NO_READ,
                            "The drive gave back the wrong number of bytes.",
                        ));
                    }
                    let mut payload = s.bytes;
                    if verify {
                        payload.extend_from_slice(&s.flags);
                    }
                    Ok(Frame {
                        header: ok().with("count", count).with("verify", verify),
                        payload,
                    })
                })
            }
            _ => Err(DriveError::refused(
                codes::BAD_REQUEST,
                format!("A read needs from and a count of at most {MAX_READ}."),
            )),
        },
        "protection" => path()
            .and_then(|p| b.protection(&p))
            .map(|p| Frame::new(ok().with("protection", p))),
        "size" => path()
            .and_then(|p| b.size(&p))
            .map(|n| Frame::new(ok().with("bytes", n))),
        "readData" => match (h.get::<u64>("offset"), h.get::<u32>("length")) {
            (Some(offset), Some(length)) if length <= MAX_DATA => {
                b.read_data(offset, length).map(|payload| Frame {
                    header: ok(),
                    payload,
                })
            }
            _ => Err(DriveError::refused(
                codes::BAD_REQUEST,
                format!("A data read needs an offset and a length of at most {MAX_DATA}."),
            )),
        },
        "eject" => path().and_then(|p| b.eject(&p)).map(|()| Frame::new(ok())),
        "close" => {
            b.close();
            Ok(Frame::new(ok()))
        }
        other => Err(DriveError::refused(
            codes::UNSUPPORTED,
            format!("The drive helper doesn't know {other:?}."),
        )),
    };
    done.map_err(|e| match e {
        DriveError::Refused(w) => w,
        other => WireError {
            code: codes::NO_READ.into(),
            detail: other.to_string(),
        },
    })
}

/// The program's side: asks the helper over a [`Transport`], one request at a time.
pub struct Client<T: Transport> {
    link: Link<T>,
}

impl<T: Transport> Client<T> {
    /// A client talking over `t`.
    pub fn new(t: T) -> Self {
        Client { link: Link::new(t) }
    }

    fn ask(&mut self, h: Header) -> Result<Frame, DriveError> {
        self.link.ask(Frame::new(h))
    }

    fn request(&mut self, op: &str) -> Header {
        self.link.request(op)
    }

    /// What the helper said unasked since the last call (a disc taken out, say).
    pub fn take_notes(&mut self) -> Vec<Frame> {
        self.link.take_notes()
    }

    fn field<V: serde::de::DeserializeOwned>(f: &Frame, name: &str) -> Result<V, DriveError> {
        f.header
            .get(name)
            .ok_or_else(|| DriveError::Answer(format!("no {name}")))
    }

    /// The optical drives.
    pub fn list(&mut self) -> Result<Vec<Drive>, DriveError> {
        let h = self.request("list");
        let f = self.ask(h)?;
        Self::field(&f, "drives")
    }

    /// Opens the disc in a drive.
    pub fn open(&mut self, path: &str) -> Result<Toc, DriveError> {
        let h = self.request("open").with("path", path);
        let f = self.ask(h)?;
        Self::field(&f, "toc")
    }

    /// Reads up to [`MAX_READ`] audio sectors of the open disc.
    pub fn read(&mut self, from: i64, count: u32, verify: bool) -> Result<Sectors, DriveError> {
        let h = self
            .request("read")
            .with("from", from)
            .with("count", count)
            .with("verify", verify);
        let mut f = self.ask(h)?;
        let n = count as usize * SECTOR_BYTES;
        let want = if verify { n + count as usize } else { n };
        if f.payload.len() != want {
            return Err(DriveError::Answer(format!(
                "{} bytes for {count} sectors",
                f.payload.len()
            )));
        }
        let flags = if verify {
            f.payload.split_off(n)
        } else {
            vec![0; count as usize]
        };
        Ok(Sectors {
            bytes: f.payload,
            flags,
        })
    }

    /// The copy protection the drive reports.
    pub fn protection(&mut self, path: &str) -> Result<i32, DriveError> {
        let h = self.request("protection").with("path", path);
        let f = self.ask(h)?;
        Self::field(&f, "protection")
    }

    /// The size of a data disc, opening it for [`Client::read_data`].
    pub fn size(&mut self, path: &str) -> Result<u64, DriveError> {
        let h = self.request("size").with("path", path);
        let f = self.ask(h)?;
        Self::field(&f, "bytes")
    }

    /// Reads up to [`MAX_DATA`] bytes of the open data disc.
    pub fn read_data(&mut self, offset: u64, length: u32) -> Result<Vec<u8>, DriveError> {
        let h = self
            .request("readData")
            .with("offset", offset)
            .with("length", length);
        let f = self.ask(h)?;
        if f.payload.len() != length as usize {
            return Err(DriveError::Answer(format!(
                "{} bytes for {length}",
                f.payload.len()
            )));
        }
        Ok(f.payload)
    }

    /// Opens a drive's tray.
    pub fn eject(&mut self, path: &str) -> Result<(), DriveError> {
        let h = self.request("eject").with("path", path);
        self.ask(h).map(|_| ())
    }

    /// Closes what is open.
    pub fn close(&mut self) -> Result<(), DriveError> {
        let h = self.request("close");
        self.ask(h).map(|_| ())
    }
}

#[cfg(test)]
mod tests;
