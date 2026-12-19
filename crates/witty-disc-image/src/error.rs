// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Errors: each reads as a sentence, and its variant says what a caller may act on.

use std::{fmt, io};

/// What kind of failure an [`Error`] is, for a caller that acts on it.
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

/// An error from the engine. The variants that take a string say more about the failure, and
/// read as their own sentence, a colon, and that detail.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// Not a disc image that can be read at all.
    NotCd(String),
    /// A disc image with only data tracks, opened for its audio.
    NoAudio,
    /// A CD image in a form this version can't read.
    Unsupported(String),
    /// A file the image needs may not be read.
    Denied(String),
    /// A file the image needs isn't there.
    Missing(String),
    /// Anything else: the whole message.
    Other(String),
    /// Another error with words in front of it. Its [`kind`](Error::kind) is the cause's, and
    /// it reads as the words, a colon, and the cause.
    Context {
        /// What was being done.
        context: String,
        /// What went wrong.
        source: Box<Error>,
    },
}

impl Error {
    /// Not a disc image that can be read, with the reason (or an empty string).
    pub fn not_cd(detail: impl Into<String>) -> Self {
        Self::NotCd(detail.into())
    }

    /// A form of CD image that can't be read, with the reason.
    pub fn unsupported(detail: impl Into<String>) -> Self {
        Self::Unsupported(detail.into())
    }

    /// A file the image needs isn't there, with which one.
    pub fn missing(detail: impl Into<String>) -> Self {
        Self::Missing(detail.into())
    }

    /// Anything else, with its sentence.
    pub fn other(message: impl Into<String>) -> Self {
        Self::Other(message.into())
    }

    /// The same error with words in front, keeping its kind.
    #[must_use]
    pub fn context(self, context: impl fmt::Display) -> Self {
        Self::Context {
            context: context.to_string(),
            source: Box::new(self),
        }
    }

    /// Its kind: for a [`Context`](Error::Context), the cause's.
    pub fn kind(&self) -> ErrorKind {
        match self {
            Self::NotCd(_) => ErrorKind::NotCd,
            Self::NoAudio => ErrorKind::NoAudio,
            Self::Unsupported(_) => ErrorKind::Unsupported,
            Self::Denied(_) => ErrorKind::Denied,
            Self::Missing(_) => ErrorKind::Missing,
            Self::Other(_) => ErrorKind::Other,
            Self::Context { source, .. } => source.kind(),
        }
    }
}

/// A sentence, then its detail after a colon if there is one.
fn sentence(f: &mut fmt::Formatter<'_>, sentence: &str, detail: &str) -> fmt::Result {
    if detail.is_empty() {
        f.write_str(sentence)
    } else {
        write!(f, "{sentence}: {detail}")
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotCd(d) => sentence(f, "this isn't a disc image that can be read", d),
            Self::NoAudio => {
                f.write_str("this disc image holds only data, so there is nothing to play")
            }
            Self::Unsupported(d) => sentence(
                f,
                "this disc image is stored in a form that can't be read",
                d,
            ),
            Self::Denied(d) => sentence(f, "permission denied", d),
            Self::Missing(d) => sentence(f, "file does not exist", d),
            Self::Other(m) => f.write_str(m),
            Self::Context { context, source } => write!(f, "{context}: {source}"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Context { source, .. } => Some(source.as_ref()),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::NotFound => Self::Missing(e.to_string()),
            io::ErrorKind::PermissionDenied => Self::Denied(e.to_string()),
            _ => Self::Other(e.to_string()),
        }
    }
}

impl From<Error> for io::Error {
    fn from(e: Error) -> Self {
        let kind = match e.kind() {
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
