// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The open discs: who has them, how long they've been left, and the limits.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

// tokio's clock: the same as the system's, and a test can stop it and move it on.
use tokio::time::Instant;

use witty::Problem;
use witty_disc_fs::DiscFs;
use witty_disc_session::{BdjPoll, Info, Opener, Prefs, Presentation, Session, Start};

/// How many discs may be open, and for how long.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Open discs on the server: each keeps its files and its parsed structure.
    pub max: usize,
    /// Open discs per account: one account opening discs goes through its own before anyone else's.
    pub per_account: usize,
    /// A disc left alone this long is closed.
    pub idle: Duration,
    /// How often open discs are looked at, while there are any.
    pub sweep_every: Duration,
    /// How long a Java poll waits for a change.
    pub bdj_wait: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max: 16,
            per_account: 4,
            idle: Duration::from_secs(30 * 60),
            sweep_every: Duration::from_secs(60),
            bdj_wait: Duration::from_secs(8),
        }
    }
}

/// One open disc.
pub struct Entry {
    /// Its id, a random secret.
    pub id: String,
    /// The person who opened it, or none for the module itself.
    pub owner: Option<String>,
    /// The item it plays.
    pub item: String,
    /// Preferences it was opened with.
    pub prefs: Prefs,
    pub(crate) session: Mutex<Option<Box<dyn Session>>>,
    used: Mutex<Instant>,
    /// The stream made for the last presentation's media: its token and its stream.
    pub(crate) stream: Mutex<Option<(String, crate::Stream)>>,
    /// The music's stream, by its media's token.
    pub(crate) music: Mutex<Option<(String, crate::Stream)>>,
}

impl Entry {
    fn touch(&self) {
        if let Ok(mut u) = self.used.lock() {
            *u = Instant::now();
        }
    }

    fn used(&self) -> Instant {
        self.used
            .lock()
            .map(|u| *u)
            .unwrap_or_else(|_| Instant::now())
    }

    #[cfg(test)]
    pub(crate) fn for_test(id: &str, owner: Option<&str>, used: Instant) -> Arc<Self> {
        Arc::new(Self {
            id: id.into(),
            owner: owner.map(Into::into),
            item: "1".into(),
            prefs: Prefs::default(),
            session: Mutex::new(None),
            used: Mutex::new(used),
            stream: Mutex::new(None),
            music: Mutex::new(None),
        })
    }
}

pub(crate) fn expired() -> Problem {
    Problem::new(404, "DISC410", "This disc session has ended", "").fix("Open the disc again.")
}

fn failed(e: impl std::fmt::Display) -> Problem {
    Problem::new(500, "DISC500", "The disc couldn't be read", e.to_string())
}

/// Runs an engine call on a blocking thread, holding the session. A panic in an engine (a damaged or hostile
/// disc) ends only that call.
pub(crate) async fn run<T: Send + 'static>(
    e: &Arc<Entry>,
    f: impl FnOnce(&mut dyn Session) -> T + Send + 'static,
) -> Result<T, Problem> {
    e.touch();
    let e = e.clone();
    tokio::task::spawn_blocking(move || {
        let mut s = e.session.lock().map_err(|_| expired())?;
        let s = s.as_mut().ok_or_else(expired)?;
        Ok(f(s.as_mut()))
    })
    .await
    .map_err(|j| failed(format!("the engine stopped: {j}")))?
}

pub(crate) async fn bdj_poll(
    e: &Arc<Entry>,
    since: i64,
    wait: Duration,
) -> Result<BdjPoll, Problem> {
    // The applications are asked for without holding the session while waiting: keys still reach it.
    let bdj = run(e, |s| s.bdj()).await?;
    let Some(bdj) = bdj else {
        let p = run(e, |s| s.current()).await?;
        return Ok(BdjPoll {
            gone: true,
            presentation: Some(p),
            ..Default::default()
        });
    };
    e.touch();
    tokio::task::spawn_blocking(move || bdj.poll(since, wait))
        .await
        .map_err(failed)
}

pub(crate) async fn bdj_frame(e: &Arc<Entry>) -> Result<Option<Vec<u8>>, Problem> {
    let bdj = run(e, |s| s.bdj()).await?;
    match bdj {
        Some(b) => tokio::task::spawn_blocking(move || b.frame())
            .await
            .map_err(failed),
        None => Ok(None),
    }
}

/// The open discs of one module.
pub struct Discs {
    limits: Limits,
    all: Mutex<HashMap<String, Arc<Entry>>>,
    /// The sweep runs only while discs are open: a quiet server isn't woken every minute to find nothing.
    sweeping: Mutex<bool>,
}

impl Discs {
    /// No discs open.
    pub fn new(limits: Limits) -> Self {
        Self {
            limits,
            all: Mutex::new(HashMap::new()),
            sweeping: Mutex::new(false),
        }
    }

    /// The limits.
    pub fn limits(&self) -> Limits {
        self.limits
    }

    /// How many are open.
    pub fn count(&self) -> usize {
        self.all.lock().map(|a| a.len()).unwrap_or(0)
    }

    /// An open disc, marked as used now.
    pub fn get(&self, id: &str) -> Option<Arc<Entry>> {
        let e = self.all.lock().ok()?.get(id).cloned();
        if let Some(e) = &e {
            e.touch();
        }
        e
    }

    fn list(&self) -> Vec<Arc<Entry>> {
        self.all
            .lock()
            .map(|a| a.values().cloned().collect())
            .unwrap_or_default()
    }

    /// Opens a disc for an account and starts it, closing another first when a limit says so.
    pub async fn open(
        self: &Arc<Self>,
        owner: Option<String>,
        item: &str,
        fs: Box<dyn DiscFs>,
        prefs: Prefs,
        start: Start,
        opener: Opener,
    ) -> Result<(String, Presentation, Info), Problem> {
        if let Some(e) = who_makes_way(&self.list(), owner.as_deref(), &self.limits) {
            self.close(&e.id).await;
        }
        let p2 = prefs.clone();
        let opened = tokio::task::spawn_blocking(move || -> Result<_, Problem> {
            let mut s = opener(fs, false, p2).map_err(refusal)?;
            let p = s.start(&start);
            let info = s.info();
            Ok((s, p, info))
        })
        .await
        .map_err(|j| failed(format!("the engine stopped: {j}")))??;
        let (session, p, info) = opened;
        let id = random_id();
        let e = Arc::new(Entry {
            id: id.clone(),
            owner,
            item: item.to_string(),
            prefs,
            session: Mutex::new(Some(session)),
            used: Mutex::new(Instant::now()),
            stream: Mutex::new(None),
            music: Mutex::new(None),
        });
        if let Ok(mut all) = self.all.lock() {
            all.insert(id.clone(), e);
        }
        self.sweep_soon();
        Ok((id, p, info))
    }

    /// Closes a disc. Waits for a call in progress: its reads must not hit closed files.
    pub async fn close(&self, id: &str) {
        let e = self.all.lock().ok().and_then(|mut a| a.remove(id));
        if let Some(e) = e {
            let _ = tokio::task::spawn_blocking(move || {
                if let Ok(mut s) = e.session.lock()
                    && let Some(mut s) = s.take()
                {
                    let _ = s.close();
                }
            })
            .await;
        }
    }

    /// Starts the sweep if it isn't running.
    fn sweep_soon(self: &Arc<Self>) {
        let Ok(mut on) = self.sweeping.lock() else {
            return;
        };
        if *on {
            return;
        }
        *on = true;
        let me = self.clone();
        tokio::spawn(async move { me.sweep().await });
    }

    async fn sweep(self: Arc<Self>) {
        loop {
            tokio::time::sleep(self.limits.sweep_every).await;
            for e in self.list() {
                if e.used().elapsed() > self.limits.idle {
                    self.close(&e.id).await;
                }
            }
            let Ok(mut on) = self.sweeping.lock() else {
                return;
            };
            if self.count() == 0 {
                *on = false;
                return;
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn sweeping(&self) -> bool {
        self.sweeping.lock().map(|s| *s).unwrap_or(false)
    }

    #[cfg(test)]
    pub(crate) fn insert(&self, e: Arc<Entry>) {
        self.all.lock().unwrap().insert(e.id.clone(), e);
    }

    #[cfg(test)]
    pub(crate) fn start_sweep(self: &Arc<Self>) {
        self.sweep_soon();
    }
}

/// A refused disc answers in the viewer's words; a protected one is a 403.
pub(crate) fn refusal(e: witty_disc_session::BoxError) -> Problem {
    let words = witty_disc_session::plain_reason(&*e);
    if witty_disc_session::is_protected(&*e) {
        Problem::new(403, "DISC403", "This disc is copy-protected", words)
    } else {
        Problem::new(422, "DISC422", "This disc can't be played", words)
    }
}

/// The disc to close so `owner` can open another, if any: their own oldest when they are at their limit,
/// otherwise the oldest of all when the server is full. Discs with no owner belong to no account.
pub(crate) fn who_makes_way(
    all: &[Arc<Entry>],
    owner: Option<&str>,
    l: &Limits,
) -> Option<Arc<Entry>> {
    let oldest = all.iter().min_by_key(|e| e.used()).cloned();
    let mine: Vec<_> = all
        .iter()
        .filter(|e| owner.is_some() && e.owner.as_deref() == owner)
        .collect();
    if mine.len() >= l.per_account {
        return mine.into_iter().min_by_key(|e| e.used()).cloned();
    }
    if all.len() >= l.max {
        return oldest;
    }
    None
}

fn random_id() -> String {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).expect("the system's random numbers");
    b.iter().map(|x| format!("{x:02x}")).collect()
}
