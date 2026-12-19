// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Frames between a disc program and its native helper (the program that holds native code, such
//! as the CD drive reader with libcdio, in a process of its own).
//!
//! A frame is a JSON header on one line, then raw bytes:
//!
//! ```text
//! {"v":1,"id":7,"op":"read","from":150,"count":64}\n<payload bytes>
//! ```
//!
//! - `v` is [`VERSION`]; a frame of another version is refused.
//! - `id` matches an answer to its request; the answer carries the request's `id`.
//! - `op` names what a request asks; an answer leaves it out.
//! - `error` is the one shape of a refusal from any helper: `{"code","detail"}`.
//! - The rest of the header is the operation's own fields.
//! - The payload is the bytes the header is about (sectors, say), never JSON.
//!
//! A whole frame is at most [`MAX_FRAME`] bytes, the most a module's process socket carries in one
//! message. On a socket one message is one frame. On a byte stream (a child's stdin and stdout)
//! each frame goes after its length, a `u32` in little-endian ([`write_frame`], [`read_frame`]).
//!
//! [`link`] is the rest every helper shares: transports, the program's [`link::Link`], the
//! helper's [`link::serve`], notifications and the refusal codes all helpers mean the same by.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::io::{self, Read, Write};

pub mod link;

/// The frames' version.
pub const VERSION: u32 = 1;

/// The most bytes in a frame, header and payload together: 1 MiB.
pub const MAX_FRAME: usize = 1 << 20;

/// The most bytes in a header line.
pub const MAX_HEADER: usize = 16 << 10;

/// Why a frame can't be used.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The stream failed.
    #[error("{0}")]
    Io(#[from] io::Error),
    /// The frame is bigger than [`MAX_FRAME`], or its header than [`MAX_HEADER`].
    #[error("a frame of {0} bytes is too big")]
    TooBig(usize),
    /// The header isn't a JSON object on one line.
    #[error("the frame's header can't be read: {0}")]
    Header(String),
    /// The frame is of another version.
    #[error("the frame is version {0}, and this program speaks version {VERSION}")]
    Version(u32),
}

/// A refusal, the same from every helper.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireError {
    /// A short code, such as `no-disc` or `not-audio`.
    pub code: String,
    /// A sentence for a person.
    pub detail: String,
}

/// A frame's header.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Header {
    /// [`VERSION`].
    pub v: u32,
    /// Matches an answer to its request.
    pub id: u64,
    /// What a request asks; empty in an answer.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub op: String,
    /// The refusal, in an answer that is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<WireError>,
    /// The operation's own fields.
    #[serde(flatten)]
    pub fields: Map<String, Value>,
}

impl Header {
    /// A request.
    pub fn request(id: u64, op: &str) -> Header {
        Header {
            v: VERSION,
            id,
            op: op.into(),
            error: None,
            fields: Map::new(),
        }
    }

    /// An answer to the request with this id.
    pub fn answer(id: u64) -> Header {
        Header {
            v: VERSION,
            id,
            op: String::new(),
            error: None,
            fields: Map::new(),
        }
    }

    /// A refusal of the request with this id.
    pub fn refusal(id: u64, code: &str, detail: impl Into<String>) -> Header {
        Header {
            error: Some(WireError {
                code: code.into(),
                detail: detail.into(),
            }),
            ..Header::answer(id)
        }
    }

    /// Adds a field.
    #[must_use]
    pub fn with(mut self, name: &str, value: impl Serialize) -> Header {
        self.fields.insert(
            name.into(),
            serde_json::to_value(value).unwrap_or(Value::Null),
        );
        self
    }

    /// A field, read as `T`.
    pub fn get<T: serde::de::DeserializeOwned>(&self, name: &str) -> Option<T> {
        self.fields
            .get(name)
            .and_then(|v| serde_json::from_value(v.clone()).ok())
    }
}

/// A header and its bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct Frame {
    /// What the frame says.
    pub header: Header,
    /// The bytes it is about.
    pub payload: Vec<u8>,
}

impl Frame {
    /// A frame with no payload.
    pub fn new(header: Header) -> Frame {
        Frame {
            header,
            payload: Vec::new(),
        }
    }

    /// The frame as one socket message.
    pub fn encode(&self) -> Result<Vec<u8>, Error> {
        let mut out = serde_json::to_vec(&self.header).map_err(|e| Error::Header(e.to_string()))?;
        if out.len() >= MAX_HEADER {
            return Err(Error::TooBig(out.len()));
        }
        out.push(b'\n');
        out.extend_from_slice(&self.payload);
        if out.len() > MAX_FRAME {
            return Err(Error::TooBig(out.len()));
        }
        Ok(out)
    }

    /// A frame from one socket message.
    pub fn decode(b: &[u8]) -> Result<Frame, Error> {
        if b.len() > MAX_FRAME {
            return Err(Error::TooBig(b.len()));
        }
        let end = b
            .iter()
            .take(MAX_HEADER)
            .position(|&c| c == b'\n')
            .ok_or_else(|| Error::Header("no line end".into()))?;
        let v: Value =
            serde_json::from_slice(&b[..end]).map_err(|e| Error::Header(e.to_string()))?;
        let version = v
            .get("v")
            .and_then(Value::as_u64)
            .ok_or_else(|| Error::Header("no version".into()))?;
        if version != u64::from(VERSION) {
            return Err(Error::Version(u32::try_from(version).unwrap_or(u32::MAX)));
        }
        let header: Header = serde_json::from_value(v).map_err(|e| Error::Header(e.to_string()))?;
        Ok(Frame {
            header,
            payload: b[end + 1..].to_vec(),
        })
    }
}

/// Writes a frame on a byte stream, after its length.
pub fn write_frame(w: &mut impl Write, f: &Frame) -> Result<(), Error> {
    let b = f.encode()?;
    w.write_all(&(b.len() as u32).to_le_bytes())?;
    w.write_all(&b)?;
    w.flush()?;
    Ok(())
}

/// Reads a frame from a byte stream; `None` when the stream ended between frames.
pub fn read_frame(r: &mut impl Read) -> Result<Option<Frame>, Error> {
    // The stream may end between frames, before a frame's first byte; anywhere after, it was cut.
    let mut len = [0u8; 4];
    match r.read_exact(&mut len[..1]) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(e.into()),
    }
    r.read_exact(&mut len[1..])?;
    let n = u32::from_le_bytes(len) as usize;
    if n > MAX_FRAME {
        return Err(Error::TooBig(n));
    }
    let mut b = vec![0u8; n];
    r.read_exact(&mut b)?;
    Frame::decode(&b).map(Some)
}

/// The same on a tokio byte stream.
#[cfg(feature = "tokio")]
pub mod nonblocking {
    use super::{Error, Frame, MAX_FRAME};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

    /// Writes a frame after its length.
    pub async fn write_frame(w: &mut (impl AsyncWrite + Unpin), f: &Frame) -> Result<(), Error> {
        let b = f.encode()?;
        w.write_all(&(b.len() as u32).to_le_bytes()).await?;
        w.write_all(&b).await?;
        w.flush().await?;
        Ok(())
    }

    /// Reads a frame; `None` when the stream ended between frames.
    pub async fn read_frame(r: &mut (impl AsyncRead + Unpin)) -> Result<Option<Frame>, Error> {
        let mut len = [0u8; 4];
        match r.read_exact(&mut len[..1]).await {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
            Err(e) => return Err(e.into()),
        }
        r.read_exact(&mut len[1..]).await?;
        let n = u32::from_le_bytes(len) as usize;
        if n > MAX_FRAME {
            return Err(Error::TooBig(n));
        }
        let mut b = vec![0u8; n];
        r.read_exact(&mut b).await?;
        Frame::decode(&b).map(Some)
    }
}

#[cfg(test)]
mod tests;
