// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A program and its helper, talking in frames: where frames go ([`Transport`]: a byte stream or a
//! message socket), the program's side ([`Link::ask`]) and the helper's ([`serve`] with a
//! [`Handler`]). Every helper (CD drives, Blu-ray) uses these; each adds its own operations.
//!
//! Ids say who a frame is from:
//!
//! - `1 ..` [`HELPER_IDS`]: the program's requests, and the helper's answers to them, one at a time;
//! - `0`: a notification the helper sends unasked (a disc taken out, a menu changed);
//! - [`HELPER_IDS`] and up: kept for requests from the helper (reading a file by range), and their
//!   answers. A program that doesn't make them never sees them.

use crate::{Error, Frame, Header, WireError, read_frame, write_frame};
use std::io::{self, Read, Write};

/// The first id of a request the helper makes; the program's own stay below it.
pub const HELPER_IDS: u64 = 1 << 63;

/// Refusal codes every helper means the same by, as [`WireError::code`] carries them.
pub mod codes {
    /// A request the helper can't read.
    pub const BAD_REQUEST: &str = "bad-request";
    /// The helper doesn't do that (here).
    pub const UNSUPPORTED: &str = "unsupported";
    /// A request that needs something open, before it is.
    pub const NOT_OPEN: &str = "not-open";
    /// The disc or file wouldn't read.
    pub const NO_READ: &str = "no-read";
    /// The disc is encrypted; nothing here decrypts it.
    pub const ENCRYPTED: &str = "encrypted";
    /// More than a frame can carry was asked for.
    pub const TOO_BIG: &str = "too-big";
    /// The helper gave up waiting.
    pub const TIMEOUT: &str = "timeout";
    /// The helper is doing something else.
    pub const BUSY: &str = "busy";
}

/// Why a request didn't get its answer.
#[derive(Debug, thiserror::Error)]
pub enum LinkError {
    /// The helper refused, with a code.
    #[error("{}", .0.detail)]
    Refused(WireError),
    /// The helper or the connection to it failed.
    #[error("the helper: {0}")]
    Wire(#[from] Error),
    /// The helper ended.
    #[error("the helper stopped")]
    Gone,
    /// The helper answered something that can't be right.
    #[error("the helper answered: {0}")]
    Answer(String),
}

impl LinkError {
    /// A refusal with this code.
    pub fn refused(code: &str, detail: impl Into<String>) -> LinkError {
        LinkError::Refused(WireError {
            code: code.into(),
            detail: detail.into(),
        })
    }

    /// The refusal's code, if it was one.
    pub fn code(&self) -> Option<&str> {
        match self {
            LinkError::Refused(e) => Some(&e.code),
            _ => None,
        }
    }
}

/// Where frames go.
pub trait Transport: Send {
    /// Sends a frame.
    fn send(&mut self, f: &Frame) -> Result<(), Error>;
    /// The next frame; `None` when the other end closed.
    fn recv(&mut self) -> Result<Option<Frame>, Error>;
}

/// Frames after their length on a byte stream: a child's stdin and stdout, a pipe.
pub struct Stream<R, W> {
    r: R,
    w: W,
}

impl<R: Read + Send, W: Write + Send> Stream<R, W> {
    /// Reads from `r` and writes to `w`.
    pub fn new(r: R, w: W) -> Self {
        Stream { r, w }
    }
}

impl<R: Read + Send, W: Write + Send> Transport for Stream<R, W> {
    fn send(&mut self, f: &Frame) -> Result<(), Error> {
        write_frame(&mut self.w, f)
    }
    fn recv(&mut self) -> Result<Option<Frame>, Error> {
        read_frame(&mut self.r)
    }
}

/// A connection that carries whole messages, such as a module's process socket.
pub trait MessageSocket: Send {
    /// Sends one message.
    fn send_message(&mut self, b: Vec<u8>) -> io::Result<()>;
    /// The next message; `None` when the other end closed.
    fn recv_message(&mut self) -> io::Result<Option<Vec<u8>>>;
}

/// One frame to a message, on a [`MessageSocket`].
pub struct Messages<S>(pub S);

impl<S: MessageSocket> Transport for Messages<S> {
    fn send(&mut self, f: &Frame) -> Result<(), Error> {
        Ok(self.0.send_message(f.encode()?)?)
    }
    fn recv(&mut self) -> Result<Option<Frame>, Error> {
        match self.0.recv_message()? {
            Some(b) => Frame::decode(&b).map(Some),
            None => Ok(None),
        }
    }
}

/// The program's side: one request at a time, with the notifications that came meanwhile kept.
pub struct Link<T: Transport> {
    t: T,
    next: u64,
    notes: Vec<Frame>,
}

impl<T: Transport> Link<T> {
    /// A link over `t`.
    pub fn new(t: T) -> Self {
        Link {
            t,
            next: 1,
            notes: Vec::new(),
        }
    }

    /// A request with the next id.
    pub fn request(&mut self, op: &str) -> Header {
        let id = self.next;
        self.next = if self.next + 1 >= HELPER_IDS {
            1
        } else {
            self.next + 1
        };
        Header::request(id, op)
    }

    /// Sends a request and waits for its answer; a refusal is an error.
    pub fn ask(&mut self, req: Frame) -> Result<Frame, LinkError> {
        let id = req.header.id;
        self.t.send(&req)?;
        loop {
            let f = self.t.recv()?.ok_or(LinkError::Gone)?;
            match f.header.id {
                0 => self.notes.push(f),
                n if n >= HELPER_IDS => {} // a request this program doesn't make
                n if n != id => {
                    return Err(LinkError::Answer(format!("answer {n} to request {id}")));
                }
                _ => {
                    return match f.header.error {
                        Some(e) => Err(LinkError::Refused(e)),
                        None => Ok(f),
                    };
                }
            }
        }
    }

    /// The notifications that came since the last call.
    pub fn take_notes(&mut self) -> Vec<Frame> {
        std::mem::take(&mut self.notes)
    }
}

/// Where a helper sends notifications while it handles a request.
pub trait Sink {
    /// Sends a notification; its id is made 0.
    fn notify(&mut self, f: Frame) -> Result<(), Error>;
}

/// Notifications on the helper's transport.
struct Notes<'a>(&'a mut dyn Transport);

impl Sink for Notes<'_> {
    fn notify(&mut self, mut f: Frame) -> Result<(), Error> {
        f.header.id = 0;
        f.header.op.clear();
        f.header.error = None;
        self.0.send(&f)
    }
}

/// What a helper does with a request.
pub trait Handler {
    /// The answer to `req` (its id is set from the request), or a refusal.
    fn handle(&mut self, req: &Frame, out: &mut dyn Sink) -> Result<Frame, WireError>;
    /// Closes what is open: when asked, and when the program goes.
    fn close(&mut self);
}

/// Answers requests with `h` until the other end closes, then closes `h`.
pub fn serve(t: &mut dyn Transport, h: &mut dyn Handler) -> Result<(), Error> {
    while let Some(req) = t.recv()? {
        let id = req.header.id;
        if id == 0 || id >= HELPER_IDS {
            continue; // not a request of the program's
        }
        let f = match h.handle(&req, &mut Notes(&mut *t)) {
            Ok(mut f) => {
                f.header.id = id;
                f.header.op.clear();
                f.header.error = None;
                f
            }
            Err(e) => Frame::new(Header::refusal(id, &e.code, e.detail)),
        };
        t.send(&f)?;
    }
    h.close();
    Ok(())
}
