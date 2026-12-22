// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! A module's answer to `extends.diagnose`: the administrator picked a folder or a file, and the host made a
//! task for it on its Tasks page.
//!
//! [`diagnose`] waits for the check's turn, runs it on a blocking thread, tells the task how far it is, and
//! turns the report into the host's. When the task is cancelled the runtime drops the call, and the check
//! stops at its next read.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use witty::{
    Cx, Problem,
    host::{DiagnoseCheck, DiagnoseCheckStatus, DiagnoseReport},
    module::DiagnoseRequest,
};

use crate::{
    Collector, DiscKind, Engine, Finding, Line, LineError, PathOptions, PathReport, Severity,
    check_path,
};

/// How often the task is told what is new.
const TELL: Duration = Duration::from_secs(1);
/// How often it is told even when nothing is. The host fails a diagnose that is quiet for a minute.
const ALIVE: Duration = Duration::from_secs(20);
/// The most checks a report may have.
const MOST_CHECKS: usize = 500;
/// The longest title, detail and id of a check.
const TITLE: usize = 120;
const DETAIL: usize = 1000;
const ID: usize = 64;

/// What a module looks for, and its own check of it.
pub struct Diagnose {
    /// The kind of disc the module looks at.
    pub want: DiscKind,
    /// Read everything, to find what is damaged.
    pub damage: bool,
    /// The module's own check of a video disc.
    pub engine: Option<Engine<'static>>,
    /// The module's problem for a check that can't have its turn.
    pub no_turn: fn(LineError) -> Problem,
}

/// Whether an administrator turned an option on; `or` when the request doesn't say.
pub fn chosen(req: &DiagnoseRequest, name: &str, or: bool) -> bool {
    req.options
        .get(name)
        .and_then(|v| v.as_bool())
        .unwrap_or(or)
}

/// Stops the check when the call is dropped.
struct StopOnDrop(Arc<Collector>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.stop();
    }
}

/// Answers a diagnose.
pub async fn diagnose(
    cx: &Cx,
    line: &'static Line,
    req: &DiagnoseRequest,
    d: Diagnose,
) -> Result<DiagnoseReport, Problem> {
    let turn = {
        let turn = line.turn();
        tokio::pin!(turn);
        loop {
            tokio::select! {
                t = &mut turn => break t.map_err(d.no_turn)?,
                () = tokio::time::sleep(ALIVE) => {
                    let _ = cx.task_progress(&req.task, 0.0, "Waiting for another check to finish").await;
                }
            }
        }
    };
    let job = Arc::new(Collector::default());
    let _stop = StopOnDrop(job.clone());
    let path = PathBuf::from(&req.path);
    let theirs = job.clone();
    let mut check = tokio::task::spawn_blocking(move || {
        // Held until the check has really ended, also when nobody waits for it any more.
        let _turn = turn;
        let o = PathOptions {
            damage: d.damage,
            want: Some(d.want),
            engine: d.engine,
        };
        check_path(&theirs, line, &path, o)
    });
    let mut told = (String::new(), -1i64);
    let mut last = tokio::time::Instant::now();
    loop {
        tokio::select! {
            done = &mut check => {
                let r = done.map_err(|e| Problem::new(500, "WM3004", "The module failed", format!("the check stopped: {e}")))?;
                return Ok(report(&r));
            }
            () = tokio::time::sleep(TELL) => {
                let now = (job.phase(), (job.fraction() * 1000.0) as i64);
                if now != told || last.elapsed() >= ALIVE {
                    // Progress that can't be told doesn't stop the check.
                    let _ = cx.task_progress(&req.task, job.fraction(), &now.0).await;
                    told = now;
                    last = tokio::time::Instant::now();
                }
            }
        }
    }
}

/// A report as the host takes it.
pub fn report(r: &PathReport) -> DiagnoseReport {
    let mut ids: HashMap<String, usize> = HashMap::new();
    let mut checks: Vec<DiagnoseCheck> = r
        .findings
        .iter()
        .map(|f| DiagnoseCheck {
            id: unique(&mut ids, id(&f.title)),
            title: clipped(
                if f.title.is_empty() {
                    "The disc"
                } else {
                    &f.title
                },
                TITLE,
            ),
            status: match f.severity {
                Severity::Ok => DiagnoseCheckStatus::Ok,
                Severity::Info => DiagnoseCheckStatus::Info,
                Severity::Warn => DiagnoseCheckStatus::Warn,
                Severity::Problem => DiagnoseCheckStatus::Fail,
            },
            detail: Some(detail(f)).filter(|d| !d.is_empty()),
        })
        .collect();
    if checks.len() > MOST_CHECKS {
        let more = checks.len() - (MOST_CHECKS - 1);
        checks.truncate(MOST_CHECKS - 1);
        checks.push(DiagnoseCheck {
            id: unique(&mut ids, "more".into()),
            title: format!("{more} more were found"),
            status: DiagnoseCheckStatus::Info,
            detail: None,
        });
    }
    DiagnoseReport {
        summary: r.summary.clone(),
        checks,
    }
}

/// A check's id from its title without the numbers in it, so the same finding has the same id each time.
fn id(title: &str) -> String {
    let mut out = String::new();
    for c in title.chars() {
        if c.is_ascii_alphabetic() {
            out.push(c.to_ascii_lowercase());
        } else if c != '\'' && !c.is_ascii_digit() && !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    // Room for a number behind it.
    out.truncate(ID - 4);
    let out = out.trim_end_matches('-');
    if out.is_empty() { "check" } else { out }.to_string()
}

fn unique(ids: &mut HashMap<String, usize>, id: String) -> String {
    let n = ids.entry(id.clone()).or_default();
    *n += 1;
    if *n == 1 { id } else { format!("{id}.{n}") }
}

/// What it is, what to do, and as many of the lines under it as fit.
fn detail(f: &Finding) -> String {
    let mut out = [f.what.as_str(), f.fix.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut len = out.chars().count();
    // Room for the line that says how many are left out.
    let room = DETAIL - 40;
    let mut left = f.more;
    for (i, d) in f.details.iter().enumerate() {
        let n = d.chars().count() + 1;
        if len + n > room {
            left += f.details.len() - i;
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(d);
        len += n;
    }
    if left > 0 && len <= room {
        out.push_str(&format!("\nand {left} more"));
    }
    clipped(&out, DETAIL)
}

fn clipped(s: &str, most: usize) -> String {
    if s.chars().count() <= most {
        return s.to_string();
    }
    s.chars().take(most - 1).chain(['…']).collect()
}

#[cfg(test)]
mod tests;
