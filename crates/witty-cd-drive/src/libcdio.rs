// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Drives on Linux and macOS, through libcdio and libcdio-paranoia (GPL-3.0-or-later), by way of
//! the shim in `wcd.c`. libcdio also opens a CD image (`.cue`, `.toc`, `.nrg`) as if it were a
//! drive, which is how this is tested with no drive at hand.

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use witty_disc_drive::{
    Backend, Drive, DriveError, PROTECTION_UNKNOWN, SECTOR_BYTES, Sectors, Text, Toc, Track, codes,
};

unsafe extern "C" {
    fn wcd_quiet();
    fn wcd_devices() -> *mut *mut c_char;
    fn wcd_free_list(l: *mut *mut c_char);
    fn wcd_open(path: *const c_char) -> *mut c_void;
    fn wcd_close(p: *mut c_void);
    fn wcd_hwinfo(p: *mut c_void, vendor: *mut c_char, model: *mut c_char) -> c_int;
    fn wcd_disc(p: *mut c_void) -> c_int;
    fn wcd_toc(
        p: *mut c_void,
        first: *mut c_int,
        last: *mut c_int,
        start: *mut i32,
        kind: *mut u8,
    ) -> c_int;
    fn wcd_text(p: *mut c_void, field: c_int, track: c_int) -> *const c_char;
    fn wcd_read_audio(p: *mut c_void, lsn: i32, count: u32, buf: *mut u8) -> c_int;
    fn wcd_paranoia(p: *mut c_void) -> *mut c_void;
    fn wcd_paranoia_free(w: *mut c_void);
    fn wcd_paranoia_read(
        w: *mut c_void,
        lsn: i32,
        count: u32,
        buf: *mut u8,
        flags: *mut u8,
        retries: c_int,
    ) -> c_int;
    fn wcd_protection(p: *mut c_void) -> c_int;
    fn wcd_data_sectors(p: *mut c_void) -> i64;
    fn wcd_read_data(p: *mut c_void, lsn: i32, count: u32, buf: *mut u8) -> c_int;
    fn wcd_eject(path: *const c_char) -> c_int;
}

/// What `wcd_disc` says is in a drive.
const DISC_NONE: c_int = 0;
const DISC_AUDIO: c_int = 1;
const DISC_MIXED: c_int = 2;
const DISC_DATA: c_int = 3;

/// The sectors between an audio session and a data session after it (lead-out, lead-in and
/// pregap), which belong to no track.
const SESSION_GAP: i64 = 11400;
/// Sectors in one plain read.
const CHUNK: u32 = 25;
/// Paranoia's tries at a sector before it gives up and reports it skipped.
const RETRIES: c_int = 20;
/// Bytes in a data sector.
const DATA_SECTOR: u64 = 2048;

/// A drive (or image) libcdio has open.
struct Handle(*mut c_void);

impl Handle {
    fn open(path: &str) -> Result<Handle, DriveError> {
        let c = CString::new(path)
            .map_err(|_| DriveError::refused(codes::BAD_REQUEST, "That isn't a drive's name."))?;
        // SAFETY: c is a NUL-terminated string that outlives the call; a null answer is handled.
        let p = unsafe { wcd_open(c.as_ptr()) };
        if p.is_null() {
            return Err(DriveError::refused(
                codes::NO_DRIVE,
                format!("There's no CD drive at {path}."),
            ));
        }
        Ok(Handle(p))
    }

    fn disc(&self) -> c_int {
        // SAFETY: self.0 is an open CdIo_t.
        unsafe { wcd_disc(self.0) }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: self.0 is an open CdIo_t, closed once here.
        unsafe { wcd_close(self.0) }
    }
}

/// Paranoia's state for one open disc.
struct Paranoia(*mut c_void);

impl Drop for Paranoia {
    fn drop(&mut self) {
        // SAFETY: self.0 came from wcd_paranoia and is freed once here, before its Handle.
        unsafe { wcd_paranoia_free(self.0) }
    }
}

/// An audio CD that is open.
struct Disc {
    // Declared first so it is dropped before the handle it reads through.
    paranoia: Option<Paranoia>,
    h: Handle,
    lead_out: i64,
}

/// libcdio's backend.
pub struct Libcdio {
    disc: Option<Disc>,
    data: Option<Handle>,
}

impl Libcdio {
    /// A backend with nothing open; libcdio's own messages kept to errors, on stderr.
    pub fn new() -> Libcdio {
        // SAFETY: sets libcdio's log level, before any other call.
        unsafe { wcd_quiet() };
        Libcdio {
            disc: None,
            data: None,
        }
    }
}

fn gone(h: &Handle) -> DriveError {
    if h.disc() == DISC_NONE {
        DriveError::refused(codes::NO_DISC, "The disc was taken out of the drive.")
    } else {
        DriveError::refused(codes::NO_READ, "The drive couldn't read the disc.")
    }
}

/// The drive's maker and model, as one name.
fn name(h: &Handle, path: &str) -> String {
    let (mut vendor, mut model) = ([0 as c_char; 17], [0 as c_char; 17]);
    // SAFETY: both buffers hold 16 bytes and a NUL; the shim writes at most 16 to each.
    if unsafe { wcd_hwinfo(h.0, vendor.as_mut_ptr(), model.as_mut_ptr()) } == 0 {
        return format!("CD drive {path}");
    }
    // SAFETY: both buffers end in a NUL the shim never overwrote.
    let s = |b: &[c_char; 17]| {
        unsafe { CStr::from_ptr(b.as_ptr()) }
            .to_string_lossy()
            .trim()
            .to_string()
    };
    let n = format!("{} {}", s(&vendor), s(&model));
    if n.trim().is_empty() {
        format!("CD drive {path}")
    } else {
        n.trim().to_string()
    }
}

/// A data disc's volume name, from its primary volume descriptor (sector 16).
fn label(h: &Handle) -> String {
    let mut b = vec![0u8; DATA_SECTOR as usize];
    // SAFETY: b holds one data sector.
    if unsafe { wcd_read_data(h.0, 16, 1, b.as_mut_ptr()) } != 0 || &b[1..6] != b"CD001" {
        return String::new();
    }
    String::from_utf8_lossy(&b[40..72]).trim().to_string()
}

fn text(h: &Handle, last: u8) -> Vec<Text> {
    const FIELDS: [&str; 6] = [
        "title",
        "performer",
        "songwriter",
        "composer",
        "arranger",
        "message",
    ];
    let mut out = Vec::new();
    for track in 0..=last {
        for (i, field) in FIELDS.iter().enumerate() {
            // SAFETY: the shim returns a string libcdio keeps for as long as the handle is open, or null.
            let v = unsafe { wcd_text(h.0, i as c_int, c_int::from(track)) };
            if v.is_null() {
                continue;
            }
            // SAFETY: v is a NUL-terminated string, read before the handle changes.
            let value = unsafe { CStr::from_ptr(v) }.to_string_lossy().into_owned();
            if !value.is_empty() {
                out.push(Text {
                    track,
                    field: (*field).into(),
                    value,
                });
            }
        }
    }
    out
}

/// A TOC from the shim's start sectors (lead-out in `start[0]`) and kinds.
pub(crate) fn toc(first: u8, last: u8, start: &[i32; 100], kind: &[u8; 100]) -> Toc {
    let lead_out = i64::from(start[0]);
    let mut tracks = Vec::new();
    for n in first..=last {
        let i = usize::from(n);
        let audio = kind[i] & 1 != 0;
        let next_data = n < last && kind[i + 1] & 1 == 0;
        let mut end = if n < last {
            i64::from(start[i + 1])
        } else {
            lead_out
        };
        if audio && next_data {
            end = (end - SESSION_GAP).max(i64::from(start[i]));
        }
        tracks.push(Track {
            number: n,
            start: i64::from(start[i]),
            end,
            audio,
            pre_emphasis: kind[i] & 2 != 0,
            isrc: String::new(),
        });
    }
    Toc {
        tracks,
        lead_out,
        text: Vec::new(),
        mcn: String::new(),
    }
}

impl Backend for Libcdio {
    fn list(&mut self) -> Result<Vec<Drive>, DriveError> {
        let mut paths: Vec<String> = Vec::new();
        // SAFETY: the list is NULL-terminated, read before it is freed, and freed once.
        unsafe {
            let l = wcd_devices();
            if l.is_null() {
                return Ok(Vec::new());
            }
            let mut i = 0;
            while !(*l.add(i)).is_null() {
                paths.push(CStr::from_ptr(*l.add(i)).to_string_lossy().into_owned());
                i += 1;
            }
            wcd_free_list(l);
        }
        Ok(paths
            .into_iter()
            .map(|path| match Handle::open(&path) {
                Ok(h) => {
                    let disc = h.disc();
                    Drive {
                        name: name(&h, &path),
                        label: if disc == DISC_DATA {
                            label(&h)
                        } else {
                            String::new()
                        },
                        media: disc != DISC_NONE,
                        audio: disc == DISC_AUDIO || disc == DISC_MIXED,
                        path,
                    }
                }
                Err(_) => Drive {
                    name: format!("CD drive {path}"),
                    path,
                    ..Drive::default()
                },
            })
            .collect())
    }

    fn open(&mut self, path: &str) -> Result<Toc, DriveError> {
        self.close();
        let h = Handle::open(path)?;
        let (mut first, mut last, mut start, mut kind) = (0, 0, [0i32; 100], [0u8; 100]);
        // SAFETY: start and kind hold 100 entries, and the shim writes only tracks 1–99 and 0.
        if unsafe {
            wcd_toc(
                h.0,
                &mut first,
                &mut last,
                start.as_mut_ptr(),
                kind.as_mut_ptr(),
            )
        } == 0
        {
            return Err(DriveError::refused(
                codes::NO_DISC,
                "There's no disc in the drive.",
            ));
        }
        let (first, last) = (
            u8::try_from(first.clamp(1, 99)).unwrap_or(1),
            u8::try_from(last.clamp(1, 99)).unwrap_or(1),
        );
        let mut t = toc(first, last, &start, &kind);
        if !t.tracks.iter().any(|t| t.audio) {
            return Err(DriveError::refused(
                codes::NOT_AUDIO,
                "The disc in the drive isn't an audio CD.",
            ));
        }
        t.text = text(&h, last);
        self.disc = Some(Disc {
            paranoia: None,
            lead_out: t.lead_out,
            h,
        });
        Ok(t)
    }

    fn read(&mut self, from: i64, count: u32, verify: bool) -> Result<Sectors, DriveError> {
        let d = self
            .disc
            .as_mut()
            .ok_or_else(|| DriveError::refused(codes::NOT_OPEN, "No disc is open."))?;
        let mut s = Sectors {
            bytes: vec![0; count as usize * SECTOR_BYTES],
            flags: if verify {
                vec![0; count as usize]
            } else {
                Vec::new()
            },
        };
        // The sectors on the disc; the rest are silence.
        let (lo, hi) = (from.max(0), (from + i64::from(count)).min(d.lead_out));
        if lo >= hi {
            return Ok(s);
        }
        let skip = (lo - from) as usize;
        let n = (hi - lo) as u32;
        let buf = &mut s.bytes[skip * SECTOR_BYTES..(skip + n as usize) * SECTOR_BYTES];
        if verify {
            if d.paranoia.is_none() {
                // SAFETY: d.h is open; a null answer is handled.
                let w = unsafe { wcd_paranoia(d.h.0) };
                if w.is_null() {
                    return Err(DriveError::refused(
                        codes::NO_READ,
                        "The drive can't be read sector by sector.",
                    ));
                }
                d.paranoia = Some(Paranoia(w));
            }
            let w = d.paranoia.as_ref().map_or(std::ptr::null_mut(), |p| p.0);
            let flags = &mut s.flags[skip..skip + n as usize];
            // SAFETY: buf holds n sectors and flags n bytes; w reads through d.h, which is open.
            if unsafe {
                wcd_paranoia_read(
                    w,
                    lo as i32,
                    n,
                    buf.as_mut_ptr(),
                    flags.as_mut_ptr(),
                    RETRIES,
                )
            } != 0
            {
                return Err(gone(&d.h));
            }
        } else {
            for (i, chunk) in buf.chunks_mut(CHUNK as usize * SECTOR_BYTES).enumerate() {
                let k = (chunk.len() / SECTOR_BYTES) as u32;
                // SAFETY: chunk holds k sectors.
                if unsafe {
                    wcd_read_audio(
                        d.h.0,
                        lo as i32 + (i as u32 * CHUNK) as i32,
                        k,
                        chunk.as_mut_ptr(),
                    )
                } != 0
                {
                    return Err(gone(&d.h));
                }
            }
        }
        Ok(s)
    }

    fn protection(&mut self, path: &str) -> Result<i32, DriveError> {
        let h = Handle::open(path)?;
        if h.disc() == DISC_NONE {
            return Ok(PROTECTION_UNKNOWN);
        }
        // SAFETY: h is open.
        Ok(unsafe { wcd_protection(h.0) })
    }

    fn size(&mut self, path: &str) -> Result<u64, DriveError> {
        self.data = None;
        let h = Handle::open(path)?;
        // SAFETY: h is open.
        let n = unsafe { wcd_data_sectors(h.0) };
        if n <= 0 {
            return Err(gone(&h));
        }
        self.data = Some(h);
        Ok(n as u64 * DATA_SECTOR)
    }

    fn read_data(&mut self, offset: u64, length: u32) -> Result<Vec<u8>, DriveError> {
        let h = self
            .data
            .as_ref()
            .ok_or_else(|| DriveError::refused(codes::NOT_OPEN, "No disc is open."))?;
        let first = offset / DATA_SECTOR;
        let end = (offset + u64::from(length)).div_ceil(DATA_SECTOR);
        let mut b = vec![0u8; ((end - first) * DATA_SECTOR) as usize];
        for (i, chunk) in b.chunks_mut(32 * DATA_SECTOR as usize).enumerate() {
            let k = (chunk.len() as u64 / DATA_SECTOR) as u32;
            let lsn = i32::try_from(first + i as u64 * 32).map_err(|_| {
                DriveError::refused(codes::BAD_REQUEST, "That is past the end of any disc.")
            })?;
            // SAFETY: chunk holds k data sectors.
            if unsafe { wcd_read_data(h.0, lsn, k, chunk.as_mut_ptr()) } != 0 {
                return Err(gone(h));
            }
        }
        let at = (offset - first * DATA_SECTOR) as usize;
        Ok(b[at..at + length as usize].to_vec())
    }

    fn eject(&mut self, path: &str) -> Result<(), DriveError> {
        self.close();
        let c = CString::new(path)
            .map_err(|_| DriveError::refused(codes::BAD_REQUEST, "That isn't a drive's name."))?;
        // SAFETY: c is a NUL-terminated string that outlives the call.
        if unsafe { wcd_eject(c.as_ptr()) } != 0 {
            return Err(DriveError::refused(
                codes::NO_DRIVE,
                format!("The drive at {path} wouldn't open."),
            ));
        }
        Ok(())
    }

    fn close(&mut self) {
        self.disc = None;
        self.data = None;
    }
}
