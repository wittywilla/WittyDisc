// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Answers a player's calls about one disc at a time.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::types::{
    Action, BoxError, CODE_MISSING, Info, Location, Opener, Prefs, Presentation, RefusalError,
    Session, SubEvent,
};

/// Answers an "open" call.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OpenReply {
    /// The disc.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub info: Option<Info>,
    /// What to show first.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation: Option<Presentation>,
}

/// The empty JSON object, the answer to calls that give only a blob or nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Empty {}

/// The result of a call, to send as JSON.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Reply {
    /// Answer to "open".
    Open(OpenReply),
    /// Answer to "close", "art", "sound" and "subpic".
    Empty(Empty),
    /// Answer to "action" and "title".
    Presentation(Presentation),
    /// Answer to "locate".
    Location(Location),
    /// Answer to "subs".
    SubEvents(Vec<SubEvent>),
}

/// What the host itself refuses, apart from what a session says.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HostError {
    /// A call came with no disc open.
    #[error("no disc is open")]
    NoDisc,
    /// The method is not one of the contract's.
    #[error("unknown call {0:?}")]
    UnknownCall(String),
}

/// Answers a player's calls about one disc at a time. The same calls come from
/// a helper's protocol or straight from a player using its built-in copy, so a
/// downloaded version and the built-in one behave alike. A [`RefusalError`] is
/// a plain no, not a failure of the module.
pub struct Host {
    /// Opens a disc.
    pub open: Opener,
    session: Option<Box<dyn Session>>,
}

/// Reads a call's arguments; `null` leaves every field at its default.
fn parse<T: DeserializeOwned + Default>(raw: &[u8]) -> Result<T, BoxError> {
    let v: Option<T> = serde_json::from_slice(raw)?;
    Ok(v.unwrap_or_default())
}

fn missing(what: &str) -> BoxError {
    Box::new(RefusalError::new(CODE_MISSING, &format!("no such {what}")))
}

impl Host {
    /// A host with nothing open.
    pub fn new(open: Opener) -> Self {
        Self {
            open,
            session: None,
        }
    }

    /// Ends the session in progress.
    pub fn close(&mut self) {
        if let Some(mut s) = self.session.take() {
            let _ = s.close();
        }
    }

    /// Answers one call with a result to send as JSON, and an optional blob.
    pub fn handle(
        &mut self,
        method: &str,
        raw: &[u8],
    ) -> Result<(Reply, Option<Vec<u8>>), BoxError> {
        if method == "open" {
            #[derive(Deserialize, Default)]
            #[serde(default)]
            struct In {
                path: String,
                drive: bool,
                prefs: Prefs,
            }
            let input: In = parse(raw)?;
            self.close();
            let mut s = (self.open)(&input.path, input.drive, input.prefs)?;
            let info = s.info();
            let presentation = s.start();
            self.session = Some(s);
            return Ok((
                Reply::Open(OpenReply {
                    info: Some(info),
                    presentation: Some(presentation),
                }),
                None,
            ));
        }
        if method == "close" {
            self.close();
            return Ok((Reply::Empty(Empty {}), None));
        }
        let Some(session) = self.session.as_mut() else {
            return Err(Box::new(HostError::NoDisc));
        };
        match method {
            "action" => {
                let a: Action = parse(raw)?;
                Ok((Reply::Presentation(session.do_action(a)), None))
            }
            "title" => {
                #[derive(Deserialize, Default)]
                #[serde(default)]
                struct In {
                    ttn: i64,
                    chapter: i64,
                }
                let input: In = parse(raw)?;
                Ok((
                    Reply::Presentation(session.play_title(input.ttn, input.chapter)),
                    None,
                ))
            }
            "locate" => {
                #[derive(Deserialize, Default)]
                #[serde(default)]
                struct In {
                    sec: f64,
                }
                let input: In = parse(raw)?;
                Ok((Reply::Location(session.locate(input.sec)?), None))
            }
            "art" => {
                #[derive(Deserialize, Default)]
                #[serde(default)]
                struct In {
                    art: i64,
                    kind: String,
                    n: i64,
                    frame: i64,
                }
                let input: In = parse(raw)?;
                let b = session
                    .art(input.art, &input.kind, input.n, input.frame)
                    .ok_or_else(|| missing("picture"))?;
                Ok((Reply::Empty(Empty {}), Some(b)))
            }
            "sound" => {
                #[derive(Deserialize, Default)]
                #[serde(default)]
                struct In {
                    id: i64,
                }
                let input: In = parse(raw)?;
                let b = session.sound(input.id).ok_or_else(|| missing("sound"))?;
                Ok((Reply::Empty(Empty {}), Some(b)))
            }
            "subs" => {
                #[derive(Deserialize, Default)]
                #[serde(default)]
                struct In {
                    ttn: i64,
                    stream: i64,
                    from: f64,
                    to: f64,
                }
                let input: In = parse(raw)?;
                let ev = session.subtitles(input.ttn, input.stream, input.from, input.to)?;
                Ok((Reply::SubEvents(ev), None))
            }
            "subpic" => {
                #[derive(Deserialize, Default)]
                #[serde(default)]
                struct In {
                    key: String,
                }
                let input: In = parse(raw)?;
                let b = session
                    .sub_pic(&input.key)
                    .ok_or_else(|| missing("picture"))?;
                Ok((Reply::Empty(Empty {}), Some(b)))
            }
            _ => Err(Box::new(HostError::UnknownCall(method.to_string()))),
        }
    }
}
