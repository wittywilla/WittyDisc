// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The routes over HTTP, through the SDK's own in-process host: the test binary is also the module (`child`), and
//! the tests call it as an app would, as a person, and see the status, headers and refusals an app sees. The disc
//! is the host's disc folder `7`; its engine is a fake that answers the same for every disc.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use serde_json::{Value, json};
use witty::{Module, module::Person};
use witty_disc_routes::{
    Config, Discs, Limits, Picture, Started, StoredLabels, Stream, StreamOptions, Streamer,
    disc_play_query, manifest_fragment, routes_of, say_content,
};
use witty_disc_session::*;
use witty_host::{Options, WittyHost, people};

const PNG: &[u8] = b"\x89PNG-art";
const WAV: &[u8] = b"RIFF-wav";
const JPG: &[u8] = b"\xff\xd8still";

/// An engine that needs no disc: one title of three chapters, and art, a sound and a subtitle picture under the
/// number 1 (the key `k1`), nothing under any other. Subtitles of stream 99 can't be read.
struct Fake {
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
                duration: 3600.0,
                ..Default::default()
            }],
            ..Default::default()
        }
    }
    fn start(&mut self, how: &Start) -> Presentation {
        self.serial += 1;
        let start_sec = match how {
            Start::Title { chapter, .. } => *chapter as f64 * 10.0,
            Start::From { sec, .. } => *sec,
            _ => 0.0,
        };
        // The disc won't play its third chapter (a parental limit, say).
        let unplayable = matches!(how, Start::Title { chapter: 3, .. });
        let title = matches!(how, Start::Title { .. } | Start::From { .. }).then(|| TitleView {
            ttn: 1,
            chapter: 1,
            chapters: vec![0.0, 600.5, 1800.0],
            ..Default::default()
        });
        Presentation {
            // Its third scene answers as a title does.
            kind: if matches!(how, Start::Title { chapter: 2, .. }) {
                "title".into()
            } else {
                "menu".into()
            },
            serial: self.serial,
            title,
            media: (!unplayable).then(|| Media {
                kind: "clip".into(),
                token: "t1".into(),
                container: "mpegts".into(),
                files: vec!["BDMV/STREAM/00001.m2ts".into()],
                extents: vec![[0, 0, 4096], [0, 8192, 2048]],
                segments: vec![Segment {
                    bytes: 6144,
                    start_sec: 0.0,
                    duration: 3600.0,
                    base_pts: -1,
                }],
                duration: 3600.0,
                start_sec,
                ..Default::default()
            }),
            ..Default::default()
        }
    }
    fn current(&self) -> Presentation {
        Presentation {
            kind: "menu".into(),
            serial: self.serial,
            ..Default::default()
        }
    }
    fn do_action(&mut self, _: Action) -> Presentation {
        self.serial += 1;
        self.current()
    }
    fn locate(&mut self, _: f64) -> Result<Location, BoxError> {
        Ok(Location::default())
    }
    fn art(
        &mut self,
        art: i64,
        _: &str,
        _: i64,
        _: i64,
        size: Option<(u32, u32)>,
    ) -> Option<Vec<u8>> {
        // A size asked for comes back as its words, so a test sees it reached the session.
        (art == 1).then(|| match size {
            Some((w, h)) => format!("{w}x{h}").into_bytes(),
            None => PNG.to_vec(),
        })
    }
    fn sound(&mut self, id: i64) -> Option<Vec<u8>> {
        (id == 1).then(|| WAV.to_vec())
    }
    fn subtitles(
        &mut self,
        _: i64,
        stream: i64,
        _: f64,
        _: f64,
    ) -> Result<Vec<SubEvent>, BoxError> {
        if stream == 99 {
            return Err("unreadable".into());
        }
        Ok(vec![SubEvent {
            start: 1.0,
            end: 2.0,
            ..Default::default()
        }])
    }
    fn sub_pic(&mut self, key: &str) -> Option<Vec<u8>> {
        (key == "k1").then(|| PNG.to_vec())
    }
    fn close(&mut self) -> Result<(), BoxError> {
        Ok(())
    }
}

struct Fixed;

impl Streamer for Fixed {
    fn stream<'a>(
        &'a self,
        _: &'a witty::Cx,
        _: &'a str,
        media: &'a Media,
        opts: StreamOptions,
    ) -> Started<'a> {
        let token = media.token.clone();
        // The module runs in its own process, so the test sees what the streamer was asked only through the
        // address: a stream with nothing special asked keeps the plain one.
        let url = if opts.length > 0.0 || opts.low_power || opts.max_height > 0 || opts.start > 0.0
        {
            format!(
                "/hls/fixed?start={}&length={}&lowPower={}&maxHeight={}",
                opts.start, opts.length, opts.low_power, opts.max_height
            )
        } else {
            "/hls/fixed".into()
        };
        Box::pin(async move {
            Ok(Stream {
                url,
                token,
                ..Default::default()
            })
        })
    }
    fn still<'a>(&'a self, _: &'a witty::Cx, _: &'a str, _: &'a Media, _: f64) -> Picture<'a> {
        Box::pin(async { Ok(JPG.to_vec()) })
    }
}

fn config() -> Config {
    Config {
        module: "test",
        kinds: &["disc"],
        // A disc with an AACS key file is copy-protected: the engine refuses it, as a real one does.
        opener: Arc::new(|fs, _, _| {
            if fs.open("AACS/Unit_Key_RO.inf").is_ok() {
                return Err(Box::new(RefusalError::new(
                    CODE_PROTECTED,
                    "This disc is copy-protected",
                )) as BoxError);
            }
            Ok(Box::new(Fake { serial: 0 }) as Box<dyn Session>)
        }),
        prefs: Arc::new(|_| Prefs::default()),
        streamer: Arc::new(Fixed),
        labels: StoredLabels::shared(),
        limits: Limits::default(),
        // As a module does: the item's play route follows its saved settings.
        settings_saved: Some(Arc::new(|cx: witty::Cx, item: String, saved| {
            Box::pin(async move {
                say_content(&cx, &item, &saved).await?;
                let q = disc_play_query(&cx, &item).await?;
                let route = match q.as_str() {
                    "" => format!("/play/disc/test/{item}"),
                    q => format!("/play/disc/test/{item}?{q}"),
                };
                cx.host_as_module()
                    .set_play_route(&item, &witty::host::PlayRoute { route })
                    .await
            })
        })),
        main_title: None,
        open_files: None,
    }
}

/// Not a test: the module. Without the variable it does nothing.
#[tokio::test]
async fn child() {
    if std::env::var(witty::env::PROCESS).is_err() {
        return;
    }
    // What a module's own play route does with the stored settings.
    async fn query(
        cx: witty::Cx,
        witty::web::Path(item): witty::web::Path<String>,
    ) -> Result<String, witty::Problem> {
        disc_play_query(&cx, &item).await
    }
    let cfg = config();
    let discs = Arc::new(Discs::new(cfg.limits));
    let router =
        routes_of(cfg, discs.clone()).route("/test/play-query/{item}", witty::web::get(query));
    let limits = move |cx: witty::Cx, e: witty::module::Event| {
        let discs = discs.clone();
        async move {
            let who = e.data["user"].as_str().unwrap_or_default();
            discs.limits_changed(&cx, who).await
        }
    };
    let module = Module::new()
        .routes(router)
        .event(witty::events::USER_LIMITS_CHANGED, limits);
    let _ =
        witty_disc_routes::playback::playback(module, &config(), witty_disc_routes::playback::DVD)
            .run()
            .await;
}

/// Every route of the module, as the manifest's routes document says them.
const ROUTES: [(&str, &str, &[&str]); 16] = [
    ("post", "/discs/{item}/sessions", &["item"]),
    (
        "get",
        "/discs/{item}/thumb/{ttn}/{n}",
        &["item", "ttn", "n"],
    ),
    ("get", "/sessions/{sid}", &["sid"]),
    ("delete", "/sessions/{sid}", &["sid"]),
    ("post", "/sessions/{sid}/action", &["sid"]),
    (
        "get",
        "/sessions/{sid}/art/{art}/{kind}/{n}",
        &["sid", "art", "kind", "n"],
    ),
    ("get", "/sessions/{sid}/sound/{id}", &["sid", "id"]),
    ("get", "/sessions/{sid}/subs", &["sid"]),
    ("get", "/sessions/{sid}/subpic/{key}", &["sid", "key"]),
    ("get", "/sessions/{sid}/bdj", &["sid"]),
    ("get", "/sessions/{sid}/bdj/frame", &["sid"]),
    ("get", "/dialogs/disc-settings/{item}", &["item"]),
    ("put", "/dialogs/disc-settings/{item}", &["item"]),
    ("get", "/dialogs/disc-names/{item}", &["item"]),
    ("put", "/dialogs/disc-names/{item}", &["item"]),
    ("get", "/test/play-query/{item}", &["item"]),
];

/// The module's manifest with the dialogs' fragment merged in, as a module does: objects are joined, lists appended.
fn merged(mut a: Value, b: Value) -> Value {
    fn join(a: &mut Value, b: Value) {
        match (a, b) {
            (Value::Object(x), Value::Object(y)) => {
                for (k, v) in y {
                    join(x.entry(k).or_insert(Value::Null), v);
                }
            }
            (Value::Array(x), Value::Array(y)) => x.extend(y),
            (a, b) => *a = b,
        }
    }
    join(&mut a, b);
    a
}

/// The module answered for `7` in scanDescribe, so it may set that disc's play route.
fn start() -> (tempfile::TempDir, WittyHost) {
    start_with(|o| o)
}

/// A copy-protected disc, `50`: a disc folder with an AACS key file.
fn protected(o: Options) -> Options {
    o.item_files(
        "50",
        "discs",
        "disc",
        "Protected disc",
        vec![
            ("BDMV/index.bdmv".into(), b"INDX0200".to_vec()),
            ("AACS/Unit_Key_RO.inf".into(), vec![0; 16]),
        ],
    )
}

fn start_with(more: impl FnOnce(Options) -> Options) -> (tempfile::TempDir, WittyHost) {
    let dir = tempfile::tempdir().unwrap();
    let mut paths = serde_json::Map::new();
    for (n, (method, path, params)) in ROUTES.iter().enumerate() {
        let params: Vec<Value> = params
            .iter()
            .map(|p| json!({"name": p, "in": "path", "required": true, "schema": {"type": "string"}}))
            .collect();
        let op = json!({"operationId": format!("op{n}"), "x-witty-auth": "user", "parameters": params,
            "responses": {"200": {"description": "x"}}});
        paths
            .entry(path.to_string())
            .or_insert_with(|| json!({}))
            .as_object_mut()
            .unwrap()
            .insert(method.to_string(), op);
    }
    let routes =
        json!({"openapi": "3.1.0", "info": {"title": "T", "version": "1"}, "paths": paths});
    let manifest = json!({"id": "test", "name": "Test", "version": "1.0.0-alpha", "publisher": "someone", "license": "MIT",
        "status": "stable", "api": "7", "server": ">=0.10.0-alpha", "routes": "api.json",
        "processes": {"main": {"limits": {"memory": "100MB", "cpu": 1}}},
        "permissions": [{"capability": "library.read", "why": "The test needs it."},
                        {"capability": "media.read", "why": "The test needs it."},
                        {"capability": "library.write", "why": "The test needs it."},
                        {"capability": "users.read", "why": "The test needs it."},
                        {"capability": "store", "why": "The test needs it."}],
        "events": {"subscribe": ["user.limits.changed"]},
        "extends": {"scan": {"process": "main", "identify": true, "libraryKinds": ["discs"],
                             "itemKinds": ["movie", "show"]}}});
    let manifest = merged(manifest, manifest_fragment("views", &["disc"]));
    let manifest = merged(
        manifest,
        witty_disc_routes::playback::manifest_fragment(witty_disc_routes::playback::DVD),
    );
    witty_disc_routes::playback::write_contract(dir.path(), witty_disc_routes::playback::DVD)
        .unwrap();
    for (name, text) in [
        ("witty.json", manifest.to_string()),
        ("api.json", routes.to_string()),
    ] {
        std::fs::write(dir.path().join(name), text).unwrap();
    }
    std::fs::create_dir_all(dir.path().join("data-in")).unwrap();
    witty_disc_routes::views::write_to(dir.path().join("views")).unwrap();
    let c = witty_manifest::check(dir.path(), None);
    assert!(
        c.found.is_empty(),
        "{}",
        c.found.iter().map(ToString::to_string).collect::<String>()
    );
    let exe = std::env::current_exe()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let commands = BTreeMap::from([(
        "main".to_owned(),
        [&exe, "--exact", "child", "--nocapture"]
            .map(Into::into)
            .into(),
    )]);
    let o =
        more(Options::new(dir.path(), c.manifest.unwrap(), c.routes, commands).described(&["7"]));
    (dir, WittyHost::start(o).unwrap())
}

/// What an app sees of an answer: status, content type, cache control and body.
struct Seen {
    status: u16,
    kind: Option<String>,
    cache: Option<String>,
    body: Vec<u8>,
}

impl Seen {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).unwrap_or_else(|_| panic!("not JSON: {:?}", self.body))
    }
}

async fn call(
    h: &WittyHost,
    who: Option<&Person>,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Seen {
    let mut r = Request::builder().method(method).uri(path);
    let body = match body {
        Some(b) => {
            r = r.header("content-type", "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let (parts, body) = r.body(body).unwrap().into_parts();
    let bytes = to_bytes(body, usize::MAX).await.unwrap();
    // A module process that has only just started can be unreachable for a moment on a slow runner (WM3005, 503):
    // that is the transport, not the module's answer, so it is asked again a few times.
    let mut tries = 0;
    let answer = loop {
        let again = Request::from_parts(parts.clone(), Body::from(bytes.clone()));
        match h.request(who, again).await {
            Err(p) if p.code == "WM3005" && tries < 5 => {
                tries += 1;
                tokio::time::sleep(std::time::Duration::from_millis(200 * tries)).await;
            }
            a => break a,
        }
    };
    match answer {
        Err(p) => Seen {
            status: p.status,
            kind: None,
            cache: None,
            body: serde_json::to_vec(
                &json!({"code": p.code, "title": p.title, "detail": p.detail}),
            )
            .unwrap(),
        },
        Ok(a) => {
            let header = |n: &str| {
                a.headers()
                    .get(n)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned)
            };
            let (kind, cache, status) = (
                header("content-type"),
                header("cache-control"),
                a.status().as_u16(),
            );
            Seen {
                status,
                kind,
                cache,
                body: to_bytes(a.into_body(), usize::MAX).await.unwrap().to_vec(),
            }
        }
    }
}

async fn get(h: &WittyHost, who: &Person, path: &str) -> Seen {
    call(h, Some(who), "GET", path, None).await
}

/// Opens `7` for `who`; the session id.
async fn open(h: &WittyHost, who: &Person) -> String {
    let a = call(h, Some(who), "POST", "/discs/7/sessions", Some(json!({}))).await;
    assert_eq!(a.status, 200, "{}", String::from_utf8_lossy(&a.body));
    a.json()["sessionId"].as_str().unwrap().to_owned()
}

fn sam() -> Person {
    people()[1].clone()
}

fn robin() -> Person {
    people()[2].clone()
}

/// A person's open disc is closed when their limits no longer let them see it, and nobody else's is.
#[tokio::test(flavor = "multi_thread")]
async fn a_disc_someone_may_no_longer_see_is_closed() {
    // The made-up item 2 is for 12 and up, Sam's limit; here it has a disc's files and the module's own word for it.
    let disc = vec![("BDMV/index.bdmv".into(), b"INDX0200".to_vec())];
    let (_d, h) = start_with(|o| {
        o.item_files("2", "discs", "disc", "A disc", disc)
            .identified_as("2", "disc")
    });
    let open = async |who: &Person| {
        let a = call(&h, Some(who), "POST", "/discs/2/sessions", Some(json!({}))).await;
        assert_eq!(a.status, 200, "{}", String::from_utf8_lossy(&a.body));
        a.json()["sessionId"].as_str().unwrap().to_owned()
    };
    let (sams, robins) = (open(&sam()).await, open(&robin()).await);
    let status =
        async |who: &Person, sid: &str| get(&h, who, &format!("/sessions/{sid}")).await.status;
    // Still allowed: it goes on.
    h.change_limits("2", |p| p.max_age = Some(13)).unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
    assert_eq!(status(&sam(), &sams).await, 200);
    h.change_limits("2", |p| p.max_age = Some(7)).unwrap();
    let mut now = 200;
    for _ in 0..250 {
        now = status(&sam(), &sams).await;
        if now != 200 {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert_eq!(now, 404, "the session has ended");
    assert_eq!(status(&robin(), &robins).await, 200);
    h.stop().await;
}

const HOUR: &str = "private, max-age=3600";

#[tokio::test(flavor = "multi_thread")]
async fn open_answers_the_session_the_presentation_and_the_disc() {
    let (_d, h) = start();
    let a = call(
        &h,
        Some(&sam()),
        "POST",
        "/discs/7/sessions",
        Some(json!({})),
    )
    .await;
    assert_eq!(a.status, 200);
    let v = a.json();
    assert_eq!(v["sessionId"].as_str().unwrap().len(), 32);
    assert_eq!(v["presentation"]["kind"], "menu");
    assert_eq!(v["info"]["kind"], "dvd");
    assert_eq!(
        v["stream"]["url"], "/hls/fixed",
        "the presentation's clip is a stream"
    );
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn open_refuses_an_item_that_is_not_a_disc_or_does_not_exist() {
    let (_d, h) = start();
    let who = sam();
    // 1 is a film: not one of this module's kinds.
    let film = call(&h, Some(&who), "POST", "/discs/1/sessions", Some(json!({}))).await;
    assert_eq!(film.status, 400);
    let none = call(
        &h,
        Some(&who),
        "POST",
        "/discs/404/sessions",
        Some(json!({})),
    )
    .await;
    assert_eq!(none.status, 404);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_call_with_no_person_is_refused() {
    let (_d, h) = start();
    let a = call(&h, None, "POST", "/discs/7/sessions", Some(json!({}))).await;
    assert!(a.status == 401 || a.status == 403, "{}", a.status);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn get_session_answers_the_presentation_then_delete_ends_it() {
    let (_d, h) = start();
    let who = sam();
    let sid = open(&h, &who).await;
    let p = format!("/sessions/{sid}");
    let a = get(&h, &who, &p).await;
    assert_eq!(a.status, 200);
    assert_eq!(a.json()["presentation"]["kind"], "menu");
    let d = call(&h, Some(&who), "DELETE", &p, None).await;
    assert_eq!((d.status, d.json()), (200, json!({"ok": true})));
    for path in [
        p.clone(),
        format!("{p}/art/1/overlay/1.png"),
        format!("{p}/sound/1.wav"),
        format!("{p}/subs"),
        format!("{p}/subpic/k1.png"),
        format!("{p}/bdj"),
        format!("{p}/bdj/frame"),
    ] {
        assert_eq!(
            get(&h, &who, &path).await.status,
            404,
            "{path} after DELETE"
        );
    }
    let act = call(
        &h,
        Some(&who),
        "POST",
        &format!("{p}/action"),
        Some(json!({"type": "tick"})),
    )
    .await;
    assert_eq!(act.status, 404, "action after DELETE");
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn another_person_holding_the_session_id_gets_404_and_closes_nothing() {
    let (_d, h) = start();
    let (owner, other) = (sam(), robin());
    let sid = open(&h, &owner).await;
    let p = format!("/sessions/{sid}");
    assert_eq!(get(&h, &other, &p).await.status, 404);
    assert_eq!(
        get(&h, &other, &format!("{p}/art/1/overlay/1.png"))
            .await
            .status,
        404
    );
    let act = call(
        &h,
        Some(&other),
        "POST",
        &format!("{p}/action"),
        Some(json!({"type": "tick"})),
    )
    .await;
    assert_eq!(act.status, 404);
    // Their DELETE answers as if it worked, and closes nothing.
    let d = call(&h, Some(&other), "DELETE", &p, None).await;
    assert_eq!(d.status, 200);
    assert_eq!(
        get(&h, &owner, &p).await.status,
        200,
        "the owner's session is still open"
    );
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_action_answers_the_new_presentation() {
    let (_d, h) = start();
    let who = sam();
    let sid = open(&h, &who).await;
    let a = call(
        &h,
        Some(&who),
        "POST",
        &format!("/sessions/{sid}/action"),
        Some(json!({"type": "key", "key": "enter"})),
    )
    .await;
    assert_eq!(a.status, 200);
    let v = a.json();
    assert_eq!(v["sessionId"], sid.as_str());
    assert_eq!(
        v["presentation"]["serial"], 2,
        "the action moved the presentation on"
    );
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn art_is_a_cached_png_or_404() {
    let (_d, h) = start();
    let who = sam();
    let p = format!("/sessions/{}", open(&h, &who).await);
    for kind in ["overlay", "highlight", "effect"] {
        let a = get(&h, &who, &format!("{p}/art/1/{kind}/2.png?f=3")).await;
        assert_eq!(a.status, 200, "{kind}");
        assert_eq!(
            (a.kind.as_deref(), a.cache.as_deref()),
            (Some("image/png"), Some(HOUR)),
            "{kind}"
        );
        assert_eq!(a.body, PNG);
    }
    assert_eq!(
        get(&h, &who, &format!("{p}/art/2/overlay/1.png"))
            .await
            .status,
        404,
        "no such art"
    );
    assert_eq!(
        get(&h, &who, &format!("{p}/art/1/mask/1.png")).await.status,
        404,
        "unknown kind"
    );
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn art_is_drawn_at_the_size_asked_for() {
    let (_d, h) = start();
    let who = sam();
    let p = format!("/sessions/{}", open(&h, &who).await);
    let a = get(
        &h,
        &who,
        &format!("{p}/art/1/highlight/2.png?f=1&w=1920&h=1080"),
    )
    .await;
    assert_eq!(a.status, 200);
    assert_eq!(a.body, b"1920x1080", "the size reaches the session");
    let plain = get(&h, &who, &format!("{p}/art/1/overlay/1.png")).await;
    assert_eq!(plain.body, PNG, "no size draws at the display size");
    for bad in [
        "w=1920",
        "h=1080",
        "w=8&h=8",
        "w=7681&h=1080",
        "w=1920&h=4321",
        "w=x&h=1",
    ] {
        assert_eq!(
            get(&h, &who, &format!("{p}/art/1/overlay/1.png?{bad}"))
                .await
                .status,
            400,
            "{bad}"
        );
    }
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn sound_is_a_cached_wav_or_404() {
    let (_d, h) = start();
    let who = sam();
    let p = format!("/sessions/{}", open(&h, &who).await);
    let a = get(&h, &who, &format!("{p}/sound/1.wav")).await;
    assert_eq!(a.status, 200);
    assert_eq!(
        (a.kind.as_deref(), a.cache.as_deref()),
        (Some("audio/wav"), Some(HOUR))
    );
    assert_eq!(a.body, WAV);
    assert_eq!(get(&h, &who, &format!("{p}/sound/2.wav")).await.status, 404);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn subpic_is_a_cached_png_or_404() {
    let (_d, h) = start();
    let who = sam();
    let p = format!("/sessions/{}", open(&h, &who).await);
    let a = get(&h, &who, &format!("{p}/subpic/k1.png")).await;
    assert_eq!(a.status, 200);
    assert_eq!(
        (a.kind.as_deref(), a.cache.as_deref()),
        (Some("image/png"), Some(HOUR))
    );
    assert_eq!(a.body, PNG);
    assert_eq!(
        get(&h, &who, &format!("{p}/subpic/k2.png")).await.status,
        404
    );
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn subs_answer_an_array_and_a_read_error_answers_400() {
    let (_d, h) = start();
    let who = sam();
    let p = format!("/sessions/{}", open(&h, &who).await);
    let a = get(&h, &who, &format!("{p}/subs?ttn=1&stream=1&from=0&to=10")).await;
    assert_eq!(a.status, 200);
    let v = a.json();
    assert_eq!(v.as_array().map(Vec::len), Some(1), "{v}");
    assert_eq!(
        get(&h, &who, &format!("{p}/subs?ttn=1&stream=99&from=0&to=10"))
            .await
            .status,
        400
    );
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_disc_without_java_polls_gone_and_has_no_frame() {
    let (_d, h) = start();
    let who = sam();
    let p = format!("/sessions/{}", open(&h, &who).await);
    let a = get(&h, &who, &format!("{p}/bdj?since=0")).await;
    assert_eq!(a.status, 200);
    assert_eq!(a.json()["gone"], true);
    assert_eq!(get(&h, &who, &format!("{p}/bdj/frame")).await.status, 404);
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chapter_picture_is_a_cached_jpeg_and_bad_asks_are_404() {
    let (_d, h) = start();
    let who = sam();
    let a = get(&h, &who, "/discs/7/thumb/1/2.jpg").await;
    assert_eq!(a.status, 200);
    assert_eq!(
        (a.kind.as_deref(), a.cache.as_deref()),
        (Some("image/jpeg"), Some("private, no-cache"))
    );
    assert_eq!(a.body, JPG);
    for bad in [
        "/discs/7/thumb/0/1.jpg",   // a bad title
        "/discs/7/thumb/1/0.jpg",   // a bad chapter
        "/discs/7/thumb/1/9.jpg",   // a chapter the title hasn't
        "/discs/7/thumb/x/1.jpg",   // not a number
        "/discs/1/thumb/1/1.jpg",   // a film, not a disc
        "/discs/404/thumb/1/1.jpg", // no such item
    ] {
        assert_eq!(get(&h, &who, bad).await.status, 404, "{bad}");
    }
    h.stop().await;
}

fn admin() -> Person {
    people()[0].clone()
}

async fn put(h: &WittyHost, who: &Person, path: &str, body: Value) -> Seen {
    call(h, Some(who), "PUT", path, Some(body)).await
}

fn options(form: &Value, field: &str) -> Vec<String> {
    form["fields"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["id"] == field)
        .unwrap_or_else(|| panic!("no field {field}"))["options"]
        .as_array()
        .unwrap()
        .iter()
        .map(|o| o["value"].as_str().unwrap().to_owned())
        .collect()
}

#[tokio::test]
async fn the_settings_dialog_is_for_administrators() {
    let (_d, h) = start();
    let path = "/dialogs/disc-settings/7";
    assert_eq!(get(&h, &sam(), path).await.status, 403);
    assert_eq!(put(&h, &sam(), path, json!({})).await.status, 403);
    assert_eq!(put(&h, &admin(), path, json!({})).await.status, 200);
    let a = get(&h, &admin(), path).await;
    assert_eq!(a.status, 200, "{}", String::from_utf8_lossy(&a.body));
    let v = a.json();
    assert_eq!(v["title"], "Disc settings");
    assert_eq!(v["editable"], true);
    assert_eq!(
        v["values"],
        json!({"content": "", "playMode": "", "insertFx": ""})
    );
    assert_eq!(options(&v, "content"), ["", "movie", "tv"]);
    // The fake disc has menus, so the menu start is offered.
    assert_eq!(v["hasMenus"], true);
    assert_eq!(options(&v, "playMode"), ["", "menu", "title"]);
    assert_eq!(options(&v, "insertFx"), ["", "on", "off"]);
    h.stop().await;
}

#[tokio::test]
async fn a_saved_setting_shows_again_and_feeds_the_play_query() {
    let (_d, h) = start();
    let want = json!({"content": "tv", "playMode": "menu", "insertFx": "off"});
    let a = put(&h, &admin(), "/dialogs/disc-settings/7", want.clone()).await;
    assert_eq!(a.status, 200, "{}", String::from_utf8_lossy(&a.body));
    assert_eq!(a.json(), want);
    // It is there when the dialog is opened again.
    let v = get(&h, &admin(), "/dialogs/disc-settings/7").await.json();
    assert_eq!(v["values"], want);
    let q = get(&h, &sam(), "/test/play-query/7").await;
    assert_eq!(String::from_utf8_lossy(&q.body), "mode=menu&fx=off");
    // Back to the defaults: no query.
    let off = json!({"content": "", "playMode": "", "insertFx": ""});
    assert_eq!(
        put(&h, &admin(), "/dialogs/disc-settings/7", off)
            .await
            .status,
        200
    );
    let q = get(&h, &sam(), "/test/play-query/7").await;
    assert_eq!(q.body, b"");
    h.stop().await;
}

#[tokio::test]
async fn saving_a_discs_settings_sets_its_play_route_again() {
    let (_d, h) = start();
    let route = || async {
        h.client(None)
            .get_item("7", &witty::host::GetItemParams::default())
            .await
            .unwrap()
            .play_route
    };
    let menu = json!({"content": "", "playMode": "menu", "insertFx": "off"});
    assert_eq!(
        put(&h, &admin(), "/dialogs/disc-settings/7", menu)
            .await
            .status,
        200
    );
    assert_eq!(
        route().await.as_deref(),
        Some("/play/disc/test/7?mode=menu&fx=off")
    );
    // Back to the defaults: the plain route.
    let off = json!({"content": "", "playMode": "", "insertFx": ""});
    assert_eq!(
        put(&h, &admin(), "/dialogs/disc-settings/7", off)
            .await
            .status,
        200
    );
    assert_eq!(route().await.as_deref(), Some("/play/disc/test/7"));
    h.stop().await;
}

#[tokio::test]
async fn what_is_on_a_disc_is_said_on_its_item() {
    let (_d, h) = start();
    let said = || async {
        h.client(None)
            .get_item("7", &witty::host::GetItemParams::default())
            .await
            .unwrap()
            .fields
            .get("test.content")
            .cloned()
    };
    for (content, want) in [
        ("tv", json!("TV series")),
        ("movie", json!("Movie")),
        ("", Value::Null),
    ] {
        let b = json!({"content": content, "playMode": "", "insertFx": ""});
        let r = put(&h, &admin(), "/dialogs/disc-settings/7", b).await;
        assert_eq!(r.status, 200);
        assert_eq!(said().await.unwrap_or_default(), want, "{content:?}");
    }
    h.stop().await;
}

/// The kind goes on its own: what a host refuses of it leaves the words, which are already there.
#[tokio::test]
async fn a_movie_or_a_series_is_the_items_kind_and_a_refused_kind_keeps_the_words() {
    for chosen_by_admin in [false, true] {
        let (_d, h) = start_with(|o| {
            let o = o.identified(&["7"]);
            if chosen_by_admin {
                o.admin_kind("7")
            } else {
                o
            }
        });
        let b = json!({"content": "tv", "playMode": "", "insertFx": ""});
        let r = put(&h, &admin(), "/dialogs/disc-settings/7", b).await;
        assert_eq!(r.status, 200);
        let item = h
            .client(None)
            .get_item("7", &witty::host::GetItemParams::default())
            .await
            .unwrap();
        assert_eq!(item.fields.get("test.content"), Some(&json!("TV series")));
        assert_eq!(item.kind == "show", !chosen_by_admin, "{}", item.kind);
        h.stop().await;
    }
}

#[tokio::test]
async fn a_setting_that_is_not_a_choice_is_refused_and_keeps_what_was_there() {
    let (_d, h) = start();
    for bad in [
        json!({"playMode": "loud"}),
        json!({"insertFx": "maybe"}),
        json!({"content": "game"}),
    ] {
        assert_eq!(
            put(&h, &admin(), "/dialogs/disc-settings/7", bad)
                .await
                .status,
            422
        );
    }
    let v = get(&h, &admin(), "/dialogs/disc-settings/7").await.json();
    assert_eq!(
        v["values"],
        json!({"content": "", "playMode": "", "insertFx": ""})
    );
    h.stop().await;
}

#[tokio::test]
async fn the_names_dialog_lists_the_film_its_scenes_and_the_bonus_titles() {
    let (_d, h) = start();
    let v = get(&h, &sam(), "/dialogs/disc-names/7").await.json();
    assert_eq!(v["title"], "Name titles and scenes");
    assert_eq!(v["editable"], false);
    assert_eq!(v["film"]["ttn"], 1);
    assert_eq!(v["film"]["name"], "");
    assert_eq!(v["film"]["placeholder"], "Sample disc");
    let scenes = v["film"]["scenes"].as_array().unwrap();
    assert_eq!(scenes.len(), 3, "the fake's title has three chapters");
    assert_eq!(scenes[1]["placeholder"], "Scene 2");
    assert_eq!(v["bonus"], json!([]));
    h.stop().await;
}

#[tokio::test]
async fn saved_names_show_again_and_feed_the_chapter_names_of_an_answer() {
    let (_d, h) = start();
    let names = json!({"titles": {"1": "  The Film "}, "chapters": {"1": {"1": "Opening", "3": "Finale", "2": "  "}}});
    let a = put(&h, &admin(), "/dialogs/disc-names/7", names).await;
    assert_eq!(a.status, 200, "{}", String::from_utf8_lossy(&a.body));
    let v = get(&h, &sam(), "/dialogs/disc-names/7").await.json();
    assert_eq!(v["film"]["name"], "The Film");
    let scenes = v["film"]["scenes"].as_array().unwrap();
    assert_eq!(
        scenes
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["Opening", "", "Finale"],
        "an empty field keeps its placeholder"
    );
    // The player's answer carries them: a title playing has its chapters' names, an empty one for an unnamed chapter.
    let start = json!({"start": {"mode": "title", "ttn": 1, "chapter": 0}});
    let a = call(&h, Some(&sam()), "POST", "/discs/7/sessions", Some(start)).await;
    assert_eq!(a.status, 200, "{}", String::from_utf8_lossy(&a.body));
    assert_eq!(a.json()["chapterNames"], json!(["Opening", "", "Finale"]));
    // The disc's first play shows a menu, which no title's names go with.
    let a = call(
        &h,
        Some(&sam()),
        "POST",
        "/discs/7/sessions",
        Some(json!({})),
    )
    .await;
    assert!(a.json().get("chapterNames").is_none());
    h.stop().await;
}

#[tokio::test]
async fn names_a_disc_cannot_have_are_refused() {
    let (_d, h) = start();
    for bad in [
        json!({"titles": {"0": "x"}}),
        json!({"chapters": {"1": {"1000": "x"}}}),
        json!({"titles": {"1": "x".repeat(201)}}),
    ] {
        assert_eq!(
            put(&h, &admin(), "/dialogs/disc-names/7", bad).await.status,
            422
        );
    }
    h.stop().await;
}

#[tokio::test]
async fn only_an_administrator_saves_either_dialog() {
    let (_d, h) = start();
    let bodies = [
        ("/dialogs/disc-settings/7", json!({"insertFx": "on"})),
        ("/dialogs/disc-names/7", json!({"titles": {"1": "Mine"}})),
    ];
    for (path, body) in &bodies {
        assert_eq!(
            put(&h, &sam(), path, body.clone()).await.status,
            403,
            "{path}"
        );
        assert_eq!(
            call(&h, None, "PUT", path, Some(body.clone())).await.status,
            401,
            "{path}"
        );
    }
    // Nothing was kept.
    let v = get(&h, &admin(), "/dialogs/disc-settings/7").await.json();
    assert_eq!(v["values"]["insertFx"], "");
    let v = get(&h, &admin(), "/dialogs/disc-names/7").await.json();
    assert_eq!(v["film"]["name"], "");
    h.stop().await;
}

#[tokio::test]
async fn an_item_that_is_not_a_disc_has_no_dialogs() {
    let (_d, h) = start();
    for path in [
        "/dialogs/disc-settings/1", // a film
        "/dialogs/disc-settings/404",
        "/dialogs/disc-names/1",
        "/dialogs/disc-names/404",
    ] {
        assert_eq!(get(&h, &admin(), path).await.status, 404, "{path}");
        assert_eq!(
            put(&h, &admin(), path, json!({})).await.status,
            404,
            "{path}"
        );
    }
    h.stop().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_copy_protected_disc_is_refused_and_gets_no_chapter_picture() {
    let (_dir, h) = start_with(protected);
    let who = sam();
    let a = call(
        &h,
        Some(&who),
        "POST",
        "/discs/50/sessions",
        Some(json!({})),
    )
    .await;
    assert_eq!(a.status, 403, "{:?}", String::from_utf8_lossy(&a.body));
    assert_eq!(a.json()["code"], "DISC403");
    let a = get(&h, &who, "/discs/50/thumb/1/1.jpg").await;
    assert_eq!(a.status, 404);
    // The unprotected disc beside it still opens.
    assert!(!open(&h, &who).await.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn another_module_lists_a_discs_titles_and_streams_one_through_disc_playback() {
    let (_dir, h) = start();
    // The caller is another module: it holds `features.use`.
    let uses = ["features.use".to_owned()];
    let c = h.client_with(Some(&sam()), &uses);
    let t = c
        .call_feature("disc.playback.dvd", "titles", &json!({"item": "7"}))
        .await
        .unwrap();
    assert_eq!(t["titles"][0]["n"], 1);
    assert_eq!(t["titles"][0]["chapters"], 3);
    assert!(t["titles"][0]["durationSec"].as_f64().is_some());
    assert!(
        t["titles"][0].get("scenes").is_none(),
        "scenes only for the title asked for"
    );
    // Asked with a title, it carries its scenes: each chapter's start, and an administrator's name for it.
    let names = json!({"titles": {}, "chapters": {"1": {"2": "The harbour"}}});
    assert_eq!(
        put(&h, &admin(), "/dialogs/disc-names/7", names)
            .await
            .status,
        200
    );
    let t1 = c
        .call_feature(
            "disc.playback.dvd",
            "titles",
            &json!({"item": "7", "ttn": 0}),
        )
        .await
        .unwrap();
    assert_eq!(
        t1["titles"][0]["scenes"],
        json!([
            {"n": 1, "start": 0.0, "end": 600.5, "picture": "/api/v2/modules/test/discs/7/thumb/1/1"},
            {"n": 2, "start": 600.5, "end": 1800.0, "label": "The harbour", "picture": "/api/v2/modules/test/discs/7/thumb/1/2"},
            // The disc won't play the third chapter: no picture. It ends where the title does.
            {"n": 3, "start": 1800.0, "end": 3600.0}
        ])
    );
    let e = c
        .call_feature(
            "disc.playback.dvd",
            "titles",
            &json!({"item": "7", "ttn": 9}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.status, 404);
    // Title 0 is the main one; the answer is the host's stream and the title's length.
    let s = c
        .call_feature(
            "disc.playback.dvd",
            "stream",
            &json!({"item": "7", "ttn": 0, "chapter": 2}),
        )
        .await
        .unwrap();
    assert_eq!(s["ttn"], 1);
    // Chapter 2 of the fake disc starts 20 seconds in.
    assert_eq!(
        s["url"],
        "/hls/fixed?start=20&length=0&lowPower=false&maxHeight=0"
    );
    assert_eq!(s["durationSec"], t["titles"][0]["durationSec"]);
    // No such title, not a disc, and a copy-protected disc are each refused.
    let e = c
        .call_feature(
            "disc.playback.dvd",
            "stream",
            &json!({"item": "7", "ttn": 9}),
        )
        .await
        .unwrap_err();
    assert_eq!(e.status, 404);
    let e = c
        .call_feature("disc.playback.dvd", "titles", &json!({"item": "1"}))
        .await
        .unwrap_err();
    assert_eq!(e.status, 400);
    let (_d2, h2) = start_with(protected);
    let e = h2
        .client_with(Some(&sam()), &uses)
        .call_feature("disc.playback.dvd", "titles", &json!({"item": "50"}))
        .await
        .unwrap_err();
    assert_eq!(e.status, 403);
}

/// `witty test` runs every example of a feature's contract against its test host, which has no disc a real module
/// plays: so the examples are the one answer every disc module gives there, a missing item.
#[tokio::test(flavor = "multi_thread")]
async fn every_example_of_disc_playback_is_answered_as_its_contract_says() {
    let (_dir, h) = start();
    let uses = ["features.use".to_owned()];
    let c = h.client_with(Some(&sam()), &uses);
    let contract: Value = serde_json::from_str(&witty_disc_routes::playback::contract(
        witty_disc_routes::playback::DVD,
    ))
    .unwrap();
    let mut n = 0;
    for call in contract["calls"].as_array().unwrap() {
        for e in call["examples"].as_array().unwrap() {
            let got = c
                .call_feature(
                    "disc.playback.dvd",
                    call["name"].as_str().unwrap(),
                    &e["request"],
                )
                .await;
            assert_eq!(
                got.unwrap_err().status,
                e["problem"]["status"].as_u64().unwrap() as u16,
                "{e}"
            );
            n += 1;
        }
    }
    assert!(n >= 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_cut_starts_at_from_and_stops_by_itself_at_to() {
    let (_dir, h) = start();
    let uses = ["features.use".to_owned()];
    let c = h.client_with(Some(&sam()), &uses);
    let stream = |q: Value| {
        let c = &c;
        async move { c.call_feature("disc.playback.dvd", "stream", &q).await }
    };
    // The start and the length reach the streamer; the answer's length is the cut's.
    let s = stream(json!({"item": "7", "from": 100, "to": 160}))
        .await
        .unwrap();
    assert_eq!(
        s["url"],
        "/hls/fixed?start=100&length=60&lowPower=false&maxHeight=0"
    );
    assert_eq!(s["durationSec"], 60.0);
    // From alone plays to the title's end, with no end for the host to impose.
    let s = stream(json!({"item": "7", "from": 3000})).await.unwrap();
    assert_eq!(
        s["url"],
        "/hls/fixed?start=3000&length=0&lowPower=false&maxHeight=0"
    );
    assert_eq!(s["durationSec"], 600.0);
    // To alone ends from the start of the title.
    let s = stream(json!({"item": "7", "to": 90})).await.unwrap();
    assert_eq!(
        s["url"],
        "/hls/fixed?start=0&length=90&lowPower=false&maxHeight=0"
    );
    // from replaces chapter.
    let s = stream(json!({"item": "7", "chapter": 2, "from": 5, "to": 15}))
        .await
        .unwrap();
    assert_eq!(
        s["url"],
        "/hls/fixed?start=5&length=10&lowPower=false&maxHeight=0"
    );
    // Outside the title, reversed, empty, negative: 422 with a plain detail.
    for q in [
        json!({"item": "7", "from": 3600}),
        json!({"item": "7", "from": 4000}),
        json!({"item": "7", "to": 3601}),
        json!({"item": "7", "from": 200, "to": 100}),
        json!({"item": "7", "from": 100, "to": 100}),
        json!({"item": "7", "from": -1}),
        json!({"item": "7", "to": 0}),
        json!({"item": "7", "chapter": 2, "to": 10}),
    ] {
        let e = stream(q.clone()).await.unwrap_err();
        assert_eq!(e.status, 422, "{q}");
        assert!(!e.detail.is_empty(), "{q}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_preview_is_low_power_small_and_ends_after_five_minutes() {
    let (_dir, h) = start();
    let uses = ["features.use".to_owned()];
    let c = h.client_with(Some(&sam()), &uses);
    let s = c
        .call_feature(
            "disc.playback.dvd",
            "stream",
            &json!({"item": "7", "preview": true}),
        )
        .await
        .unwrap();
    assert_eq!(
        s["url"],
        "/hls/fixed?start=0&length=300&lowPower=true&maxHeight=360"
    );
    assert_eq!(s["durationSec"], 300.0);
    // It counts from where it starts, and an end that is asked for is kept.
    let s = c
        .call_feature(
            "disc.playback.dvd",
            "stream",
            &json!({"item": "7", "from": 1000, "preview": true}),
        )
        .await
        .unwrap();
    assert_eq!(
        s["url"],
        "/hls/fixed?start=1000&length=300&lowPower=true&maxHeight=360"
    );
    let s = c
        .call_feature(
            "disc.playback.dvd",
            "stream",
            &json!({"item": "7", "from": 1000, "to": 1030, "preview": true}),
        )
        .await
        .unwrap();
    assert_eq!(
        s["url"],
        "/hls/fixed?start=1000&length=30&lowPower=true&maxHeight=360"
    );
    // Near the title's end it stops there.
    let s = c
        .call_feature(
            "disc.playback.dvd",
            "stream",
            &json!({"item": "7", "from": 3500, "preview": true}),
        )
        .await
        .unwrap();
    assert_eq!(s["durationSec"], 100.0);
}

#[tokio::test(flavor = "multi_thread")]
async fn media_gives_the_titles_disc_media_and_where_the_cut_falls_in_it() {
    let (_dir, h) = start();
    let uses = ["features.use".to_owned()];
    let c = h.client_with(Some(&sam()), &uses);
    let ask = |q: Value| {
        let c = &c;
        async move { c.call_feature("disc.playback.dvd", "media", &q).await }
    };
    // The main title: its media as the host takes it, and the whole title as the cut.
    let m = ask(json!({"item": "7", "ttn": 0})).await.unwrap();
    assert_eq!(m["media"]["type"], "clip");
    assert_eq!(m["media"]["token"], "t1");
    assert_eq!(m["media"]["container"], "mpegts");
    assert_eq!(m["media"]["files"], json!(["BDMV/STREAM/00001.m2ts"]));
    assert_eq!(
        m["media"]["extents"],
        json!([[0, 0, 4096], [0, 8192, 2048]])
    );
    assert_eq!(
        m["media"]["segments"],
        json!([{"bytes": 6144, "startSec": 0.0, "durationSec": 3600.0, "basePts": -1}])
    );
    assert_eq!(m["media"]["durationSec"], 3600.0);
    assert_eq!(
        (m["start"].as_f64(), m["length"].as_f64()),
        (Some(0.0), Some(3600.0))
    );
    // A cut: where it begins in the media, and its length.
    let m = ask(json!({"item": "7", "from": 100, "to": 160}))
        .await
        .unwrap();
    assert_eq!(
        (m["start"].as_f64(), m["length"].as_f64()),
        (Some(100.0), Some(60.0))
    );
    let m = ask(json!({"item": "7", "from": 3000})).await.unwrap();
    assert_eq!(
        (m["start"].as_f64(), m["length"].as_f64()),
        (Some(3000.0), Some(600.0))
    );
    // A bad range is a 422, a missing title a 404.
    for q in [
        json!({"item": "7", "from": 200, "to": 100}),
        json!({"item": "7", "to": 3601}),
        json!({"item": "7", "from": 3600}),
    ] {
        assert_eq!(ask(q).await.unwrap_err().status, 422);
    }
    assert_eq!(
        ask(json!({"item": "7", "ttn": 9}))
            .await
            .unwrap_err()
            .status,
        404
    );
}

/// A scene's stream is the whole title's: the player goes to the scene inside it, on the title's own clock.
#[tokio::test(flavor = "multi_thread")]
async fn a_scene_is_played_in_the_whole_titles_stream() {
    let (_d, h) = start();
    let a = call(
        &h,
        Some(&sam()),
        "POST",
        "/discs/7/sessions",
        Some(json!({"start": {"mode": "title", "ttn": 1, "chapter": 2}})),
    )
    .await;
    assert_eq!(a.status, 200);
    let v = a.json();
    assert_eq!(v["presentation"]["kind"], "title");
    assert_eq!(v["presentation"]["media"]["startSec"], 20.0);
    assert_eq!(v["stream"]["url"], "/hls/fixed");
    h.stop().await;
}
