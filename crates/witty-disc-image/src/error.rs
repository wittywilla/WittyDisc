// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Errors: each reads as a sentence, and its kind says what a caller may act on.

use std::{fmt, io};

/// What kind of failure an [`Error`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// Not a disc image that can be read at all.
    NotCd,
    /// A disc image with only data tracks, opened for its audio.
    NoAudio,
    /// A CD image in a form this version can't read.
    Unsupported,
    /// A file the image needs may not be read.
    Denied,
    /// A file the image needs isn't there.
    Missing,
    /// Anything else, such as a damaged image or a failing disk.
    Other,
}

impl ErrorKind {
    /// The sentence a wrapped error starts with, as the old `ErrNotCD` and its kin read.
    pub fn sentence(self) -> &'static str {
        match self {
            Self::NotCd => "this isn't a disc image that can be read",
            Self::NoAudio => "this disc image holds only data, so there is nothing to play",
            Self::Unsupported => "this disc image is stored in a form that can't be read",
            Self::Denied => "permission denied",
            Self::Missing => "file does not exist",
            Self::Other => "this disc image can't be read",
        }
    }

    /// The code a host or a route acts on: `not-cd`, `no-audio`, `unsupported`, `denied`,
    /// `missing`, or the empty string.
    pub fn code(self) -> &'static str {
        match self {
            Self::NotCd => "not-cd",
            Self::NoAudio => "no-audio",
            Self::Unsupported => "unsupported",
            Self::Denied => "denied",
            Self::Missing => "missing",
            Self::Other => "",
        }
    }
}

/// An error from the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    kind: ErrorKind,
    message: String,
}

impl Error {
    /// An error of a kind, with the whole sentence it reads as.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    /// The kind's own sentence, alone: `ErrNotCD` in the Go engine.
    pub fn bare(kind: ErrorKind) -> Self {
        Self::new(kind, kind.sentence())
    }

    /// The kind's sentence, a colon, and more: Go's `fmt.Errorf("%w: ...", ErrNotCD)`.
    pub fn wrap(kind: ErrorKind, detail: impl fmt::Display) -> Self {
        Self::new(kind, format!("{}: {detail}", kind.sentence()))
    }

    /// Anything else, with its sentence.
    pub fn other(message: impl Into<String>) -> Self {
        Self::new(ErrorKind::Other, message)
    }

    /// The same error with words in front, keeping its kind: Go's `fmt.Errorf("...: %w", err)`.
    pub fn context(self, before: impl fmt::Display) -> Self {
        Self {
            kind: self.kind,
            message: format!("{before}: {}", self.message),
        }
    }

    /// Its kind.
    pub fn kind(&self) -> ErrorKind {
        self.kind
    }

    /// Whether it is of this kind: Go's `errors.Is`.
    pub fn is(&self, kind: ErrorKind) -> bool {
        self.kind == kind
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        let kind = match e.kind() {
            io::ErrorKind::NotFound => ErrorKind::Missing,
            io::ErrorKind::PermissionDenied => ErrorKind::Denied,
            _ => ErrorKind::Other,
        };
        Self::new(kind, e.to_string())
    }
}

impl From<Error> for io::Error {
    fn from(e: Error) -> Self {
        let kind = match e.kind {
            ErrorKind::Missing => io::ErrorKind::NotFound,
            ErrorKind::Denied => io::ErrorKind::PermissionDenied,
            ErrorKind::Unsupported => io::ErrorKind::Unsupported,
            _ => io::ErrorKind::InvalidData,
        };
        io::Error::new(kind, e)
    }
}

/// The engine's results.
pub type Result<T, E = Error> = std::result::Result<T, E>;
