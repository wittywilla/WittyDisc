// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

use super::*;

fn sectors() -> Frame {
    Frame {
        header: Header::answer(7).with("from", 150).with("count", 2),
        payload: (0..4704).map(|i| (i % 251) as u8).collect(),
    }
}

#[test]
fn a_frame_is_a_header_line_and_its_bytes() {
    let f = sectors();
    let b = f.encode().unwrap();
    let line = b.iter().position(|&c| c == b'\n').unwrap();
    let head: Value = serde_json::from_slice(&b[..line]).unwrap();
    assert_eq!(
        head,
        serde_json::json!({"v": 1, "id": 7, "from": 150, "count": 2}),
        "an answer has no op"
    );
    assert_eq!(&b[line + 1..], &f.payload[..]);
    assert_eq!(Frame::decode(&b).unwrap(), f);
    assert_eq!(f.header.get::<i64>("from"), Some(150));
}

#[test]
fn a_refusal_reads_the_same_from_every_helper() {
    let f = Frame::new(Header::refusal(
        3,
        "no-disc",
        "There's no disc in the drive.",
    ));
    let b = f.encode().unwrap();
    assert!(b.starts_with(
        br#"{"v":1,"id":3,"error":{"code":"no-disc","detail":"There's no disc in the drive."}}"#
    ));
    assert_eq!(
        Frame::decode(&b).unwrap().header.error.unwrap().code,
        "no-disc"
    );
}

#[test]
fn frames_go_after_their_length_on_a_stream() {
    let mut s = Vec::new();
    let a = Frame::new(Header::request(1, "toc"));
    write_frame(&mut s, &a).unwrap();
    write_frame(&mut s, &sectors()).unwrap();
    assert_eq!(
        u32::from_le_bytes(s[..4].try_into().unwrap()) as usize,
        a.encode().unwrap().len()
    );
    let mut r = &s[..];
    assert_eq!(read_frame(&mut r).unwrap(), Some(a));
    assert_eq!(read_frame(&mut r).unwrap(), Some(sectors()));
    assert!(
        read_frame(&mut r).unwrap().is_none(),
        "the end of the stream between frames"
    );
    // Cut inside a frame, its length too: that's an error, not an end.
    assert!(read_frame(&mut &s[..10]).is_err());
    for cut in 1..4 {
        assert!(
            matches!(read_frame(&mut &s[..cut]), Err(Error::Io(_))),
            "{cut} bytes of a length"
        );
    }
}

#[test]
fn what_cant_be_a_frame_is_refused() {
    let big = Frame {
        header: Header::answer(1),
        payload: vec![0; MAX_FRAME],
    };
    assert!(matches!(big.encode(), Err(Error::TooBig(_))));
    let mut s = Vec::new();
    s.extend_from_slice(&((MAX_FRAME + 1) as u32).to_le_bytes());
    assert!(
        matches!(read_frame(&mut &s[..]), Err(Error::TooBig(_))),
        "a length past the limit is never read"
    );
    assert!(matches!(
        Frame::decode(b"{\"v\":2,\"id\":1}\n"),
        Err(Error::Version(2))
    ));
    assert!(matches!(
        Frame::decode(b"{\"id\":1}\n"),
        Err(Error::Header(_))
    ));
    assert!(matches!(
        Frame::decode(b"not json\n"),
        Err(Error::Header(_))
    ));
    assert!(
        matches!(Frame::decode(b"{\"v\":1,\"id\":1}"), Err(Error::Header(_))),
        "no line end"
    );
    assert!(
        matches!(
            Frame::decode(&[b' '; MAX_HEADER + 10]),
            Err(Error::Header(_))
        ),
        "no line end within a header's size"
    );
    // The biggest batch of sectors that fits: 440 sectors of 2352 bytes.
    let most = Frame {
        header: Header::answer(9).with("count", 440),
        payload: vec![0; 440 * 2352],
    };
    assert!(most.encode().is_ok());
}

#[cfg(feature = "tokio")]
#[tokio::test]
async fn the_same_on_a_tokio_stream() {
    let (mut a, mut b) = tokio::io::duplex(1 << 16);
    nonblocking::write_frame(&mut a, &sectors()).await.unwrap();
    drop(a);
    assert_eq!(
        nonblocking::read_frame(&mut b).await.unwrap(),
        Some(sectors())
    );
    assert!(nonblocking::read_frame(&mut b).await.unwrap().is_none());
    let (mut a, mut b) = tokio::io::duplex(16);
    tokio::io::AsyncWriteExt::write_all(&mut a, &[5, 0])
        .await
        .unwrap();
    drop(a);
    assert!(
        matches!(nonblocking::read_frame(&mut b).await, Err(Error::Io(_))),
        "two bytes of a length"
    );
}

mod link {
    use crate::link::*;
    use crate::{Frame, Header, WireError};
    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    /// Two ends of a message socket, in memory.
    #[derive(Clone, Default)]
    struct Pipe(Arc<Mutex<VecDeque<Vec<u8>>>>, Arc<Mutex<VecDeque<Vec<u8>>>>);

    impl MessageSocket for Pipe {
        fn send_message(&mut self, b: Vec<u8>) -> std::io::Result<()> {
            self.1.lock().unwrap().push_back(b);
            Ok(())
        }
        fn recv_message(&mut self) -> std::io::Result<Option<Vec<u8>>> {
            Ok(self.0.lock().unwrap().pop_front())
        }
    }

    /// Echoes `n` back doubled, says "ticked" unasked first, refuses "no".
    struct Doubler(bool);

    impl Handler for Doubler {
        fn handle(&mut self, req: &Frame, out: &mut dyn Sink) -> Result<Frame, WireError> {
            if req.header.op == "no" {
                return Err(WireError {
                    code: codes::BUSY.into(),
                    detail: "Not now.".into(),
                });
            }
            out.notify(Frame::new(
                Header::request(99, "ignored").with("ticked", true),
            ))
            .unwrap();
            let n: u64 = req.header.get("n").unwrap_or(0);
            Ok(Frame {
                header: Header::answer(12345).with("n", n * 2),
                payload: req.payload.clone(),
            })
        }
        fn close(&mut self) {
            self.0 = true;
        }
    }

    #[test]
    fn a_helper_answers_notifies_and_refuses_over_a_message_socket() {
        let mut l = Link::new(Messages(Pipe::default()));
        let (a, b) = (l.request("double").with("n", 21), l.request("no"));
        assert_eq!((a.id, b.id), (1, 2), "the program's ids count from 1");
        // The helper's inbox: a stray frame from a helper request's range (skipped), then the two.
        let inbox: VecDeque<Vec<u8>> = [
            Frame::new(Header::request(HELPER_IDS, "x")),
            Frame {
                header: a.clone(),
                payload: vec![7; 3],
            },
            Frame::new(b.clone()),
        ]
        .iter()
        .map(|f| f.encode().unwrap())
        .collect();
        let outbox = Arc::new(Mutex::new(VecDeque::new()));
        let mut d = Doubler(false);
        serve(
            &mut Messages(Pipe(Arc::new(Mutex::new(inbox)), outbox.clone())),
            &mut d,
        )
        .unwrap();
        assert!(d.0, "closed when the program went");
        assert_eq!(
            outbox.lock().unwrap().len(),
            3,
            "a note, an answer, a refusal"
        );
        // The program reads the helper's outbox.
        let mut l = Link::new(Messages(Pipe(outbox, Arc::default())));
        let got = l
            .ask(Frame {
                header: a,
                payload: vec![7; 3],
            })
            .unwrap();
        assert_eq!(
            (got.header.id, got.header.get::<u64>("n"), got.payload),
            (1, Some(42), vec![7; 3])
        );
        let e = l.ask(Frame::new(b)).unwrap_err();
        assert_eq!(
            (e.code(), e.to_string()),
            (Some(codes::BUSY), "Not now.".into())
        );
        let notes = l.take_notes();
        assert_eq!(notes.len(), 1, "the refused request sent none");
        assert_eq!(
            (
                notes[0].header.id,
                notes[0].header.op.as_str(),
                notes[0].header.get::<bool>("ticked")
            ),
            (0, "", Some(true))
        );
        assert!(matches!(
            l.ask(Frame::new(Header::request(3, "double"))),
            Err(LinkError::Gone)
        ));
    }
}
