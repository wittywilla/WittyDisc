// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Where the apps play a presentation's picture and sound.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::Serialize;
use witty::{Cx, Problem};
use witty_disc_session::{Media, Presentation};

use crate::manager::Entry;

/// A stream the apps play.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Stream {
    /// Where, relative to the server.
    pub url: String,
    /// The media's token: the same token is the same stream, so a player that has it only seeks.
    pub token: String,
}

/// What the stream should be, besides its bytes.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct StreamOptions {
    /// The audio stream id or PID, 0 for none.
    pub audio: i64,
    /// Plays whichever audio stream comes first (DVD menus).
    pub audio_first: bool,
    /// Only the front channels (karaoke without vocals).
    pub front_only: bool,
    /// The camera angle.
    pub angle: i64,
    /// Interlaced video shown without combing.
    pub deinterlace: bool,
    /// `4:3` or `16:9`.
    pub aspect: String,
    /// Cheaper deinterlacing and encoder settings.
    pub low_power: bool,
    /// Seconds into the media to begin.
    pub start: f64,
    /// The picture is high dynamic range, to be tone-mapped for an ordinary screen.
    pub hdr: bool,
    /// The picture's height in lines, 0 when unknown.
    pub picture_height: i64,
    /// Seconds from `start` after which the stream ends by itself, 0 to play to the end. The host ends a stream
    /// at a time with a playout entry (`item`, `title`, `from`, `to`): `start + length` is its `to`.
    pub length: f64,
    /// The tallest picture to make, in pixels (the transcode request's `maxHeight`), 0 for no limit.
    pub max_height: i64,
}

/// The answer of a [`Streamer`].
pub type Started<'a> = Pin<Box<dyn Future<Output = Result<Stream, Problem>> + Send + 'a>>;

/// Makes a title's bytes into a stream for the apps. The host does it (`transcode` with the media's byte ranges,
/// checked against the item's files and refused if scrambled); tests use their own.
pub trait Streamer: Send + Sync {
    /// Starts a stream of `media` from `item`'s files, for the person who asked.
    fn stream<'a>(
        &'a self,
        cx: &'a Cx,
        item: &'a str,
        media: &'a Media,
        opts: StreamOptions,
    ) -> Started<'a>;

    /// A JPEG of `media`'s picture at `at` seconds, for a chapter's picture. The host makes it (`transcode` with
    /// `still`), checked and refused as a stream is.
    fn still<'a>(&'a self, cx: &'a Cx, item: &'a str, media: &'a Media, at: f64) -> Picture<'a>;
}

/// The answer of [`Streamer::still`]: a JPEG.
pub type Picture<'a> = Pin<Box<dyn Future<Output = Result<Vec<u8>, Problem>> + Send + 'a>>;

/// The options a presentation's media asks for.
pub fn options(media: &Media, p: &Presentation, low_power: bool) -> StreamOptions {
    StreamOptions {
        audio: media.audio,
        audio_first: media.audio_first,
        front_only: media.front_only,
        angle: p.title.as_ref().map_or(0, |t| t.angle),
        deinterlace: media.deinterlace,
        aspect: media.aspect.clone(),
        low_power,
        start: media.start_sec,
        hdr: media.hdr,
        picture_height: media.picture_height,
        length: 0.0,
        max_height: 0,
    }
}

/// The stream for a presentation: none without a clip, the same as before when the token is.
pub(crate) async fn for_presentation(
    s: &dyn Streamer,
    cx: &Cx,
    e: &Arc<Entry>,
    p: &Presentation,
) -> Result<Option<Stream>, Problem> {
    let Some(media) = p.media.as_ref().filter(|m| m.kind == "clip") else {
        return Ok(None);
    };
    if let Some(have) = reuse(e, &media.token) {
        return Ok(Some(have));
    }
    let st = s
        .stream(cx, &e.item, media, options(media, p, e.prefs.low_power))
        .await?;
    if let Ok(mut kept) = e.stream.lock() {
        *kept = Some((media.token.clone(), st.clone()));
    }
    Ok(Some(st))
}

/// The stream of a presentation's music, kept while its token is the same, as the picture's is.
pub(crate) async fn music_for(
    s: &dyn Streamer,
    cx: &Cx,
    e: &Arc<Entry>,
    p: &Presentation,
) -> Result<Option<Stream>, Problem> {
    let Some(media) = p.music.as_ref().filter(|m| m.kind == "clip") else {
        return Ok(None);
    };
    if !media.token.is_empty()
        && let Ok(kept) = e.music.lock()
        && let Some((t, st)) = kept.as_ref()
        && *t == media.token
    {
        return Ok(Some(st.clone()));
    }
    let st = s
        .stream(cx, &e.item, media, options(media, p, e.prefs.low_power))
        .await?;
    if let Ok(mut kept) = e.music.lock() {
        *kept = Some((media.token.clone(), st.clone()));
    }
    Ok(Some(st))
}

pub(crate) fn reuse(e: &Entry, token: &str) -> Option<Stream> {
    if token.is_empty() {
        return None;
    }
    let kept = e.stream.lock().ok()?;
    kept.as_ref()
        .filter(|(t, _)| t == token)
        .map(|(_, s)| s.clone())
}
