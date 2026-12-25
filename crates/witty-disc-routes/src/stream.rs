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
    /// What the media asks for that the host can't do, so the stream is without it: `secondaryVideo`,
    /// `secondaryAudio`, `hdr`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub without: Vec<&'static str>,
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
    /// What the viewer wants done with such a picture: `keep`, `normal`, or empty for the host to decide.
    pub hdr_as: String,
    /// The picture's height in lines, 0 when unknown.
    pub picture_height: i64,
    /// Seconds from `start` after which the stream ends by itself, 0 to play to the end: the transcode
    /// request's `length`.
    pub length: f64,
    /// The tallest picture to make, in pixels (the transcode request's `maxHeight`), 0 for no limit.
    pub max_height: i64,
    /// The stream is likely next and not yet asked for: the host makes its first segment at once (the transcode
    /// request's `warm`).
    pub warm: bool,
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
        hdr_as: String::new(),
        picture_height: media.picture_height,
        length: 0.0,
        max_height: 0,
        warm: false,
    }
}

/// The same with what the viewer chose when the disc was opened.
fn options_of(e: &Entry, media: &Media, p: &Presentation) -> StreamOptions {
    let mut o = options(media, p, e.prefs.low_power);
    if media.hdr {
        o.hdr_as = e.prefs.hdr.clone();
    }
    o
}

/// Moves a media's second sound and picture from `body.media`, where a session has them, to where the host's
/// `transcode` takes them: beside it.
pub fn put_seconds(body: &mut serde_json::Value) {
    let Some(m) = body.get_mut("media").and_then(|m| m.as_object_mut()) else {
        return;
    };
    let found = ["secondAudio", "secondVideo"].map(|k| (k, m.remove(k)));
    for (k, v) in found {
        if let Some(v) = v {
            body[k] = v;
        }
    }
}

/// The code of a host that can't do a part of what it is asked.
const NOT_OFFERED: &str = "WM4061";

/// Asks the host for a stream of `media`. A host that can't show a second picture, mix in a second sound or map
/// the picture's range is asked again without it, and the stream says what it is without.
pub async fn transcode(
    cx: &Cx,
    media: &Media,
    opts: &StreamOptions,
    ask: impl Fn(&Media, &StreamOptions) -> Result<witty::host::TranscodeRequest, Problem> + Send + Sync,
) -> Result<Stream, Problem> {
    let (mut media, mut opts) = (media.clone(), opts.clone());
    let mut without = Vec::new();
    loop {
        let mut request = ask(&media, &opts)?;
        if opts.warm {
            request.warm = Some(true);
        }
        match cx.host().transcode(&request).await {
            Ok(a) => {
                return Ok(Stream {
                    url: a.url,
                    token: media.token,
                    session: a.session,
                    without,
                });
            }
            Err(p) => match less(&p, &mut media, &mut opts) {
                Some(left_out) => without.push(left_out),
                None => return Err(p),
            },
        }
    }
}

/// Takes out one thing the host may have refused to do, and says which: none when it refused for another reason,
/// or when nothing is left to take out.
pub(crate) fn less(
    p: &Problem,
    media: &mut Media,
    opts: &mut StreamOptions,
) -> Option<&'static str> {
    if p.code != NOT_OFFERED {
        return None;
    }
    if media.second_video.take().is_some() {
        return Some("secondaryVideo");
    }
    if media.second_audio.take().is_some() {
        return Some("secondaryAudio");
    }
    (!std::mem::take(&mut opts.hdr_as).is_empty()).then_some("hdr")
}

/// What a stream is without, for the viewer.
pub(crate) fn missing(without: &[&str]) -> String {
    let picture = without.contains(&"secondaryVideo");
    let sound = without.contains(&"secondaryAudio");
    let first = match (picture, sound) {
        (true, true) => "This server can't show the second picture or mix in the second sound.",
        (true, false) => "This server can't show the second picture.",
        (false, true) => "This server can't mix in the second sound.",
        (false, false) => "",
    };
    let range = if without.contains(&"hdr") {
        "This server can't change the picture's dynamic range."
    } else {
        ""
    };
    [first, range]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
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
    // A title's stream is the whole title, on the title's own clock: the player goes to the scene inside it, and can
    // go back before it. (A menu's clip begins where the disc says, and the player plays it from there.)
    let whole;
    let media = if p.kind == "title" && media.start_sec > 0.0 {
        whole = Media {
            start_sec: 0.0,
            ..media.clone()
        };
        &whole
    } else {
        media
    };
    if let Some(have) = reuse(e, &media.token) {
        return Ok(Some(have));
    }
    let st = match prepared(e, &media.token) {
        Some(st) => st,
        None => {
            s.stream(cx, &e.item, media, options_of(e, media, p))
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
        .stream(cx, &e.item, media, options_of(e, media, p))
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
    // The viewer went elsewhere: the clip prepared for the last screen isn't wanted. A stream made early counts
    // among the host's, so it is ended now, not when the host finds it idle.
    let stale = e.next.lock().ok().and_then(|mut n| n.take());
    if let Some(session) = stale.and_then(|s| s.stream.session) {
        let cx = cx.clone();
        tokio::spawn(async move {
            // One that ended by itself is as good.
            let _ = cx.host_as_module().end_transcode(&session).await;
        });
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
        let mut opts = options_of(&e, &media, &Presentation::default());
        opts.warm = true;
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
