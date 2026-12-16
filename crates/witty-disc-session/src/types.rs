// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The JSON types of the contract, and the session and refusal types.

use std::collections::HashMap;
use std::error::Error as StdError;

use serde::{Deserialize, Serialize};

/// Any error a session or an opener may give.
pub type BoxError = Box<dyn StdError + Send + Sync + 'static>;

fn is_false(b: &bool) -> bool {
    !*b
}
fn is_zero_i(n: &i64) -> bool {
    *n == 0
}
fn is_zero_f(n: &f64) -> bool {
    *n == 0.0
}

/// What the player should show right now.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Presentation {
    /// `menu`, `title` or `stop`.
    pub kind: String,
    /// Counts presentations, so a player can tell a new one from a repeat.
    pub serial: i64,
    /// Why, for a stop.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// The picture and sound.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<Media>,
    /// The interactive layer.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub menu: Option<Menu>,
    /// Feature playback.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<TitleView>,
    /// The disc is protected.
    #[serde(skip_serializing_if = "is_false")]
    pub protected: bool,
    /// Set while the disc's navigation timer runs; the player sends a "tick"
    /// action when it expires.
    #[serde(rename = "timerSec", skip_serializing_if = "is_zero_f")]
    pub timer_sec: f64,
    /// Set when a disc's button froze or released the picture.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause: Option<bool>,
}

/// The picture and sound of one presentation.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Media {
    /// `clip` or `none`.
    #[serde(rename = "type")]
    pub kind: String,
    /// Names the stream: the same token means the same bytes, so the player
    /// keeps what it is playing and only seeks.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub token: String,
    /// `mpeg` or `mpegts`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub container: String,
    /// The files the extents name.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub files: Vec<String>,
    /// The stream as byte ranges: `[file index, offset, length]`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub extents: Vec<[i64; 3]>,
    /// The stretches of the stream.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<Segment>,
    /// Stream id (MPEG-PS) or PID (transport streams) of the video, 0 = none.
    #[serde(skip_serializing_if = "is_zero_i")]
    pub video: i64,
    /// Stream id or PID of the audio, 0 = none.
    #[serde(skip_serializing_if = "is_zero_i")]
    pub audio: i64,
    /// Plays whichever audio stream shows up first (DVD menus).
    #[serde(rename = "audioFirst", skip_serializing_if = "is_false")]
    pub audio_first: bool,
    /// Plays only the front channels: a karaoke stream without vocals.
    #[serde(rename = "frontOnly", skip_serializing_if = "is_false")]
    pub front_only: bool,
    /// Plays again from the start when it ends.
    pub r#loop: bool,
    /// Length in seconds.
    #[serde(rename = "durationSec")]
    pub duration: f64,
    /// How long to hold the last picture after the clip; -1 = until the viewer
    /// acts.
    #[serde(rename = "stillSec")]
    pub still_sec: f64,
    /// Show interlaced video without combing.
    #[serde(skip_serializing_if = "is_false")]
    pub deinterlace: bool,
    /// `4:3` or `16:9`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub aspect: String,
    /// Where to begin, in seconds.
    #[serde(rename = "startSec", skip_serializing_if = "is_zero_f")]
    pub start_sec: f64,
    /// The byte offset of the sync point at or before `start_sec`.
    #[serde(rename = "startOffset", skip_serializing_if = "is_zero_i")]
    pub start_offset: i64,
    /// That sync point's time.
    #[serde(rename = "startAt", skip_serializing_if = "is_zero_f")]
    pub start_at: f64,
    /// Its raw timestamp on a 90 kHz clock, -1 when unknown.
    #[serde(rename = "startPts", skip_serializing_if = "is_zero_i")]
    pub start_pts: i64,
}

/// One stretch of the stream with its place on the timeline. Each may restart
/// the disc's clock.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Segment {
    /// Its length in bytes.
    pub bytes: i64,
    /// Where it starts on the timeline.
    #[serde(rename = "startSec")]
    pub start_sec: f64,
    /// Its length in seconds.
    #[serde(rename = "durationSec")]
    pub duration: f64,
    /// Its first timestamp on a 90 kHz clock, -1 when it is not known until
    /// the stream is read.
    #[serde(rename = "basePts")]
    pub base_pts: i64,
}

/// The interactive layer.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Menu {
    /// Menu width in pixels.
    pub width: i64,
    /// Menu height in pixels.
    pub height: i64,
    /// `4:3` or `16:9`.
    pub aspect: String,
    /// The buttons.
    pub buttons: Vec<ButtonView>,
    /// The button selected now.
    pub selected: i64,
    /// Key for "art" calls.
    pub art: i64,
    /// The menu has an overlay picture.
    #[serde(rename = "hasOverlay", skip_serializing_if = "is_false")]
    pub has_overlay: bool,
    /// The menu has highlight pictures.
    #[serde(rename = "hasHighlights")]
    pub has_highlights: bool,
    /// When the buttons start working.
    #[serde(rename = "buttonsFromSec", skip_serializing_if = "is_zero_f")]
    pub buttons_from_sec: f64,
    /// When the disc's buttons stop working before the clip does; 0 = while
    /// the clip shows.
    #[serde(rename = "buttonsUntilSec", skip_serializing_if = "is_zero_f")]
    pub buttons_until_sec: f64,
    /// A button the disc presses by itself `action_at_sec` into the clip. 0 =
    /// none.
    #[serde(rename = "forcedAction", skip_serializing_if = "is_zero_i")]
    pub forced_action: i64,
    /// When the forced action happens.
    #[serde(rename = "actionAtSec", skip_serializing_if = "is_zero_f")]
    pub action_at_sec: f64,
    /// The menu shows over a title.
    #[serde(rename = "inTitle", skip_serializing_if = "is_false")]
    pub in_title: bool,
    /// Marks a menu summoned during a title.
    #[serde(skip_serializing_if = "is_false")]
    pub popup: bool,
    /// Tells the player to hide it (a button ran POPUP_OFF).
    #[serde(skip_serializing_if = "is_false")]
    pub closed: bool,
    /// Seconds without input before the disc acts.
    #[serde(rename = "userTimeoutSec", skip_serializing_if = "is_zero_f")]
    pub user_timeout_sec: f64,
    /// The menu has button sounds.
    #[serde(rename = "hasSounds", skip_serializing_if = "is_false")]
    pub has_sounds: bool,
    /// A page's opening transition: seconds per picture.
    #[serde(rename = "inEffect", skip_serializing_if = "Vec::is_empty")]
    pub in_effect: Vec<f64>,
}

/// One button of a menu, in menu pixels.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ButtonView {
    /// The button's number.
    pub n: i64,
    /// Left edge.
    pub x1: i64,
    /// Top edge.
    pub y1: i64,
    /// Right edge.
    pub x2: i64,
    /// Bottom edge.
    pub y2: i64,
    /// Button reached by Up.
    pub up: i64,
    /// Button reached by Down.
    pub down: i64,
    /// Button reached by Left.
    pub left: i64,
    /// Button reached by Right.
    pub right: i64,
    /// Pressed as soon as it is selected.
    pub auto: bool,
    /// Lit now.
    pub lit: bool,
    /// Frames of an animated selected state.
    #[serde(skip_serializing_if = "is_zero_i")]
    pub frames: i64,
    /// Frames per second of that animation.
    #[serde(skip_serializing_if = "is_zero_f")]
    pub fps: f64,
    /// The number key that presses it, when that is not `n`.
    #[serde(skip_serializing_if = "is_zero_i")]
    pub num: i64,
    /// Sound id + 1 played on select (0 = silent).
    #[serde(rename = "soundSelect", skip_serializing_if = "is_zero_i")]
    pub sound_select: i64,
    /// Sound id + 1 played on press (0 = silent).
    #[serde(rename = "soundPress", skip_serializing_if = "is_zero_i")]
    pub sound_press: i64,
}

/// Feature playback.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TitleView {
    /// The title number.
    pub ttn: i64,
    /// The chapter playing.
    pub chapter: i64,
    /// Length in seconds.
    #[serde(rename = "durationSec")]
    pub duration: f64,
    /// Where playback starts.
    #[serde(rename = "startSec")]
    pub start_sec: f64,
    /// Chapter start times.
    pub chapters: Vec<f64>,
    /// Audio streams.
    pub audio: Vec<Track>,
    /// Subtitle streams.
    pub subtitles: Vec<Track>,
    /// The audio stream playing.
    #[serde(rename = "audioStream")]
    pub audio_n: i64,
    /// The subtitle stream showing, -1 for off.
    #[serde(rename = "subtitleStream")]
    pub sub_n: i64,
    /// Picture width.
    #[serde(rename = "frameW")]
    pub frame_w: i64,
    /// Picture height.
    #[serde(rename = "frameH")]
    pub frame_h: i64,
    /// `4:3` or `16:9`.
    pub aspect: String,
    /// The stream whose forced subtitles show even with subtitles off, -1 for
    /// none.
    #[serde(rename = "forcedStream")]
    pub forced_stream: i64,
    /// The angle playing.
    pub angle: i64,
    /// How many angles there are.
    pub angles: i64,
    /// What the disc forbids here: seek, chapter, skip, pause, audio,
    /// subtitle, angle.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub locks: Vec<String>,
    /// The DVD colour table for its subtitles, as RRGGBB.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub palette: Vec<String>,
}

/// One audio or subtitle stream.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Track {
    /// The track's number.
    pub n: i64,
    /// Its language.
    pub language: String,
    /// Its codec.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub codec: String,
    /// Its channel count.
    #[serde(skip_serializing_if = "is_zero_i")]
    pub channels: i64,
    /// What it is for (commentary, forced, ...).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub purpose: String,
    /// The stream id or PID in the stream being played.
    #[serde(skip_serializing_if = "is_zero_i")]
    pub id: i64,
    /// It isn't in that stream: the player asks for it with a "subs" call.
    #[serde(skip_serializing_if = "is_false")]
    pub external: bool,
}

/// One subtitle kept outside the main stream, on the title timeline.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SubEvent {
    /// When it appears.
    pub start: f64,
    /// When it goes.
    pub end: f64,
    /// Left edge.
    pub x: i64,
    /// Top edge.
    pub y: i64,
    /// Width.
    pub w: i64,
    /// Height.
    pub h: i64,
    /// Shows even with subtitles off.
    #[serde(skip_serializing_if = "is_false")]
    pub forced: bool,
    /// Key for a "subpic" call.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub pic: String,
    /// Text subtitles carry words instead of a picture.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// Text colour.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub color: String,
    /// Text size.
    #[serde(skip_serializing_if = "is_zero_i")]
    pub size: i64,
    /// 1 left, 2 centre, 3 right.
    #[serde(skip_serializing_if = "is_zero_i")]
    pub halign: i64,
    /// 1 top, 2 middle, 3 bottom.
    #[serde(skip_serializing_if = "is_zero_i")]
    pub valign: i64,
    /// Bold text.
    #[serde(skip_serializing_if = "is_false")]
    pub bold: bool,
    /// Italic text.
    #[serde(skip_serializing_if = "is_false")]
    pub italic: bool,
}

/// A place in the stream a player can start decoding from.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Location {
    /// Byte offset of the sync point.
    pub offset: i64,
    /// Its time in seconds.
    pub sec: f64,
    /// Its raw timestamp.
    pub pts: i64,
}

/// The viewer's preferences for a session.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Prefs {
    /// Language for menus.
    #[serde(rename = "menuLanguage")]
    pub menu_language: String,
    /// Language for audio.
    #[serde(rename = "audioLanguage")]
    pub audio_language: String,
    /// Language for subtitles.
    #[serde(rename = "subtitleLanguage")]
    pub subtitle_language: String,
    /// The viewer's machine is a weak one.
    #[serde(rename = "lowPower")]
    pub low_power: bool,
}

/// An input from the player.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Action {
    /// `press`, `select`, `key`, `ended`, `title`, `menu`, `resume`,
    /// `chapter`, `audio`, `subtitle`, `angle` or `tick`.
    #[serde(rename = "type")]
    pub kind: String,
    /// The button.
    pub button: i64,
    /// `up`, `down`, `left`, `right`, `enter`, `menu`, `title`, `resume`,
    /// `return`, `next` or `prev`.
    pub key: String,
    /// The title number.
    pub ttn: i64,
    /// The chapter.
    pub chapter: i64,
    /// The stream.
    pub stream: i64,
    /// On or off.
    pub on: bool,
    /// `root`, `title`, `audio`, `subpicture`, `angle` or `chapter`.
    pub menu: String,
    /// Where playback is.
    #[serde(rename = "positionSec")]
    pub position_sec: f64,
}

/// One title for the Titles menu.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TitleInfo {
    /// The title number.
    pub n: i64,
    /// Length in seconds.
    #[serde(rename = "durationSec")]
    pub duration: f64,
    /// How many chapters.
    pub chapters: i64,
    /// The main feature.
    #[serde(skip_serializing_if = "is_false")]
    pub main: bool,
}

/// Describes an opened disc.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Info {
    /// `dvd` or `bluray`.
    pub kind: String,
    /// The disc's label.
    pub label: String,
    /// The main title.
    #[serde(rename = "mainTitle")]
    pub main: i64,
    /// All titles.
    pub titles: Vec<TitleInfo>,
    /// Plain things the viewer should know, such as a Java menu.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// One opened disc. Calls are not concurrent: the helper handles one at a time.
pub trait Session: Send {
    /// Describes the disc.
    fn info(&self) -> Info;
    /// Starts the disc.
    fn start(&mut self) -> Presentation;
    /// Plays a title from a chapter.
    fn play_title(&mut self, ttn: i64, chapter: i64) -> Presentation;
    /// Takes an input (Go's `Do`).
    fn do_action(&mut self, a: Action) -> Presentation;
    /// Finds where to start decoding for a time.
    fn locate(&mut self, sec: f64) -> Result<Location, BoxError>;
    /// A picture of the menu with key `art`: overlay, highlight (button `n`,
    /// frame `f`) or effect (picture `n`).
    fn art(&mut self, art: i64, kind: &str, n: i64, f: i64) -> Option<Vec<u8>>;
    /// A sound of the menu.
    fn sound(&mut self, id: i64) -> Option<Vec<u8>>;
    /// Subtitles kept outside the main stream, between two times.
    fn subtitles(
        &mut self,
        ttn: i64,
        n: i64,
        from: f64,
        to: f64,
    ) -> Result<Vec<SubEvent>, BoxError>;
    /// A subtitle picture.
    fn sub_pic(&mut self, key: &str) -> Option<Vec<u8>>;
    /// Ends the session.
    fn close(&mut self) -> Result<(), BoxError>;
}

/// Opens a disc for a session. `drive` says it is read straight from a disc
/// drive, where a read failure means something different than in a file.
pub type Opener = Box<dyn FnMut(&str, bool, Prefs) -> Result<Box<dyn Session>, BoxError> + Send>;

/// Error code: the disc is copy-protected.
pub const CODE_PROTECTED: &str = "protected";
/// Error code: no disc in the drive.
pub const CODE_NO_MEDIA: &str = "no-media";
/// Error code: not a DVD or Blu-ray.
pub const CODE_NOT_VIDEO: &str = "not-video";
/// Error code: an audio CD.
pub const CODE_AUDIO_CD: &str = "audio-cd";
/// Error code: the drive could not read the disc.
pub const CODE_UNREADABLE: &str = "unreadable";
/// Error code: the thing asked for is not there.
pub const CODE_MISSING: &str = "missing";

/// A disc the player won't or can't play, in words for the viewer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct RefusalError {
    /// One of the `CODE_*` constants.
    pub code: String,
    /// What to tell the viewer.
    pub message: String,
}

impl RefusalError {
    /// A refusal with a code and a message.
    pub fn new(code: &str, message: &str) -> Self {
        Self {
            code: code.to_string(),
            message: message.to_string(),
        }
    }
}

/// Plain messages. The player never unlocks anything, so a protected disc gets
/// a straight answer and no way around.
pub const MSG_DVD_PROTECTED: &str = "This DVD is copy-protected (CSS). WittyMediaPlayer doesn't unlock copy protection, so it can't play this disc.";
/// A copy-protected Blu-ray.
pub const MSG_BLURAY_PROTECTED: &str = "This Blu-ray is copy-protected (AACS). WittyMediaPlayer doesn't unlock copy protection, so it can't play this disc.";
/// A drive that could not read the video.
pub const MSG_DRIVE_UNREADABLE: &str = "The drive couldn't read this disc's video. Copy-protected discs often fail this way, and WittyMediaPlayer doesn't unlock copy protection. If the disc isn't protected, try cleaning it.";
/// An empty drive.
pub const MSG_NO_MEDIA: &str = "There is no disc in this drive.";
/// An audio CD.
pub const MSG_AUDIO_CD: &str = "This is an audio CD. WittyMediaPlayer plays DVDs and Blu-rays from a drive; audio CDs aren't supported yet.";
/// A disc that is not video.
pub const MSG_NOT_VIDEO: &str =
    "This isn't a DVD or Blu-ray. Its files can be opened one at a time with File, Open.";

/// Finds a refusal in an error and the errors it came from.
fn refusal<'a>(err: &'a (dyn StdError + 'static)) -> Option<&'a RefusalError> {
    let mut cur = Some(err);
    while let Some(e) = cur {
        if let Some(r) = e.downcast_ref::<RefusalError>() {
            return Some(r);
        }
        cur = e.source();
    }
    None
}

/// Says an error is the refusal of a protected disc.
pub fn is_protected(err: &(dyn StdError + 'static)) -> bool {
    refusal(err).is_some_and(|r| r.code == CODE_PROTECTED)
}

/// Words a read failure for the viewer; refusals are already worded.
pub fn plain_reason(err: &(dyn StdError + 'static)) -> String {
    match refusal(err) {
        Some(r) => r.message.clone(),
        None => format!("This part of the disc could not be read: {err}"),
    }
}

/// The end of the disc's program, or a screen that can't be shown.
pub fn stop_presentation(serial: i64, reason: &str) -> Presentation {
    Presentation {
        kind: "stop".to_string(),
        serial,
        reason: reason.to_string(),
        media: Some(Media {
            kind: "none".to_string(),
            ..Media::default()
        }),
        ..Presentation::default()
    }
}

/// A byte range of a file.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Extent {
    /// The file's name.
    pub file: String,
    /// Where the range starts.
    pub offset: i64,
    /// How long it is.
    pub length: i64,
}

/// Lays stretches of bytes out as a stream, each with its duration.
pub fn new_media(container: &str, token: &str, parts: &[Vec<Extent>], durations: &[f64]) -> Media {
    let mut m = Media {
        kind: "clip".to_string(),
        container: container.to_string(),
        token: token.to_string(),
        start_pts: -1,
        ..Media::default()
    };
    let mut files: HashMap<&str, i64> = HashMap::new();
    let mut at = 0.0;
    for (i, part) in parts.iter().enumerate() {
        let mut n = 0i64;
        for e in part {
            let k = *files.entry(e.file.as_str()).or_insert_with(|| {
                m.files.push(e.file.clone());
                (m.files.len() - 1) as i64
            });
            m.extents.push([k, e.offset, e.length]);
            n += e.length;
        }
        let d = durations.get(i).copied().unwrap_or(0.0);
        m.segments.push(Segment {
            bytes: n,
            start_sec: at,
            duration: d,
            base_pts: -1,
        });
        at += d;
    }
    m
}
