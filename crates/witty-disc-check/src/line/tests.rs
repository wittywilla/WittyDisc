// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! The line's tests: its order, its limit, and resting while the host is busy.

use std::future::Future;
use std::pin::{Pin, pin};
use std::task::Poll;
use std::time::{Duration, Instant};

use super::*;

/// Whether a future is still waiting, after one look.
async fn is_pending<F: Future + ?Sized>(f: Pin<&mut F>) -> bool {
    let mut f = f;
    std::future::poll_fn(|cx| Poll::Ready(f.as_mut().poll(cx).is_pending())).await
}

// One check at a time, eight more may wait, and the next is turned away; a check that gives up leaves the line.
#[tokio::test]
async fn checks_wait_in_a_short_line() {
    let line = Line::new();
    let first = line.turn().await.unwrap();
    let mut waiting: Vec<_> = (0..MAX_WAITING).map(|_| Box::pin(line.turn())).collect();
    for w in &mut waiting {
        assert!(is_pending(w.as_mut()).await);
    }
    assert_eq!(line.waiting(), MAX_WAITING);
    assert_eq!(line.turn().await.err(), Some(LineError::Full));
    waiting.pop();
    assert_eq!(
        line.waiting(),
        MAX_WAITING - 1,
        "a check that gave up left the line"
    );
    let mut next = pin!(line.turn());
    assert!(is_pending(next.as_mut()).await, "room again");
    drop(first);
    let _second = waiting.remove(0).await.unwrap();
}

#[tokio::test]
async fn checks_start_in_the_order_they_came() {
    let line = Line::new();
    let first = line.turn().await.unwrap();
    let mut a = Box::pin(line.turn());
    let mut b = Box::pin(line.turn());
    assert!(is_pending(a.as_mut()).await && is_pending(b.as_mut()).await);
    drop(first);
    let turn_a = a.await.unwrap();
    assert!(is_pending(b.as_mut()).await, "b waits while a runs");
    drop(turn_a);
    let _turn_b = b.await.unwrap();
    assert_eq!(line.waiting(), 0);
}

#[tokio::test]
async fn a_free_line_starts_a_check_at_once() {
    let line = Line::new();
    drop(line.turn().await.unwrap());
    let _again = line.turn().await.unwrap();
    assert_eq!(line.waiting(), 0);
}

#[tokio::test]
async fn a_closed_line_turns_checks_away() {
    let line = Line::new();
    let first = line.turn().await.unwrap();
    let mut waiting = Box::pin(line.turn());
    assert!(is_pending(waiting.as_mut()).await);
    line.close();
    assert_eq!(waiting.await.err(), Some(LineError::Closed));
    drop(first);
    assert_eq!(line.turn().await.err(), Some(LineError::Closed));
}

#[tokio::test]
async fn waiting_checks_still_start_while_the_host_is_busy() {
    let line = Line::new();
    line.set_busy(true);
    let first = line.turn().await.unwrap();
    let mut next = Box::pin(line.turn());
    assert!(is_pending(next.as_mut()).await);
    drop(first);
    let _second = next.await.unwrap();
}

#[test]
fn a_free_host_means_no_rest() {
    let line = Line::new();
    assert!(!line.is_busy());
    assert_eq!(line.rest_for(Duration::from_secs(2)), Duration::ZERO);
    let began = Instant::now();
    line.rest(Duration::from_secs(2));
    assert!(began.elapsed() < Duration::from_millis(500));
}

#[test]
fn a_busy_host_makes_reads_rest_as_long_as_they_took() {
    let line = Line::new();
    line.set_busy(true);
    assert_eq!(
        line.rest_for(Duration::from_millis(30)),
        Duration::from_millis(30)
    );
    let began = Instant::now();
    line.rest(Duration::from_millis(120));
    assert!(
        began.elapsed() >= Duration::from_millis(120),
        "rested {:?}",
        began.elapsed()
    );
    line.set_busy(false);
    assert_eq!(line.rest_for(Duration::from_millis(30)), Duration::ZERO);
}

#[test]
fn a_rest_is_never_longer_than_the_cap() {
    let line = Line::new();
    line.set_busy(true);
    assert_eq!(line.rest_for(Duration::from_secs(5)), REST_CAP);
    assert_eq!(line.rest_for(Duration::from_secs(60)), REST_CAP);
    assert_eq!(REST_CAP, Duration::from_secs(5));
}

#[test]
fn a_rest_ends_when_the_host_stops_being_busy() {
    let line = std::sync::Arc::new(Line::new());
    line.set_busy(true);
    let other = line.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        other.set_busy(false);
    });
    let began = Instant::now();
    line.rest(Duration::from_secs(5));
    t.join().unwrap();
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "rested {:?}",
        began.elapsed()
    );
}
