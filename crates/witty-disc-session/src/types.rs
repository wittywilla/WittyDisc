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
    /// Set while a Blu-ray's Java applications are on screen: their graphics lie over the video and the viewer's
    /// keys go to them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bdj: Option<BdjView>,
    /// Music that plays under a still picture or a browsable slideshow, on its own clock: a Blu-ray's sub-path
    /// audio. It is a second stream, played beside `media`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub music: Option<Media>,
}

/// Where a player follows a disc's Java applications.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BdjView {
    /// Where the applications placed the video on a 1920 by 1080 frame: x, y, w, h. Empty is full screen.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub video: Vec<i64>,
    /// The applications take a pointer, so a tap on the picture goes to them (action `pointer`).
    #[serde(skip_serializing_if = "is_false")]
    pub pointer: bool,
    /// While a short clip plays (a warning, a studio's logo): the key that asks the disc to pass it, where the disc's
    /// rules allow one, `next` or `menu`. The player may offer it as "Skip" (action `key`); the applications decide
    /// what it does. Empty is none.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub skip: String,
}

/// What a disc's Java applications did since a player last asked.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct BdjPoll {
    /// Counts changes: ask again with this as `since`.
    pub change: i64,
    /// A new picture of the applications' graphics is there (`bdj_frame`).
    #[serde(skip_serializing_if = "is_false")]
    pub frame: bool,
    /// The presentation now, when the applications changed it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub presentation: Option<Presentation>,
    /// Sounds to play, by id (`sound`).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub sounds: Vec<i64>,
    /// Hold (true) or go on (false).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pause: Option<bool>,
    /// Seek to this many seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seek: Option<f64>,
    /// The applications have ended.
    #[serde(skip_serializing_if = "is_false")]
    pub gone: bool,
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
    /// The picture is high dynamic range: a stream for an ordinary screen tone-maps it.
    #[serde(skip_serializing_if = "is_false")]
    pub hdr: bool,
    /// The picture's height in lines, 0 when unknown; with the module's highest height, it says whether to scale.
    #[serde(rename = "pictureHeight", skip_serializing_if = "is_zero_i")]
    pub picture_height: i64,
    /// A sound to mix into the first: a commentary on a Blu-ray, for one. A player that can't says so.
    #[serde(rename = "secondAudio", skip_serializing_if = "Option::is_none")]
    pub second_audio: Option<SecondAudio>,
    /// A picture to show over the first (picture in picture). A player that can't says so.
    #[serde(rename = "secondVideo", skip_serializing_if = "Option::is_none")]
    pub second_video: Option<SecondVideo>,
}

/// A sound mixed into a media's own.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SecondAudio {
    /// Where it is read from, when it isn't in the first media.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<Box<Media>>,
    /// Its stream id or PID.
    pub audio: i64,
    /// Seconds into the first media at which it begins.
    #[serde(skip_serializing_if = "is_zero_f")]
    pub at: f64,
}

/// A picture over a media's own, placed in shares of that picture.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SecondVideo {
    /// Where it is read from, when it isn't in the first media.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub media: Option<Box<Media>>,
    /// Its stream id or PID.
    pub video: i64,
    /// Seconds into the first media at which it begins.
    #[serde(skip_serializing_if = "is_zero_f")]
    pub at: f64,
    /// Its left edge, 0 to 1.
    pub x: f64,
    /// Its top edge, 0 to 1.
    pub y: f64,
    /// Its width, more than 0; `x` and `width` together are at most 1. Its height follows its shape.
    pub width: f64,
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
    /// subtitle, angle, and for a second sound or picture secondaryAudio and
    /// secondaryVideo (turning it on or off), secondaryAudioChange and
    /// secondaryVideoChange (choosing another).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub locks: Vec<String>,
    /// The DVD colour table for its subtitles, as RRGGBB.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub palette: Vec<String>,
    /// The second sounds the disc lets go with what is playing, such as a commentary to mix in.
    #[serde(rename = "secondaryAudio", skip_serializing_if = "Vec::is_empty")]
    pub secondary_audio: Vec<Track>,
    /// The second sound being mixed in, none for off.
    #[serde(
        rename = "secondaryAudioStream",
        skip_serializing_if = "Option::is_none"
    )]
    pub secondary_audio_n: Option<i64>,
    /// The second pictures the disc has here (picture in picture).
    #[serde(rename = "secondaryVideo", skip_serializing_if = "Vec::is_empty")]
    pub secondary_video: Vec<Track>,
    /// The second picture showing, none for off.
    #[serde(
        rename = "secondaryVideoStream",
        skip_serializing_if = "Option::is_none"
    )]
    pub secondary_video_n: Option<i64>,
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
    /// The text's outline colour, `#rrggbb`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub outline: String,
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
    /// The viewer's screen is wide (16 by 9).
    pub wide: bool,
    /// The camera angle remembered for this disc, 0 for the disc's own.
    #[serde(skip_serializing_if = "is_zero_i")]
    pub angle: i64,
    /// The DVD player's region, 1 to 8; 0 plays each disc as its own region.
    #[serde(rename = "dvdRegion", skip_serializing_if = "is_zero_i")]
    pub dvd_region: i64,
    /// The Blu-ray player's region: 1 (A), 2 (B) or 4 (C); 0 is A.
    #[serde(rename = "blurayRegion", skip_serializing_if = "is_zero_i")]
    pub bluray_region: i64,
    /// The DVD parental level, 1 to 8; 0 is no limit.
    #[serde(rename = "dvdParental", skip_serializing_if = "is_zero_i")]
    pub dvd_parental: i64,
    /// The viewer's age, as Blu-ray parental checks ask it; 0 is no limit.
    #[serde(rename = "blurayAge", skip_serializing_if = "is_zero_i")]
    pub bluray_age: i64,
    /// The country, two letters.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub country: String,
    /// Run a Blu-ray's Java applications.
    #[serde(skip_serializing_if = "is_false")]
    pub bdj: bool,
    /// The viewer turned off the disc's locks. Otherwise a session obeys them: an action the disc forbids now
    /// (seeking, skipping a chapter, pausing, changing audio, subtitles or angle) changes nothing, and the
    /// presentation's reason says why. Locks are still reported in `TitleView.locks` either way.
    #[serde(rename = "ignoreLocks", skip_serializing_if = "is_false")]
    pub ignore_locks: bool,
    /// What the viewer wants done with a high-dynamic-range picture: `keep`, `normal` (made for an ordinary
    /// screen), or empty to leave it to the server, which goes by the screen.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub hdr: String,
}

/// How to start a disc.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase")]
pub enum Start {
    /// The disc's own first play.
    Disc,
    /// A menu straight away: `root`, `title`, `audio`, `subpicture`, `angle` or `chapter`, of a title set (DVD).
    Menu {
        /// Which menu.
        menu: String,
        /// The title set, 0 for the disc's.
        #[serde(default)]
        vts: i64,
    },
    /// A title (or Blu-ray playlist) from a chapter; chapter 0 is the start.
    Title {
        /// The title or playlist.
        ttn: i64,
        /// The chapter.
        #[serde(default)]
        chapter: i64,
    },
    /// A place inside a title, such as an episode that starts mid-title.
    From {
        /// The title.
        ttn: i64,
        /// The chapter it falls in.
        chapter: i64,
        /// Seconds into the title.
        sec: f64,
    },
    /// One play item of a Blu-ray playlist, such as an episode of a play-all playlist.
    Item {
        /// The playlist.
        ttn: i64,
        /// The play item.
        item: i64,
    },
}

/// An input from the player.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Action {
    /// `press`, `select`, `key`, `ended`, `title`, `menu`, `resume`,
    /// `chapter`, `audio`, `subtitle`, `angle`, `secondaryAudio`,
    /// `secondaryVideo`, `tick` or `pointer`.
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
    /// Where a pointer touched the picture, on a 1920 by 1080 frame.
    #[serde(skip_serializing_if = "is_zero_i")]
    pub x: i64,
    /// Where a pointer touched the picture, on a 1920 by 1080 frame.
    #[serde(skip_serializing_if = "is_zero_i")]
    pub y: i64,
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
    /// What to call it: a person's name, else the disc's own, else one by number.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub name: String,
    /// Where the name is from: `person`, `disc` or `number`.
    #[serde(rename = "nameFrom", skip_serializing_if = "String::is_empty")]
    pub name_from: String,
    /// The ranking's class: `main`, `playAll`, `episode`, `menu`, `decoy`, `part`, `duplicate`,
    /// `alternate`, `intro`, `stub`, `trailer`, `featurette` or `extra`.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub class: String,
    /// An extra a person should be offered. The one source of truth: consumers don't work it out.
    pub bonus: bool,
    /// The sound tracks in the disc's tables; empty when unknown.
    pub audio: Vec<AudioTrack>,
    /// The subtitles in the disc's tables; empty when unknown.
    pub subtitles: Vec<SubtitleTrack>,
}

/// One sound track of a title, from the disc's tables.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioTrack {
    /// The language code as the disc writes it; empty when it gives none.
    pub language: String,
    /// The coding, such as `ac3` or `TrueHD`.
    pub codec: String,
    /// How many channels; 0 (left out) when the tables don't say.
    #[serde(skip_serializing_if = "is_zero_i")]
    pub channels: i64,
}

/// One subtitle track of a title, from the disc's tables.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SubtitleTrack {
    /// The language code as the disc writes it; empty when it gives none.
    pub language: String,
}

/// Anything shorter is never offered as an extra.
pub const BONUS_MIN_SEC: f64 = 15.0;

/// Whether a title of this class and length is an extra to offer: not the film, a play-all, an episode, a menu,
/// a decoy, a part, a duplicate, another cut or a few seconds of video.
pub fn is_bonus(class: &str, duration: f64) -> bool {
    matches!(class, "intro" | "trailer" | "featurette" | "extra") && duration >= BONUS_MIN_SEC
}

/// The class a title has by its length alone: for a film that stops being the film.
pub fn length_class(duration: f64) -> &'static str {
    if duration < BONUS_MIN_SEC {
        "stub"
    } else if duration < 4.0 * 60.0 {
        "trailer"
    } else if duration < 45.0 * 60.0 {
        "featurette"
    } else {
        "extra"
    }
}

/// Names by number every title that has no name from a person or the disc: "The movie", "Bonus feature N" (the
/// extras counted longest first, as a disc's page lists them), else "Title N" (a Blu-ray's "Playlist 00800").
/// An episode keeps the "Episode N" its engine gave it. Call it again when the film or an extra changes.
pub fn number_titles(kind: &str, titles: &mut [TitleInfo]) {
    let mut extras: Vec<usize> = (0..titles.len()).filter(|&i| titles[i].bonus).collect();
    extras.sort_by(|&a, &b| {
        titles[b]
            .duration
            .total_cmp(&titles[a].duration)
            .then(titles[a].n.cmp(&titles[b].n))
    });
    let mut place = vec![0; titles.len()];
    for (k, &i) in extras.iter().enumerate() {
        place[i] = k + 1;
    }
    for (i, t) in titles.iter_mut().enumerate() {
        if matches!(t.name_from.as_str(), "person" | "disc") {
            continue;
        }
        t.name_from = "number".into();
        if t.main {
            t.name = "The movie".into();
        } else if t.bonus {
            t.name = format!("Bonus feature {}", place[i]);
        } else if t.class != "episode" || !t.name.starts_with("Episode ") {
            t.name = if kind == "bluray" {
                format!("Playlist {:05}", t.n)
            } else {
                format!("Title {}", t.n)
            };
        }
    }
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
    /// The disc has menus (a recording has none).
    #[serde(rename = "hasMenus")]
    pub has_menus: bool,
    /// The disc carries a 3D picture.
    #[serde(rename = "stereo3d", skip_serializing_if = "is_false")]
    pub stereo_3d: bool,
}

/// One opened disc. Calls on one session come one at a time; different sessions run at the same time.
pub trait Session: Send {
    /// Describes the disc.
    fn info(&self) -> Info;
    /// Starts the disc as asked.
    fn start(&mut self, how: &Start) -> Presentation;
    /// The presentation showing now.
    fn current(&self) -> Presentation;
    /// Takes an input (Go's `Do`).
    fn do_action(&mut self, a: Action) -> Presentation;
    /// The clip that plays after the one showing when nobody does anything, when the disc says so already: a menu
    /// that follows its intro. Asking changes nothing. A caller that makes streams prepares it early, so the menus go
    /// on without a gap. `None` when what comes next isn't a menu's clip, or can't be known.
    fn upcoming(&mut self) -> Option<Media> {
        None
    }
    /// Finds where to start decoding for a time.
    fn locate(&mut self, sec: f64) -> Result<Location, BoxError>;
    /// A PNG of the menu with key `art`: `overlay`, `highlight` (button `n`, frame `f`) or `effect` (picture `n`).
    /// With `size`, drawn at that width and height in square pixels, as the viewer sees it; without, at the
    /// disc's own display size.
    fn art(
        &mut self,
        art: i64,
        kind: &str,
        n: i64,
        f: i64,
        size: Option<(u32, u32)>,
    ) -> Option<Vec<u8>>;
    /// A sound of the menu, as WAV.
    fn sound(&mut self, id: i64) -> Option<Vec<u8>>;
    /// Subtitles kept outside the stream a player decodes, between two times: a DVD's sub-pictures when the
    /// stream is transcoded, a Blu-ray's text subtitles.
    fn subtitles(
        &mut self,
        ttn: i64,
        n: i64,
        from: f64,
        to: f64,
    ) -> Result<Vec<SubEvent>, BoxError>;
    /// A subtitle picture, as PNG.
    fn sub_pic(&mut self, key: &str) -> Option<Vec<u8>>;
    /// The disc's Java applications, when they run. Waiting on them doesn't hold the session.
    fn bdj(&self) -> Option<std::sync::Arc<dyn Bdj>> {
        None
    }
    /// Ends the session.
    fn close(&mut self) -> Result<(), BoxError>;
}

/// A disc's running Java applications.
pub trait Bdj: Send + Sync {
    /// Waits up to `wait` for a change after `since`, and says what changed.
    fn poll(&self, since: i64, wait: std::time::Duration) -> BdjPoll;
    /// A PNG of the applications' graphics now.
    fn frame(&self) -> Option<Vec<u8>>;
}

/// Opens a disc for a session. `drive` says it is read straight from a disc drive, where a read failure means
/// something different than in a file. It runs for many sessions at once.
pub type Opener = std::sync::Arc<
    dyn Fn(Box<dyn witty_disc_fs::DiscFs>, bool, Prefs) -> Result<Box<dyn Session>, BoxError>
        + Send
        + Sync,
>;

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
pub const MSG_DVD_PROTECTED: &str = "This DVD is copy-protected (CSS). Nothing here unlocks copy protection, so this disc can't be played.";
/// A copy-protected Blu-ray.
pub const MSG_BLURAY_PROTECTED: &str = "This Blu-ray is copy-protected (AACS). Nothing here unlocks copy protection, so this disc can't be played.";
/// A drive that could not read the video.
pub const MSG_DRIVE_UNREADABLE: &str = "The drive couldn't read this disc's video. Copy-protected discs often fail this way, and nothing here unlocks copy protection. If the disc isn't protected, try cleaning it.";
/// An empty drive.
pub const MSG_NO_MEDIA: &str = "There is no disc in this drive.";
/// An audio CD.
pub const MSG_AUDIO_CD: &str = "This is an audio CD, not a DVD or Blu-ray. Open it as a CD.";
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
