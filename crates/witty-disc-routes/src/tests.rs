// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::time::Instant;

use witty_disc_fs::{DiscFs, ListFs};
use witty_disc_session::*;

use crate::manager::{Discs, Entry, Limits, run, who_makes_way};
use crate::stream::{Stream, keep_prepared, options, prepared, reuse, wait_to_prepare};

fn minutes(n: u64) -> Duration {
    Duration::from_secs(60 * n)
}

/// A disc last used `ago` before `now`. Ages are laid out forward from a point two hours back, never by taking time
/// off the clock: Windows counts its clock from start-up, and a fresh machine has no two hours to take.
fn used(now: Instant, ago: Duration) -> Instant {
    now + (minutes(120) - ago)
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn opening_a_disc_only_evicts_your_own_first() {
    let l = Limits::default();
    let now = Instant::now();
    let mut all: Vec<Arc<Entry>> = (0..4u8)
        .map(|i| {
            Entry::for_test(
                &format!("{}", (b'a' + i) as char),
                Some("7"),
                used(now, minutes(u64::from(i))),
            )
        })
        .collect();
    all.push(Entry::for_test("other", Some("8"), used(now, minutes(60))));
    // Account 7 is at its limit, and goes first: its own oldest, not someone else's older one.
    assert_eq!(
        who_makes_way(&all, Some("7"), &l)
            .map(|e| e.id.clone())
            .as_deref(),
        Some("d")
    );
    // Someone with room, while the server has room: nobody goes.
    assert!(who_makes_way(&all, Some("8"), &l).is_none());
    let more = l.max - all.len();
    for i in 0..more {
        all.push(Entry::for_test(
            &format!("m{i}"),
            Some(&(100 + i).to_string()),
            used(now, minutes(1)),
        ));
    }
    // The server is full: whoever has left theirs longest.
    assert_eq!(
        who_makes_way(&all, Some("8"), &l)
            .map(|e| e.id.clone())
            .as_deref(),
        Some("other")
    );
    // No account: only the server's limit counts.
    assert_eq!(
        who_makes_way(&all, None, &l)
            .map(|e| e.id.clone())
            .as_deref(),
        Some("other")
    );
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn sweep_only_while_discs_are_open() {
    let l = Limits {
        idle: minutes(30),
        sweep_every: minutes(1),
        ..Limits::default()
    };
    let d = Arc::new(Discs::new(l));
    assert!(!d.sweeping(), "sweeping with nothing open");
    d.insert(Entry::for_test("old", Some("1"), Instant::now()));
    d.start_sweep();
    d.start_sweep(); // once, however often it's asked
    tokio::time::sleep(minutes(20)).await;
    d.insert(Entry::for_test("fresh", Some("1"), Instant::now()));
    tokio::time::sleep(minutes(11) + Duration::from_secs(1)).await;
    assert!(
        d.count() == 1 && d.get("old").is_none(),
        "a disc left alone 30 minutes is closed"
    );
    assert!(d.get("fresh").is_some());
    assert!(d.sweeping(), "still a disc open");
    d.close("fresh").await;
    tokio::time::sleep(minutes(2)).await;
    assert!(!d.sweeping(), "still sweeping with no discs open");
}

/// A session that counts closes and panics when told to.
struct Fake {
    closed: Arc<AtomicUsize>,
    serial: i64,
}

impl Session for Fake {
    fn info(&self) -> Info {
        Info {
            kind: "dvd".into(),
            has_menus: true,
            titles: vec![TitleInfo {
                n: 1,
                chapters: 3,
                ..Default::default()
            }],
            ..Default::default()
        }
    }
    fn start(&mut self, how: &Start) -> Presentation {
        self.serial += 1;
        let kind = if matches!(how, Start::Title { .. }) {
            "title"
        } else {
            "menu"
        };
        // Chapter 2 is behind a parental limit; the others start 10 s apart.
        let start_sec = match how {
            Start::Title { chapter: 2, .. } => return Presentation::default(),
            Start::Title { chapter, .. } => *chapter as f64 * 10.0,
            _ => 0.0,
        };
        Presentation {
            kind: kind.into(),
            serial: self.serial,
            media: Some(Media {
                kind: "clip".into(),
                token: "t1".into(),
                audio: 0x80,
                start_sec,
                ..Default::default()
            }),
            ..Default::default()
        }
    }
    fn current(&self) -> Presentation {
        Presentation {
            serial: self.serial,
            ..Default::default()
        }
    }
    fn do_action(&mut self, a: Action) -> Presentation {
        if a.kind == "boom" {
            panic!("a hostile disc");
        }
        self.serial += 1;
        self.current()
    }
    fn locate(&mut self, _: f64) -> Result<Location, BoxError> {
        Ok(Location::default())
    }
    fn art(&mut self, _: i64, _: &str, _: i64, _: i64, _: Option<(u32, u32)>) -> Option<Vec<u8>> {
        None
    }
    fn sound(&mut self, _: i64) -> Option<Vec<u8>> {
        None
    }
    fn subtitles(&mut self, _: i64, _: i64, _: f64, _: f64) -> Result<Vec<SubEvent>, BoxError> {
        Ok(vec![])
    }
    fn sub_pic(&mut self, _: &str) -> Option<Vec<u8>> {
        None
    }
    fn close(&mut self) -> Result<(), BoxError> {
        self.closed.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

fn empty_disc() -> Box<dyn DiscFs> {
    Box::new(ListFs::new("x", vec![]))
}

fn opener(closed: Arc<AtomicUsize>) -> Opener {
    Arc::new(move |_, _, _| {
        Ok(Box::new(Fake {
            closed: closed.clone(),
            serial: 0,
        }) as Box<dyn Session>)
    })
}

#[tokio::test(flavor = "current_thread")]
async fn open_act_and_close_a_disc() {
    let closed = Arc::new(AtomicUsize::new(0));
    let d = Arc::new(Discs::new(Limits::default()));
    let (id, p, info) = d
        .open(
            Some("5".into()),
            "42",
            empty_disc(),
            Prefs::default(),
            Start::Title { ttn: 1, chapter: 0 },
            opener(closed.clone()),
        )
        .await
        .unwrap();
    assert_eq!(id.len(), 32, "a 128-bit secret");
    assert_eq!(p.kind, "title");
    assert!(info.has_menus);
    let e = d.get(&id).unwrap();
    assert_eq!((e.owner.as_deref(), e.item.as_str()), (Some("5"), "42"));
    let p = run(&e, |s| {
        s.do_action(Action {
            kind: "key".into(),
            ..Default::default()
        })
    })
    .await
    .unwrap();
    assert_eq!(p.serial, 2);
    // A panic in the engine ends that call, not the module.
    let r = run(&e, |s| {
        s.do_action(Action {
            kind: "boom".into(),
            ..Default::default()
        })
    })
    .await;
    assert_eq!(r.unwrap_err().status, 500);
    d.close(&id).await;
    assert!(d.get(&id).is_none());
    assert_eq!(
        run(&e, |s| s.current()).await.unwrap_err().status,
        404,
        "a closed disc has ended"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn the_fifth_disc_of_an_account_closes_its_oldest() {
    let closed = Arc::new(AtomicUsize::new(0));
    let d = Arc::new(Discs::new(Limits::default()));
    let mut ids = vec![];
    for _ in 0..5 {
        let (id, _, _) = d
            .open(
                Some("9".into()),
                "1",
                empty_disc(),
                Prefs::default(),
                Start::Disc,
                opener(closed.clone()),
            )
            .await
            .unwrap();
        ids.push(id);
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    assert_eq!(d.count(), 4);
    assert!(d.get(&ids[0]).is_none(), "the oldest made way");
    assert_eq!(closed.load(Ordering::SeqCst), 1);
}

#[tokio::test(flavor = "current_thread")]
async fn protected_discs_are_refused_plainly() {
    let d = Arc::new(Discs::new(Limits::default()));
    let o: Opener = Arc::new(|_, _, _| {
        Err(Box::new(RefusalError::new(CODE_PROTECTED, MSG_DVD_PROTECTED)) as BoxError)
    });
    let e = d
        .open(
            Some("1".into()),
            "1",
            empty_disc(),
            Prefs::default(),
            Start::Disc,
            o,
        )
        .await
        .unwrap_err();
    assert_eq!(
        (e.status, e.code.as_str(), e.detail.as_str()),
        (403, "DISC403", MSG_DVD_PROTECTED)
    );
    let o: Opener = Arc::new(|_, _, _| Err("bad IFO".into()));
    let e = d
        .open(
            Some("1".into()),
            "1",
            empty_disc(),
            Prefs::default(),
            Start::Disc,
            o,
        )
        .await
        .unwrap_err();
    assert_eq!(e.status, 422);
    assert_eq!(d.count(), 0);
}

#[test]
fn a_stream_is_kept_while_its_token_is_the_same() {
    let e = Entry::for_test("s", Some("1"), Instant::now());
    assert!(reuse(&e, "t1").is_none());
    let st = Stream {
        url: "/api/hls/x/master.m3u8".into(),
        token: "t1".into(),
        ..Default::default()
    };
    *e.stream.lock().unwrap() = Some(("t1".into(), st.clone()));
    assert_eq!(reuse(&e, "t1"), Some(st));
    assert!(reuse(&e, "t2").is_none());
    assert!(reuse(&e, "").is_none(), "no token, no reuse");
}

#[test]
fn the_next_menu_clip_is_prepared_while_the_showing_one_ends() {
    let p = |kind: &str, duration: f64, still_sec: f64, looping: bool| Presentation {
        kind: kind.into(),
        media: Some(Media {
            kind: "clip".into(),
            duration,
            still_sec,
            r#loop: looping,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert_eq!(wait_to_prepare(&p("menu", 8.0, 0.0, false)), Some(0.0));
    assert_eq!(wait_to_prepare(&p("menu", 60.0, 5.0, false)), Some(35.0));
    assert_eq!(wait_to_prepare(&p("menu", 3600.0, 0.0, false)), None);
    assert_eq!(wait_to_prepare(&p("menu", 8.0, 0.0, true)), None, "a loop");
    assert_eq!(wait_to_prepare(&p("menu", 8.0, -1.0, false)), None, "held");
    assert_eq!(wait_to_prepare(&p("title", 8.0, 0.0, false)), None);
    assert_eq!(wait_to_prepare(&Presentation::default()), None);
}

#[tokio::test(start_paused = true)]
async fn a_prepared_stream_is_used_once_and_only_while_the_host_has_it() {
    let e = Entry::for_test("s", Some("1"), Instant::now());
    let st = Stream {
        url: "/api/hls/x/index.m3u8".into(),
        token: "m-2".into(),
        ..Default::default()
    };
    keep_prepared(&e, "m-2".into(), st.clone());
    assert!(prepared(&e, "m-3").is_none(), "another clip");
    assert!(prepared(&e, "").is_none());
    assert_eq!(prepared(&e, "m-2"), Some(st.clone()));
    assert!(prepared(&e, "m-2").is_none(), "used once");
    keep_prepared(&e, "m-2".into(), st);
    tokio::time::sleep(Duration::from_secs(61)).await;
    assert!(prepared(&e, "m-2").is_none(), "the host ended it");
}

/// A host that can't show a second picture, mix a second sound or map the range is asked again with one thing
/// less each time, and what is missing is said. A refusal of any other kind is final.
#[test]
fn what_a_host_cant_do_is_left_out_and_said() {
    use crate::stream::{less, missing, put_seconds};
    let refusal = |code: &str| witty::Problem::new(501, code, "no", "");
    let mut m = Media {
        kind: "clip".into(),
        second_audio: Some(SecondAudio {
            audio: 0x1a00,
            ..Default::default()
        }),
        second_video: Some(SecondVideo {
            video: 0x1b00,
            width: 0.25,
            ..Default::default()
        }),
        ..Default::default()
    };
    let mut body = serde_json::json!({ "media": m });
    put_seconds(&mut body);
    assert!(
        body["media"].get("secondAudio").is_none() && body["media"].get("secondVideo").is_none()
    );
    assert_eq!(body["secondAudio"]["audio"], 0x1a00);
    assert_eq!(body["secondVideo"]["width"], 0.25);
    let mut o = crate::StreamOptions {
        hdr_as: "normal".into(),
        ..Default::default()
    };
    assert_eq!(less(&refusal("WM4030"), &mut m, &mut o), None);
    assert!(m.second_video.is_some() && m.second_audio.is_some());
    let no = refusal("WM4061");
    assert_eq!(less(&no, &mut m, &mut o), Some("secondaryVideo"));
    assert_eq!(less(&no, &mut m, &mut o), Some("secondaryAudio"));
    assert_eq!(less(&no, &mut m, &mut o), Some("hdr"));
    assert_eq!(
        less(&no, &mut m, &mut o),
        None,
        "nothing is left to leave out"
    );
    assert!(m.second_video.is_none() && m.second_audio.is_none() && o.hdr_as.is_empty());
    assert_eq!(missing(&[]), "");
    assert!(missing(&["secondaryAudio"]).contains("second sound"));
    assert!(missing(&["secondaryVideo", "hdr"]).contains("dynamic range"));
}

#[test]
fn stream_options_follow_the_media() {
    let m = Media {
        kind: "clip".into(),
        audio: 0x81,
        front_only: true,
        deinterlace: true,
        aspect: "16:9".into(),
        start_sec: 12.5,
        ..Default::default()
    };
    let p = Presentation {
        title: Some(TitleView {
            angle: 2,
            ..Default::default()
        }),
        ..Default::default()
    };
    let o = options(&m, &p, true);
    assert!(
        o.audio == 0x81
            && o.front_only
            && o.deinterlace
            && o.low_power
            && o.angle == 2
            && o.start == 12.5
    );
    assert_eq!(o.aspect, "16:9");
}

#[test]
fn numbers_in_addresses() {
    assert_eq!(crate::number("3.png"), 3);
    assert_eq!(crate::number("12.wav"), 12);
    assert_eq!(crate::number("x"), 0);
    // An AVCHD disc's film is playlist 0, and its scenes have pictures too.
    assert_eq!(crate::title_number("0"), Some(0));
    assert_eq!(
        (crate::title_number("x"), crate::title_number("-1")),
        (None, None)
    );
}

const CONTRACT: &str = include_str!("../../../contract/disc-playback.openapi.json");

#[test]
fn the_contract_names_every_route_and_no_other() {
    let doc: serde_json::Value = serde_json::from_str(CONTRACT).unwrap();
    let in_doc: Vec<&str> = doc["paths"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    let src = include_str!("lib.rs");
    let in_code: Vec<&str> = src
        .split(".route(")
        .skip(1)
        .map(|s| {
            // Formatting may put the path on the next line.
            let s = s.trim_start().strip_prefix('"').expect("a route's path");
            &s[..s.find('"').unwrap()]
        })
        .collect();
    let mut a = in_doc.clone();
    a.sort_unstable();
    let mut b = in_code.clone();
    b.sort_unstable();
    b.dedup();
    assert_eq!(a, b);
}

/// Every key the crate's types send is in the contract's schema of that name.
fn keys_in(doc: &serde_json::Value, schema: &str, v: &serde_json::Value) {
    let props = &doc["components"]["schemas"][schema]["properties"];
    for k in v.as_object().unwrap().keys() {
        assert!(props.get(k).is_some(), "{schema}.{k} isn't in the contract");
    }
}

#[test]
fn the_contract_has_every_field_the_types_send() {
    let doc: serde_json::Value = serde_json::from_str(CONTRACT).unwrap();
    let full = r#"{"kind":"menu","serial":1,"reason":"r","protected":true,"timerSec":1,"pause":true,"bdj":{"video":[1,2,3,4],"pointer":true,"skip":"next"},"music":{"type":"clip","token":"m","audio":4352},
      "media":{"type":"clip","token":"t","container":"mpeg","files":["a"],"extents":[[0,0,1]],"segments":[{"bytes":1,"startSec":0,"durationSec":1,"basePts":1}],"video":224,"audio":128,"audioFirst":true,"frontOnly":true,"loop":true,"durationSec":1,"stillSec":1,"deinterlace":true,"aspect":"4:3","startSec":1,"startOffset":1,"startAt":1,"startPts":1,"hdr":true,"pictureHeight":2160,"secondAudio":{"media":{"type":"clip","token":"s","audio":6656},"audio":6656,"at":2},"secondVideo":{"media":{"type":"clip","token":"v"},"video":6912,"at":2,"x":0.5,"y":0.1,"width":0.25}},
      "menu":{"width":720,"height":480,"aspect":"4:3","buttons":[{"n":1,"x1":0,"y1":0,"x2":1,"y2":1,"up":1,"down":1,"left":1,"right":1,"auto":true,"lit":true,"frames":2,"fps":24,"num":3,"soundSelect":1,"soundPress":1}],"selected":1,"art":1,"hasOverlay":true,"hasHighlights":true,"buttonsFromSec":1,"buttonsUntilSec":1,"forcedAction":1,"actionAtSec":1,"inTitle":true,"popup":true,"closed":true,"userTimeoutSec":1,"hasSounds":true,"inEffect":[0.1]},
      "title":{"ttn":1,"chapter":1,"durationSec":1,"startSec":1,"chapters":[0],"audio":[{"n":1,"language":"en","codec":"ac3","channels":6,"purpose":"x","id":128,"external":true}],"subtitles":[],"audioStream":1,"subtitleStream":-1,"frameW":720,"frameH":480,"aspect":"4:3","forcedStream":-1,"angle":1,"angles":2,"locks":["seek"],"palette":["000000"],"secondaryAudio":[{"n":0,"language":"en"}],"secondaryAudioStream":0,"secondaryVideo":[{"n":0}],"secondaryVideoStream":0}}"#;
    let p: Presentation = serde_json::from_str(full).unwrap();
    let v = serde_json::to_value(&p).unwrap();
    keys_in(&doc, "Presentation", &v);
    keys_in(&doc, "Media", &v["media"]);
    keys_in(&doc, "Media", &v["music"]);
    keys_in(&doc, "SecondAudio", &v["media"]["secondAudio"]);
    keys_in(&doc, "SecondVideo", &v["media"]["secondVideo"]);
    let o = crate::stream::options(p.media.as_ref().unwrap(), &p, false);
    assert!(
        o.hdr && o.picture_height == 2160,
        "HDR and height reach the transcoder"
    );
    keys_in(&doc, "Menu", &v["menu"]);
    keys_in(&doc, "TitleView", &v["title"]);
    keys_in(&doc, "Track", &v["title"]["audio"][0]);
    let info = Info {
        notes: vec!["n".into()],
        stereo_3d: true,
        titles: vec![TitleInfo {
            main: true,
            ..Default::default()
        }],
        ..Default::default()
    };
    keys_in(&doc, "Info", &serde_json::to_value(&info).unwrap());
    let a = Action {
        x: 1,
        y: 1,
        ..Default::default()
    };
    keys_in(&doc, "Action", &serde_json::to_value(&a).unwrap());
    let poll = BdjPoll {
        frame: true,
        sounds: vec![1],
        pause: Some(true),
        seek: Some(1.0),
        gone: true,
        ..Default::default()
    };
    keys_in(&doc, "BdjPoll", &serde_json::to_value(&poll).unwrap());
    let ev = SubEvent {
        forced: true,
        pic: "p".into(),
        text: "t".into(),
        color: "c".into(),
        size: 1,
        halign: 1,
        valign: 1,
        bold: true,
        italic: true,
        outline: "#000000".into(),
        ..Default::default()
    };
    keys_in(&doc, "SubEvent", &serde_json::to_value(&ev).unwrap());
}

#[test]
fn each_chapter_is_found_by_starting_the_title_there() {
    let mut s = Fake {
        closed: Arc::new(AtomicUsize::new(0)),
        serial: 0,
    };
    let c = crate::thumbs::chapters_of(&mut s, 1);
    let at: Vec<Option<f64>> = c.iter().map(|x| x.as_ref().map(|(_, at)| *at)).collect();
    assert_eq!(at, vec![Some(10.0), None, Some(30.0)]);
    // A title the disc doesn't have has no chapters.
    assert!(crate::thumbs::chapters_of(&mut s, 9).is_empty());
}

#[test]
fn only_the_last_few_titles_chapters_are_kept() {
    let t = crate::thumbs::Thumbs::default();
    for ttn in 1..=5 {
        t.put("disc", ttn, Arc::new(vec![]));
    }
    assert!(t.get("disc", 1).is_none());
    assert!(t.get("disc", 2).is_some());
    assert!(t.get("disc", 5).is_some());
    assert!(t.get("other", 5).is_none());
}

#[test]
fn an_answer_names_its_chapters_as_the_contract_does() {
    let doc: serde_json::Value = serde_json::from_str(CONTRACT).unwrap();
    let a = crate::Answer {
        remembers: true,
        session_id: "s".into(),
        presentation: Presentation::default(),
        stream: Some(Stream {
            url: "/u".into(),
            token: "t".into(),
            ..Default::default()
        }),
        info: Some(Info::default()),
        chapter_names: vec!["Opening".into()],
        music: Some(Stream {
            url: "/m".into(),
            token: "m".into(),
            ..Default::default()
        }),
    };
    keys_in(&doc, "Answer", &serde_json::to_value(&a).unwrap());
}

#[test]
fn an_open_request_reads_every_field_the_contract_names() {
    let doc: serde_json::Value = serde_json::from_str(CONTRACT).unwrap();
    let body = r#"{"start":{"mode":"title","ttn":2,"chapter":3},"menuLanguage":"nl","audioLanguage":"en","subtitleLanguage":"de","wide":false,"angle":2,"ignoreLocks":true,"hdr":"keep","parental":3}"#;
    let v: serde_json::Value = serde_json::from_str(body).unwrap();
    keys_in(&doc, "OpenRequest", &v);
    let names: Vec<&String> = doc["components"]["schemas"]["OpenRequest"]["properties"]
        .as_object()
        .unwrap()
        .keys()
        .collect();
    assert_eq!(
        names.len(),
        v.as_object().unwrap().len(),
        "the body names every field"
    );
    let r: crate::OpenRequest = serde_json::from_str(body).unwrap();
    assert!(r.ignore_locks && r.wide == Some(false) && r.angle == 2 && r.hdr == "keep");
    let r: crate::OpenRequest = serde_json::from_str("{}").unwrap();
    assert!(!r.ignore_locks, "locks are obeyed unless turned off");
}

#[test]
fn a_viewer_can_choose_a_stricter_cut_but_never_escape_the_limit() {
    use crate::parental_level;
    // No limit: the level asked for.
    assert_eq!(parental_level(0, 6), 6);
    // Stricter than the limit: kept.
    assert_eq!(parental_level(4, 2), 2);
    // Looser than the limit: held to it.
    assert_eq!(parental_level(4, 8), 4);
    // Nothing (or nonsense) asked: the limit.
    assert_eq!(parental_level(4, 0), 4);
    assert_eq!(parental_level(4, 99), 4);
    assert_eq!(parental_level(0, -1), 0);
}

#[test]
fn a_subtitles_window_is_two_minutes_unless_asked_and_never_more_than_ten() {
    use crate::subs_window;
    assert_eq!(subs_window(0.0, 0.0), (0.0, 120.0));
    assert_eq!(subs_window(30.0, 90.0), (30.0, 90.0));
    assert_eq!(subs_window(30.0, 10.0), (30.0, 150.0), "to before from");
    assert_eq!(subs_window(0.0, 5000.0), (0.0, 600.0), "capped");
    assert_eq!(subs_window(f64::NAN, f64::INFINITY), (0.0, 120.0));
    assert_eq!(subs_window(-5.0, 0.0), (0.0, 120.0));
}

#[tokio::test(flavor = "current_thread")]
async fn a_disc_without_java_says_its_applications_are_gone() {
    let closed = Arc::new(AtomicUsize::new(0));
    let d = Arc::new(Discs::new(Limits::default()));
    let (id, _, _) = d
        .open(
            Some("5".into()),
            "42",
            empty_disc(),
            Prefs::default(),
            Start::Disc,
            opener(closed.clone()),
        )
        .await
        .unwrap();
    let e = d.get(&id).unwrap();
    let poll = crate::manager::bdj_poll(&e, 0, std::time::Duration::from_millis(1))
        .await
        .unwrap();
    assert!(poll.gone, "no applications to wait for");
    assert!(
        poll.presentation.is_some(),
        "the player is told what shows now"
    );
    assert!(
        crate::manager::bdj_frame(&e).await.unwrap().is_none(),
        "no picture: a 404"
    );
    d.close(&id).await;
    assert!(
        crate::manager::bdj_frame(&e).await.is_err(),
        "a closed session's frame is refused"
    );
}

#[test]
fn only_the_person_who_opened_a_disc_uses_its_session() {
    use crate::may_use;
    assert!(may_use(Some("5"), Some("5")));
    assert!(
        !may_use(Some("5"), Some("6")),
        "another profile with the id"
    );
    assert!(!may_use(Some("5"), None), "no one signed in");
    assert!(!may_use(None, Some("5")), "the module's own session");
}

#[test]
fn a_folder_discs_files_are_found_by_their_path_not_their_name() {
    use crate::files::file_path;
    let mut f = witty::host::ItemFile {
        name: "00001.mpls".into(),
        path: "BDMV/PLAYLIST/00001.mpls".into(),
        ..Default::default()
    };
    assert_eq!(file_path(&f), "BDMV/PLAYLIST/00001.mpls");
    f.path.clear();
    assert_eq!(
        file_path(&f),
        "00001.mpls",
        "a single file has only its name"
    );
}

#[test]
fn a_picture_is_asked_for_each_time_and_sent_only_when_it_changed() {
    use witty::web::{HeaderMap, header};
    let first = crate::picture_reply(&HeaderMap::new(), b"one".to_vec());
    assert_eq!(first.status(), 200);
    assert_eq!(first.headers()[header::CACHE_CONTROL], "private, no-cache");
    let tag = first.headers()[header::ETAG].clone();
    let mut held = HeaderMap::new();
    held.insert(header::IF_NONE_MATCH, tag);
    assert_eq!(crate::picture_reply(&held, b"one".to_vec()).status(), 304);
    assert_eq!(crate::picture_reply(&held, b"two".to_vec()).status(), 200);
}
