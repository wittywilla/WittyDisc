// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Where the apps play a presentation's picture and sound.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use witty::{Cx, Problem};
use witty_disc_session::{Media, Presentation};

use crate::manager::{self, Entry};
use tokio::time::Instant;

/// A stream the apps play.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Stream {
    /// Where, relative to the server.
    pub url: String,
    /// The media's token: the same token is the same stream, so a player that has it only seeks.
    pub token: String,
    /// The host's session of it (`transcode`'s answer), to end it by. Apps aren't told.
    #[serde(skip)]
    pub session: Option<String>,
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
    /// Seconds from `start` after which the stream ends by itself, 0 to play to the end: the transcode
    /// request's `length`.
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
    let st = match prepared(e, &media.token) {
        Some(st) => st,
        None => {
            s.stream(cx, &e.item, media, options(media, p, e.prefs.low_power))
                .await?
        }
    };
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

/// A stream made before it is wanted.
pub(crate) struct Prepared {
    token: String,
    stream: Stream,
    at: Instant,
}

/// How long a prepared stream is good for. The host ends a stream nobody plays after a minute.
const PREPARED_LASTS: Duration = Duration::from_secs(50);
/// How many seconds before the showing clip ends the next one is prepared, so that it is still there then.
const PREPARE_BEFORE: f64 = 30.0;
/// The longest a clip is waited for: the leave to act for the person who asked ends after five minutes.
const LONGEST_WAIT: f64 = 240.0;

/// How many seconds to wait before the clip after this presentation is prepared: only a menu's clip that plays
/// once and goes on by itself has one that can be known.
pub(crate) fn wait_to_prepare(p: &Presentation) -> Option<f64> {
    let m = p
        .media
        .as_ref()
        .filter(|m| p.kind == "menu" && m.kind == "clip" && !m.r#loop && m.still_sec >= 0.0)?;
    let left = m.duration - m.start_sec + m.still_sec;
    let wait = (left - PREPARE_BEFORE).max(0.0);
    (left.is_finite() && wait <= LONGEST_WAIT).then_some(wait)
}

/// Prepares the stream of the menu clip that follows this presentation (an intro's looping menu, the menu after a
/// fade), so that the menus go on without a gap. It works beside the answer, which never waits for it, and what goes
/// wrong is nobody's yet: the clip is then started when it is wanted, as any other. The host checks and refuses it as
/// it does every stream.
pub(crate) fn prepare_next(s: &Arc<dyn Streamer>, cx: &Cx, e: &Arc<Entry>, p: &Presentation) {
    let Ok(mut preparing) = e.preparing.lock() else {
        return;
    };
    // The same screen again (a moved highlight): its next clip is being prepared, or is.
    if preparing.as_ref().is_some_and(|(n, _)| *n == p.serial) {
        return;
    }
    if let Some((_, old)) = preparing.take() {
        old.abort();
    }
    let Some(wait) = wait_to_prepare(p) else {
        return;
    };
    let (s, cx, e, serial) = (s.clone(), cx.clone(), Arc::downgrade(e), p.serial);
    let task = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_secs_f64(wait)).await;
        let Some(e) = e.upgrade() else { return };
        let next = manager::run(&e, move |x| {
            if x.current().serial == serial {
                x.upcoming()
            } else {
                None
            }
        });
        let Ok(Some(media)) = next.await else { return };
        if media.kind != "clip" || media.token.is_empty() || is_prepared(&e, &media.token) {
            return;
        }
        let opts = options(&media, &Presentation::default(), e.prefs.low_power);
        if let Ok(stream) = s.stream(&cx, &e.item, &media, opts).await {
            keep_prepared(&e, media.token, stream);
        }
    });
    *preparing = Some((serial, task.abort_handle()));
}

pub(crate) fn keep_prepared(e: &Entry, token: String, stream: Stream) {
    if let Ok(mut next) = e.next.lock() {
        *next = Some(Prepared {
            token,
            stream,
            at: Instant::now(),
        });
    }
}

/// The host's sessions of a disc's streams: its picture, its music and the clip prepared.
pub(crate) fn sessions(e: &Entry) -> Vec<String> {
    let kept = |m: &std::sync::Mutex<Option<(String, Stream)>>| {
        let kept = m.lock().ok()?;
        kept.as_ref().and_then(|(_, s)| s.session.clone())
    };
    let next = e.next.lock().ok();
    let next = next.and_then(|n| n.as_ref().and_then(|n| n.stream.session.clone()));
    [kept(&e.stream), kept(&e.music), next]
        .into_iter()
        .flatten()
        .collect()
}

fn is_prepared(e: &Entry, token: &str) -> bool {
    e.next.lock().is_ok_and(|n| {
        n.as_ref()
            .is_some_and(|n| n.token == token && n.at.elapsed() < PREPARED_LASTS / 2)
    })
}

/// Takes the prepared stream when it is this one and the host still has it.
pub(crate) fn prepared(e: &Entry, token: &str) -> Option<Stream> {
    let mut next = e.next.lock().ok()?;
    if token.is_empty() || next.as_ref()?.token != token {
        return None;
    }
    next.take()
        .filter(|n| n.at.elapsed() < PREPARED_LASTS)
        .map(|n| n.stream)
}
