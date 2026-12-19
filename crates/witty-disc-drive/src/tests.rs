// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

use super::*;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::thread;

/// One end of a pair: each frame goes through as encoded bytes, as one socket message.
struct Chan(Sender<Vec<u8>>, Receiver<Vec<u8>>);

impl Transport for Chan {
    fn send(&mut self, f: &Frame) -> Result<(), witty_disc_wire::Error> {
        let _ = self.0.send(f.encode()?);
        Ok(())
    }
    fn recv(&mut self) -> Result<Option<Frame>, witty_disc_wire::Error> {
        match self.1.recv() {
            Ok(b) => Frame::decode(&b).map(Some),
            Err(_) => Ok(None),
        }
    }
}

fn pair() -> (Chan, Chan) {
    let (a, b) = (channel(), channel());
    (Chan(a.0, b.1), Chan(b.0, a.1))
}

/// A drive with a two-track disc of 1000 sectors; sector 500 never reads the same twice.
#[derive(Default)]
struct Fake {
    open: bool,
    data: bool,
    closed: usize,
    ejected: Vec<String>,
}

fn toc() -> Toc {
    Toc {
        tracks: vec![
            Track {
                number: 1,
                start: 0,
                end: 600,
                audio: true,
                isrc: "XXA000000001".into(),
                ..Track::default()
            },
            Track {
                number: 2,
                start: 600,
                end: 1000,
                audio: true,
                pre_emphasis: true,
                ..Track::default()
            },
        ],
        lead_out: 1000,
        text: vec![Text {
            track: 0,
            field: "title".into(),
            value: "Made Up".into(),
        }],
        mcn: String::new(),
    }
}

impl Backend for Fake {
    fn list(&mut self) -> Result<Vec<Drive>, DriveError> {
        Ok(vec![Drive {
            path: "/dev/sr0".into(),
            name: "Some Drive".into(),
            media: true,
            audio: true,
            ..Drive::default()
        }])
    }
    fn open(&mut self, path: &str) -> Result<Toc, DriveError> {
        if path != "/dev/sr0" {
            return Err(DriveError::refused(
                codes::NO_DRIVE,
                "There's no such drive.",
            ));
        }
        self.open = true;
        Ok(toc())
    }
    fn read(&mut self, from: i64, count: u32, verify: bool) -> Result<Sectors, DriveError> {
        if !self.open {
            return Err(DriveError::refused(codes::NOT_OPEN, "No disc is open."));
        }
        let mut s = Sectors::default();
        for lba in from..from + i64::from(count) {
            let b = if (0..1000).contains(&lba) {
                (lba % 251) as u8
            } else {
                0
            };
            s.bytes.extend(std::iter::repeat_n(b, SECTOR_BYTES));
            s.flags.push(if verify && lba == 500 {
                flags::UNSURE
            } else {
                0
            });
        }
        if !verify {
            s.flags.clear();
        }
        Ok(s)
    }
    fn protection(&mut self, _: &str) -> Result<i32, DriveError> {
        Ok(PROTECTION_UNKNOWN)
    }
    fn size(&mut self, _: &str) -> Result<u64, DriveError> {
        self.data = true;
        Ok(4 << 20)
    }
    fn read_data(&mut self, offset: u64, length: u32) -> Result<Vec<u8>, DriveError> {
        if !self.data {
            return Err(DriveError::refused(codes::NOT_OPEN, "No disc is open."));
        }
        Ok((offset..offset + u64::from(length))
            .map(|i| (i % 7) as u8)
            .collect())
    }
    fn eject(&mut self, path: &str) -> Result<(), DriveError> {
        self.ejected.push(path.into());
        Ok(())
    }
    fn close(&mut self) {
        self.open = false;
        self.closed += 1;
    }
}

fn with_helper(test: impl FnOnce(&mut Client<Chan>)) -> Fake {
    let (mut a, b) = pair();
    let helper = thread::spawn(move || {
        let mut fake = Fake::default();
        serve(&mut a, &mut fake).unwrap();
        fake
    });
    let mut c = Client::new(b);
    test(&mut c);
    drop(c);
    helper.join().unwrap()
}

#[test]
fn a_disc_in_a_drive_is_listed_opened_and_read() {
    let fake = with_helper(|c| {
        assert_eq!(c.list().unwrap()[0].path, "/dev/sr0");
        assert_eq!(c.open("/dev/sr0").unwrap(), toc());
        let s = c.read(498, 4, true).unwrap();
        assert_eq!(s.bytes.len(), 4 * SECTOR_BYTES);
        assert_eq!(s.bytes[2 * SECTOR_BYTES], (500 % 251) as u8);
        assert_eq!(
            s.flags,
            [0, 0, flags::UNSURE, 0],
            "the flags come after the sectors"
        );
        let plain = c.read(998, 4, false).unwrap();
        assert_eq!(plain.flags, [0; 4]);
        assert_eq!(
            &plain.bytes[2 * SECTOR_BYTES..],
            &[0; 2 * SECTOR_BYTES][..],
            "past the end is silence"
        );
        let most = c.read(0, MAX_READ, true).unwrap();
        assert_eq!(
            most.bytes.len(),
            MAX_READ as usize * SECTOR_BYTES,
            "the biggest read fits in a frame"
        );
        c.close().unwrap();
    });
    assert_eq!(
        fake.closed, 2,
        "closed when asked, and when the program goes"
    );
}

#[test]
fn a_refusal_reaches_the_program_with_its_code() {
    with_helper(|c| {
        let e = c.read(0, 1, false).unwrap_err();
        assert_eq!(e.code(), Some(codes::NOT_OPEN));
        assert_eq!(e.to_string(), "No disc is open.");
        assert_eq!(
            c.open("/dev/sr9").unwrap_err().code(),
            Some(codes::NO_DRIVE)
        );
        c.open("/dev/sr0").unwrap();
        assert_eq!(
            c.read(0, MAX_READ + 1, false).unwrap_err().code(),
            Some(codes::BAD_REQUEST)
        );
        assert_eq!(
            c.read_data(0, MAX_DATA + 1).unwrap_err().code(),
            Some(codes::BAD_REQUEST)
        );
    });
}

#[test]
fn data_discs_protection_and_the_tray() {
    let fake = with_helper(|c| {
        assert_eq!(c.protection("/dev/sr0").unwrap(), PROTECTION_UNKNOWN);
        assert_eq!(c.size("/dev/sr0").unwrap(), 4 << 20);
        assert_eq!(c.read_data(10, 3).unwrap(), [3, 4, 5]);
        assert_eq!(c.read_data(0, MAX_DATA).unwrap().len(), MAX_DATA as usize);
        c.eject("/dev/sr0").unwrap();
    });
    assert_eq!(fake.ejected, ["/dev/sr0"]);
}

#[test]
fn an_unknown_request_and_a_helper_that_ends() {
    let (mut a, b) = pair();
    let helper = thread::spawn(move || {
        // Answers one request, then ends.
        let req = a.recv().unwrap().unwrap();
        let id = req.header.id;
        let f = answer(&mut Fake::default(), &Header::request(id, "spin"))
            .unwrap_or_else(|e| Frame::new(Header::refusal(id, &e.code, e.detail)));
        // A notification first, which the program keeps rather than takes for the answer.
        a.send(&Frame::new(Header::answer(0).with("disc", "out")))
            .unwrap();
        a.send(&f).unwrap();
    });
    let mut c = Client::new(b);
    assert_eq!(c.list().unwrap_err().code(), Some(codes::UNSUPPORTED));
    let notes = c.take_notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(
        notes[0].header.get::<String>("disc").as_deref(),
        Some("out")
    );
    helper.join().unwrap();
    assert!(matches!(c.list(), Err(DriveError::Gone)));
}

#[test]
fn the_same_over_a_byte_stream() {
    // A request and its answer as they'd go through a child's stdin and stdout.
    let mut to_helper = Vec::new();
    let mut c = Client::new(Stream::new(&[][..], &mut to_helper));
    assert!(
        matches!(c.list(), Err(DriveError::Gone)),
        "nothing answered"
    );
    drop(c);
    let mut answers = Vec::new();
    serve(
        &mut Stream::new(&to_helper[..], &mut answers),
        &mut Fake::default(),
    )
    .unwrap();
    let mut c = Client::new(Stream::new(&answers[..], std::io::sink()));
    assert_eq!(c.list().unwrap()[0].name, "Some Drive");
}
