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
    // Cut inside a frame: that's an error, not an end.
    assert!(read_frame(&mut &s[..10]).is_err());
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
}
