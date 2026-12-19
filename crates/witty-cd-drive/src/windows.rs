// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

//! Optical drives on Windows, through the system's own drive letters and IOCTLs.
//!
//! All the FFI of this file is in the small helpers at its top, each call with its reason.

use std::ffi::OsStr;
use std::fs::{File, OpenOptions};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;

use windows_sys::Win32::Storage::FileSystem::{
    GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};
use windows_sys::Win32::System::Diagnostics::Debug::SetErrorMode;
use windows_sys::Win32::System::IO::DeviceIoControl;

use witty_disc_drive::{
    Backend, Drive, DriveError, PROTECTION_UNKNOWN, SECTOR_BYTES, Sectors, Text, Toc, Track, codes,
    flags,
};

const DRIVE_CDROM: u32 = 5;
const SEM_FAIL_CRITICAL_ERRORS: u32 = 0x0001;
const IOCTL_CDROM_READ_TOC: u32 = 0x0002_4000;
const IOCTL_CDROM_RAW_READ: u32 = 0x0002_403E;
const IOCTL_CDROM_READ_TOC_EX: u32 = 0x0002_4054;
const IOCTL_DISK_GET_LENGTH_INFO: u32 = 0x0007_405c;
const IOCTL_DVD_READ_STRUCTURE: u32 = 0x0033_5140;
const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
const IOCTL_STORAGE_EJECT_MEDIA: u32 = 0x002D_4808;
const FSCTL_ALLOW_EXTENDED_DASD_IO: u32 = 0x0009_0083;
/// CDDA in RAW_READ_INFO.
const TRACK_MODE_CDDA: u32 = 2;
/// What drives reliably take in one request.
const MAX_RAW_SECTORS: usize = 27;
const ERROR_ACCESS_DENIED: i32 = 5;
const ERROR_NOT_READY: i32 = 21;
const ERROR_NO_MEDIA_IN_DRIVE: i32 = 1112;
const FILE_SHARE_READ_WRITE: u32 = 3;
/// Sectors between the two ends of a table of contents and the first sector of the first track.
const LEAD_IN: i64 = 150;
/// The unreadable stretch between a disc's music and a data session after it.
const SESSION_GAP: i64 = 11400;
/// How far away to read to make the drive forget what it has cached.
const FLUSH_DISTANCE: i64 = 4500;
/// Tries of a whole chunk before reading it sector by sector.
const CHUNK_TRIES: u32 = 4;
/// Tries of one sector before giving it up as silence.
const SECTOR_TRIES: u32 = 8;
/// Extra reads of a sector that read differently, before it is called unsure.
const VERIFY_TRIES: u32 = 8;
/// Room for CD-TEXT packs.
const CDTEXT_BYTES: usize = 64 * 1024;
const DATA_SECTOR: u64 = 2048;

// ---------------------------------------------------------------------------------------------
// FFI helpers
// ---------------------------------------------------------------------------------------------

/// Stops Windows asking "there is no disk in the drive" in a dialog.
fn quietly() {
    // SAFETY: SetErrorMode takes a plain flag and has no pointers.
    unsafe {
        SetErrorMode(SEM_FAIL_CRITICAL_ERRORS);
    }
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

fn is_optical(root: &str) -> bool {
    let w = wide(root);
    // SAFETY: `w` is a NUL-terminated UTF-16 string that outlives the call.
    unsafe { GetDriveTypeW(w.as_ptr()) == DRIVE_CDROM }
}

fn logical_drives() -> u32 {
    // SAFETY: no arguments.
    unsafe { GetLogicalDrives() }
}

/// The volume label, or `None` when there is no readable media.
fn volume_label(root: &str) -> Option<String> {
    let w = wide(root);
    let mut buf = [0u16; 261];
    // SAFETY: `w` is NUL-terminated; `buf` is writable for the 261 units given; the other outputs are optional and null.
    let ok = unsafe {
        GetVolumeInformationW(
            w.as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as u32,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            0,
        )
    };
    if ok == 0 {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]))
}

/// One DeviceIoControl call. Returns the bytes the system wrote to `output`.
fn ioctl(f: &File, code: u32, input: &[u8], output: &mut [u8]) -> std::io::Result<usize> {
    let mut got = 0u32;
    let in_ptr = if input.is_empty() {
        std::ptr::null()
    } else {
        input.as_ptr().cast()
    };
    let out_ptr = if output.is_empty() {
        std::ptr::null_mut()
    } else {
        output.as_mut_ptr().cast()
    };
    // SAFETY: the handle is open for the call; each pointer is null or valid for the length given next to
    // it (slices that outlive the call); `got` is writable; there is no overlapped I/O.
    let ok = unsafe {
        DeviceIoControl(
            f.as_raw_handle(),
            code,
            in_ptr,
            input.len() as u32,
            out_ptr,
            output.len() as u32,
            &mut got,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(got as usize)
    }
}

/// Opens a drive's device for reading, shared with everyone else.
fn open_device(root: &str) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ_WRITE)
        .open(device_path(root))
}

fn device_path(root: &str) -> String {
    format!(r"\\.\{}:", root[..1].to_ascii_uppercase())
}

fn gone(e: &std::io::Error) -> bool {
    matches!(
        e.raw_os_error(),
        Some(ERROR_NOT_READY | ERROR_NO_MEDIA_IN_DRIVE)
    )
}

fn no_disc() -> DriveError {
    DriveError::refused(codes::NO_DISC, "The disc was taken out of the drive.")
}

fn no_disc_in_drive() -> DriveError {
    DriveError::refused(codes::NO_DISC, "There's no disc in the drive.")
}

/// Turns a failure to open or ask a drive into a refusal.
fn refusal(e: &std::io::Error, what: &str) -> DriveError {
    if gone(e) {
        no_disc_in_drive()
    } else if e.raw_os_error() == Some(ERROR_ACCESS_DENIED) {
        DriveError::refused(
            codes::NO_RAW_ACCESS,
            format!("Windows didn't allow reading this drive directly: {e}"),
        )
    } else {
        DriveError::refused(codes::NO_READ, format!("{what}: {e}"))
    }
}

/// The drive's maker and model, from its storage descriptor.
fn product_name(root: &str) -> Option<String> {
    let f = open_device(root).ok()?;
    // STORAGE_PROPERTY_QUERY: PropertyId 0 (StorageDeviceProperty), QueryType 0 (standard), one spare byte.
    let query = [0u8; 12];
    let mut out = vec![0u8; 1024];
    let n = ioctl(&f, IOCTL_STORAGE_QUERY_PROPERTY, &query, &mut out).ok()?;
    descriptor_name(&out[..n])
}

/// Reads the vendor and product strings out of a STORAGE_DEVICE_DESCRIPTOR.
fn descriptor_name(b: &[u8]) -> Option<String> {
    let at = |off: usize| -> String {
        let o = b
            .get(off..off + 4)
            .map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]) as usize)
            .unwrap_or(0);
        if o == 0 || o >= b.len() {
            return String::new();
        }
        let end = b[o..]
            .iter()
            .position(|&c| c == 0)
            .map_or(b.len(), |p| o + p);
        String::from_utf8_lossy(&b[o..end]).trim().to_string()
    };
    let (vendor, product) = (at(12), at(16));
    let name = format!("{vendor} {product}").trim().to_string();
    (!name.is_empty()).then_some(name)
}

// ---------------------------------------------------------------------------------------------
// Pure parts
// ---------------------------------------------------------------------------------------------

/// `D:`, `D:\`, `d:/` as `D:\`; anything else (a folder, a longer path) is not a drive.
fn drive_root(p: &str) -> Option<String> {
    let b = p.as_bytes();
    let ok = match b.len() {
        2 => b[0].is_ascii_alphabetic() && b[1] == b':',
        3 => b[0].is_ascii_alphabetic() && b[1] == b':' && (b[2] == b'\\' || b[2] == b'/'),
        _ => false,
    };
    ok.then(|| format!("{}:\\", p[..1].to_ascii_uppercase()))
}

/// Windows shows an audio CD as a folder of `.cda` tracks.
fn is_audio_cd(root: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(root) else {
        return false;
    };
    let mut any = false;
    for e in entries.flatten() {
        any = true;
        let is_cda = e
            .path()
            .extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("cda"));
        if !is_cda {
            return false;
        }
    }
    any
}

/// Why a table of contents can't be used.
#[derive(Debug, PartialEq, Eq)]
enum TocError {
    /// Not a table of contents.
    Unreadable,
    /// A table with no audio track.
    NoAudio,
}

/// Reads the table of contents a drive reports: 4 bytes of header, then 8 for each track and the lead-out.
/// The control nibble is the low one. A data track after music has the unreadable gap cut off the music.
fn parse_toc(b: &[u8]) -> Result<Toc, TocError> {
    if b.len() < 4 {
        return Err(TocError::Unreadable);
    }
    let (first, last) = (i32::from(b[2]), i32::from(b[3]));
    struct Entry {
        number: u8,
        lba: i64,
        data: bool,
        pre: bool,
    }
    let mut es: Vec<Entry> = Vec::new();
    let mut i = 4;
    while i + 8 <= b.len() && (es.len() as i32) <= last - first + 1 {
        let control = b[i + 1] & 0x0f;
        let lba = i64::from(b[i + 5]) * 60 * 75 + i64::from(b[i + 6]) * 75 + i64::from(b[i + 7])
            - LEAD_IN;
        es.push(Entry {
            number: b[i + 2],
            lba,
            data: control & 4 != 0,
            pre: control & 1 != 0,
        });
        i += 8;
    }
    if es.len() < 2 || es[es.len() - 1].number != 0xAA {
        return Err(TocError::Unreadable);
    }
    let mut tracks = Vec::new();
    for w in es.windows(2) {
        let (e, next) = (&w[0], &w[1]);
        let mut end = next.lba;
        if !e.data && next.data && next.number != 0xAA {
            end -= SESSION_GAP; // music, then a data session: the gap can't be read
        }
        if end <= e.lba {
            return Err(TocError::Unreadable);
        }
        tracks.push(Track {
            number: e.number,
            start: e.lba,
            end,
            audio: !e.data,
            pre_emphasis: e.pre,
            isrc: String::new(),
        });
    }
    if !tracks.iter().any(|t| t.audio) {
        return Err(TocError::NoAudio);
    }
    Ok(Toc {
        tracks,
        lead_out: es[es.len() - 1].lba,
        text: Vec::new(),
        mcn: String::new(),
    })
}

/// Decodes the packs of CD-TEXT (after the 4-byte header): 18 bytes each, a type, the track of the pack's
/// first character, a sequence number, a position byte, 12 text bytes and a checksum. Only the first block
/// and single-byte text (ISO 8859-1) are read.
fn decode_cdtext(packs: &[u8]) -> Vec<Text> {
    const FIELDS: [(u8, &str); 6] = [
        (0x80, "title"),
        (0x81, "performer"),
        (0x82, "songwriter"),
        (0x83, "composer"),
        (0x84, "arranger"),
        (0x85, "message"),
    ];
    let mut out = Vec::new();
    for (kind, field) in FIELDS {
        let mut start: Option<u8> = None;
        let mut stream: Vec<u8> = Vec::new();
        for p in packs.chunks_exact(18) {
            let block = (p[3] >> 4) & 7;
            if p[0] != kind || block != 0 || p[3] & 0x80 != 0 {
                continue;
            }
            if start.is_none() {
                start = Some(p[1] & 0x7f);
            }
            stream.extend_from_slice(&p[4..16]);
        }
        let Some(mut track) = start else { continue };
        let mut previous = String::new();
        let mut parts: Vec<&[u8]> = stream.split(|&c| c == 0).collect();
        // The stream ends in padding NULs, not in another string.
        if stream.last() == Some(&0) {
            parts.pop();
        }
        for s in parts {
            let text: String = s.iter().map(|&c| char::from(c)).collect();
            let value = if text == "\t" { previous.clone() } else { text };
            if !value.is_empty() {
                previous = value.clone();
                out.push(Text {
                    track,
                    field: field.to_string(),
                    value,
                });
            }
            track = track.saturating_add(1);
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// The backend
// ---------------------------------------------------------------------------------------------

struct OpenDisc {
    f: File,
    lead_out: i64,
}

struct DataDisc {
    f: File,
    size: u64,
}

/// What a read of the drive may come to.
enum Fail {
    /// The disc is gone.
    Gone,
    /// The drive wouldn't read it this time.
    Failed,
}

/// The helper's drive code for Windows.
#[derive(Default)]
pub struct Windows {
    disc: Option<OpenDisc>,
    data: Option<DataDisc>,
}

impl Windows {
    /// A backend with nothing open.
    pub fn new() -> Windows {
        quietly();
        Windows::default()
    }
}

impl OpenDisc {
    /// One raw request of `count` sectors from `lba`, into `out`.
    fn once(&self, lba: i64, count: usize, out: &mut [u8]) -> Result<(), Fail> {
        // RAW_READ_INFO: a 2048-byte offset, a sector count and a mode.
        let mut input = [0u8; 16];
        input[..8].copy_from_slice(&((lba as u64) * 2048).to_le_bytes());
        input[8..12].copy_from_slice(&(count as u32).to_le_bytes());
        input[12..16].copy_from_slice(&TRACK_MODE_CDDA.to_le_bytes());
        let want = count * SECTOR_BYTES;
        match ioctl(&self.f, IOCTL_CDROM_RAW_READ, &input, &mut out[..want]) {
            Ok(n) if n == want => Ok(()),
            Ok(_) => Err(Fail::Failed),
            Err(e) if gone(&e) => Err(Fail::Gone),
            Err(_) => Err(Fail::Failed),
        }
    }

    /// Reads one chunk with the retry policy; `Ok(false)` leaves the chunk to be read by sector.
    fn chunk(&self, lba: i64, count: usize, out: &mut [u8]) -> Result<bool, Fail> {
        for _ in 0..CHUNK_TRIES {
            match self.once(lba, count, out) {
                Ok(()) => return Ok(true),
                Err(Fail::Gone) => return Err(Fail::Gone),
                Err(Fail::Failed) => {}
            }
        }
        Ok(false)
    }

    /// One sector, tried up to `tries` times; `None` when it never read.
    fn sector(&self, lba: i64, tries: u32) -> Result<Option<Vec<u8>>, Fail> {
        let mut buf = vec![0u8; SECTOR_BYTES];
        for _ in 0..tries {
            match self.once(lba, 1, &mut buf) {
                Ok(()) => return Ok(Some(buf)),
                Err(Fail::Gone) => return Err(Fail::Gone),
                Err(Fail::Failed) => {}
            }
        }
        Ok(None)
    }

    /// Reads `count` sectors inside the disc; the second answer marks sectors that never read (silence).
    fn span(&self, lba: i64, count: usize) -> Result<(Vec<u8>, Vec<bool>), Fail> {
        let mut bytes = vec![0u8; count * SECTOR_BYTES];
        let mut bad = vec![false; count];
        let mut done = 0;
        while done < count {
            let n = (count - done).min(MAX_RAW_SECTORS);
            let out = &mut bytes[done * SECTOR_BYTES..(done + n) * SECTOR_BYTES];
            if !self.chunk(lba + done as i64, n, out)? {
                for i in 0..n {
                    let at = lba + (done + i) as i64;
                    match self.sector(at, SECTOR_TRIES)? {
                        Some(s) => {
                            out[i * SECTOR_BYTES..(i + 1) * SECTOR_BYTES].copy_from_slice(&s)
                        }
                        None => {
                            out[i * SECTOR_BYTES..(i + 1) * SECTOR_BYTES].fill(0);
                            bad[done + i] = true;
                        }
                    }
                }
            }
            done += n;
        }
        Ok((bytes, bad))
    }

    /// Makes the drive forget what it has cached, by reading one sector far from `lba`.
    fn flush_cache(&self, lba: i64) {
        let far = if lba + FLUSH_DISTANCE < self.lead_out {
            lba + FLUSH_DISTANCE
        } else {
            (lba - FLUSH_DISTANCE).max(0)
        };
        let mut buf = vec![0u8; SECTOR_BYTES];
        let _ = self.once(far, 1, &mut buf);
    }

    /// A span read twice, with each sector that differs read again until two reads in a row agree.
    fn verified(&self, lba: i64, count: usize) -> Result<(Vec<u8>, Vec<u8>), Fail> {
        let (a, a_bad) = self.span(lba, count)?;
        let (mut b, b_bad) = self.span(lba, count)?;
        let mut marks = vec![0u8; count];
        for i in 0..count {
            let r = i * SECTOR_BYTES..(i + 1) * SECTOR_BYTES;
            let same = a_bad[i] == b_bad[i] && (b_bad[i] || a[r.clone()] == b[r.clone()]);
            if same {
                if b_bad[i] {
                    marks[i] = flags::UNREADABLE;
                }
                continue;
            }
            let mut last: Option<Vec<u8>> = if !b_bad[i] {
                Some(b[r.clone()].to_vec())
            } else if !a_bad[i] {
                Some(a[r.clone()].to_vec())
            } else {
                None
            };
            let mut agreed = false;
            for _ in 0..VERIFY_TRIES {
                self.flush_cache(lba + i as i64);
                let Some(now) = self.sector(lba + i as i64, 1)? else {
                    continue;
                };
                if last.as_deref() == Some(&now[..]) {
                    agreed = true;
                    last = Some(now);
                    break;
                }
                last = Some(now);
            }
            match last {
                Some(s) => {
                    b[r].copy_from_slice(&s);
                    marks[i] = if agreed {
                        flags::CORRECTED
                    } else {
                        flags::UNSURE
                    };
                }
                None => {
                    b[r].fill(0);
                    marks[i] = flags::UNREADABLE;
                }
            }
        }
        Ok((b, marks))
    }
}

/// Asks for CD-TEXT; a drive that can't give it, or a disc without it, gives nothing.
fn read_cdtext(f: &File) -> Vec<Text> {
    // CDROM_READ_TOC_EX: Format in the low 4 bits (5 = CD-TEXT), Msf in the top bit, SessionTrack, 2 reserved.
    let input = [5u8, 0, 0, 0];
    let mut out = vec![0u8; CDTEXT_BYTES];
    let Ok(n) = ioctl(f, IOCTL_CDROM_READ_TOC_EX, &input, &mut out) else {
        return Vec::new();
    };
    if n < 4 {
        return Vec::new();
    }
    // The header's length counts the bytes after its own 2.
    let len = (usize::from(out[0]) << 8 | usize::from(out[1])) + 2;
    let end = len.min(n);
    if end <= 4 {
        return Vec::new();
    }
    decode_cdtext(&out[4..end])
}

impl Backend for Windows {
    fn list(&mut self) -> Result<Vec<Drive>, DriveError> {
        quietly();
        let mask = logical_drives();
        let mut out = Vec::new();
        for i in 0..26u8 {
            if mask & (1 << i) == 0 {
                continue;
            }
            let letter = (b'A' + i) as char;
            let root = format!("{letter}:\\");
            if !is_optical(&root) {
                continue;
            }
            let mut d = Drive {
                name: product_name(&root).unwrap_or_else(|| format!("CD drive {letter}:")),
                path: root.clone(),
                ..Drive::default()
            };
            if let Some(label) = volume_label(&root) {
                d.label = label;
                d.media = true;
                d.audio = is_audio_cd(&root);
            }
            out.push(d);
        }
        Ok(out)
    }

    fn open(&mut self, path: &str) -> Result<Toc, DriveError> {
        quietly();
        self.close();
        let root = drive_root(path)
            .filter(|r| is_optical(r))
            .ok_or_else(|| DriveError::refused(codes::NO_DRIVE, "That isn't a CD drive."))?;
        let f = open_device(&root).map_err(|e| refusal(&e, "Windows couldn't open the drive"))?;
        let mut buf = vec![0u8; 804];
        let n = ioctl(&f, IOCTL_CDROM_READ_TOC, &[], &mut buf)
            .map_err(|e| refusal(&e, "The drive couldn't read the disc's contents"))?;
        let mut toc = parse_toc(&buf[..n]).map_err(|e| match e {
            TocError::NoAudio => {
                DriveError::refused(codes::NOT_AUDIO, "This disc has no music on it.")
            }
            TocError::Unreadable => DriveError::refused(
                codes::NO_READ,
                "The drive couldn't make sense of the disc's contents.",
            ),
        })?;
        toc.text = read_cdtext(&f);
        self.disc = Some(OpenDisc {
            f,
            lead_out: toc.lead_out,
        });
        Ok(toc)
    }

    fn read(&mut self, from: i64, count: u32, verify: bool) -> Result<Sectors, DriveError> {
        let Some(disc) = &self.disc else {
            return Err(DriveError::refused(
                codes::NOT_OPEN,
                "No disc is open to read from.",
            ));
        };
        let count = count as usize;
        let mut bytes = vec![0u8; count * SECTOR_BYTES];
        let mut marks = vec![0u8; count];
        // The part of the request inside the disc; the rest stays silence.
        let lo = (-from).clamp(0, count as i64) as usize;
        let hi = (disc.lead_out - from).clamp(0, count as i64) as usize;
        let mut at = lo;
        while at < hi {
            let n = (hi - at).min(MAX_RAW_SECTORS);
            let lba = from + at as i64;
            let r = if verify {
                disc.verified(lba, n).map(|(b, m)| {
                    marks[at..at + n].copy_from_slice(&m);
                    b
                })
            } else {
                disc.span(lba, n).map(|(b, bad)| {
                    for (k, &x) in bad.iter().enumerate() {
                        if x {
                            marks[at + k] = flags::UNREADABLE;
                        }
                    }
                    b
                })
            };
            match r {
                Ok(b) => bytes[at * SECTOR_BYTES..(at + n) * SECTOR_BYTES].copy_from_slice(&b),
                Err(Fail::Gone) => return Err(no_disc()),
                Err(Fail::Failed) => {
                    return Err(DriveError::refused(
                        codes::NO_READ,
                        format!("The drive couldn't read sector {lba}."),
                    ));
                }
            }
            at += n;
        }
        Ok(Sectors {
            bytes,
            flags: if verify { marks } else { Vec::new() },
        })
    }

    fn protection(&mut self, path: &str) -> Result<i32, DriveError> {
        quietly();
        let Some(root) = drive_root(path) else {
            return Ok(PROTECTION_UNKNOWN);
        };
        let Ok(f) = open_device(&root) else {
            return Ok(PROTECTION_UNKNOWN);
        };
        // DVD_READ_STRUCTURE: BlockByteOffset (8), SessionId (4), Format (4), LayerNumber (4).
        let mut input = [0u8; 24];
        input[12..16].copy_from_slice(&1u32.to_le_bytes()); // DvdCopyrightDescriptor
        // DVD_DESCRIPTOR_HEADER (4) + DVD_COPYRIGHT_DESCRIPTOR (4): the CPST byte is the first of the latter.
        let mut out = [0u8; 8];
        Ok(
            match ioctl(&f, IOCTL_DVD_READ_STRUCTURE, &input, &mut out) {
                Ok(n) if n >= 5 => i32::from(out[4]),
                _ => PROTECTION_UNKNOWN,
            },
        )
    }

    fn size(&mut self, path: &str) -> Result<u64, DriveError> {
        quietly();
        self.data = None;
        let root = drive_root(path)
            .filter(|r| is_optical(r))
            .ok_or_else(|| DriveError::refused(codes::NO_DRIVE, "That isn't a CD drive."))?;
        let f = open_device(&root).map_err(|e| refusal(&e, "Windows couldn't open the drive"))?;
        // Without this, Windows stops reads at the end of the file system, and a disc's last sectors, which
        // hold a copy of its file system's anchor, go missing. Drives that refuse it still read.
        let _ = ioctl(&f, FSCTL_ALLOW_EXTENDED_DASD_IO, &[], &mut []);
        let mut len = [0u8; 8];
        let size = ioctl(&f, IOCTL_DISK_GET_LENGTH_INFO, &[], &mut len)
            .map(|_| i64::from_le_bytes(len))
            .map_err(|e| refusal(&e, "The size of the disc couldn't be read"))?;
        if size <= 0 {
            return Err(DriveError::refused(
                codes::NO_READ,
                "The size of the disc couldn't be read.",
            ));
        }
        let size = size as u64;
        self.data = Some(DataDisc { f, size });
        Ok(size)
    }

    fn read_data(&mut self, offset: u64, length: u32) -> Result<Vec<u8>, DriveError> {
        let Some(d) = &self.data else {
            return Err(DriveError::refused(
                codes::NOT_OPEN,
                "No data disc is open to read from.",
            ));
        };
        let end = offset
            .checked_add(u64::from(length))
            .filter(|&e| e <= d.size)
            .ok_or_else(|| {
                DriveError::refused(codes::NO_READ, "That is past the end of the disc.")
            })?;
        if length == 0 {
            return Ok(Vec::new());
        }
        // The device reads whole sectors only.
        let from = offset / DATA_SECTOR * DATA_SECTOR;
        let to = end.div_ceil(DATA_SECTOR) * DATA_SECTOR;
        let mut buf = vec![0u8; (to - from) as usize];
        let need = (end - from) as usize;
        let mut got = 0;
        while got < buf.len() {
            match d.f.seek_read(&mut buf[got..], from + got as u64) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(e) if gone(&e) => return Err(no_disc()),
                Err(e) => {
                    if got >= need {
                        break;
                    }
                    return Err(DriveError::refused(
                        codes::NO_READ,
                        format!("The drive couldn't read the disc: {e}"),
                    ));
                }
            }
        }
        if got < need {
            return Err(DriveError::refused(
                codes::NO_READ,
                "The drive gave back less than was asked for.",
            ));
        }
        let skip = (offset - from) as usize;
        Ok(buf[skip..need].to_vec())
    }

    fn eject(&mut self, path: &str) -> Result<(), DriveError> {
        quietly();
        let root = drive_root(path)
            .filter(|r| is_optical(r))
            .ok_or_else(|| DriveError::refused(codes::NO_DRIVE, "That isn't a CD drive."))?;
        self.close();
        let f = open_device(&root).map_err(|e| refusal(&e, "Windows couldn't open the drive"))?;
        ioctl(&f, IOCTL_STORAGE_EJECT_MEDIA, &[], &mut [])
            .map(|_| ())
            .map_err(|e| refusal(&e, "The drive wouldn't open"))
    }

    fn close(&mut self) {
        self.disc = None;
        self.data = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn toc_entry(number: u8, control: u8, lba: i64) -> Vec<u8> {
        let lba = lba + LEAD_IN;
        vec![
            0,
            0x10 | control,
            number,
            0,
            0,
            (lba / 75 / 60) as u8,
            (lba / 75 % 60) as u8,
            (lba % 75) as u8,
        ]
    }

    fn pack(kind: u8, track: u8, text: &[u8]) -> Vec<u8> {
        let mut p = vec![kind, track, 0, 0];
        let mut t = text.to_vec();
        t.resize(12, 0);
        p.extend(t);
        p.extend([0, 0]);
        p
    }

    #[test]
    fn drive_roots_are_normalised() {
        assert_eq!(drive_root("D:").as_deref(), Some(r"D:\"));
        assert_eq!(drive_root(r"d:\").as_deref(), Some(r"D:\"));
        assert_eq!(drive_root("e:/").as_deref(), Some(r"E:\"));
        assert_eq!(drive_root(r"D:\VIDEO_TS"), None);
        assert_eq!(drive_root(""), None);
        assert_eq!(drive_root(r"\\.\D:"), None);
        assert_eq!(device_path(r"d:\"), r"\\.\D:");
    }

    #[test]
    fn toc_of_three_audio_tracks() {
        let mut b = vec![0, 0, 1, 3];
        b.extend(toc_entry(1, 0, 0));
        b.extend(toc_entry(2, 1, 15000));
        b.extend(toc_entry(3, 0, 30000));
        b.extend(toc_entry(0xAA, 0, 45000));
        let toc = parse_toc(&b).unwrap();
        let t = &toc.tracks;
        assert_eq!(t.len(), 3);
        assert_eq!((t[1].start, t[1].end), (15000, 30000));
        assert!(t[1].pre_emphasis && t[0].audio && !t[0].pre_emphasis);
        assert_eq!(t[2].end, 45000);
        assert_eq!(toc.lead_out, 45000);
    }

    #[test]
    fn music_then_data_loses_the_gap() {
        let mut b = vec![0, 0, 1, 2];
        b.extend(toc_entry(1, 0, 0));
        b.extend(toc_entry(2, 4, 60000));
        b.extend(toc_entry(0xAA, 4, 90000));
        let toc = parse_toc(&b).unwrap();
        assert_eq!(toc.tracks[0].end, 60000 - SESSION_GAP);
        assert!(!toc.tracks[1].audio);
    }

    #[test]
    fn data_only_and_nonsense_tables_are_refused() {
        let mut b = vec![0, 0, 1, 1];
        b.extend(toc_entry(1, 4, 0));
        b.extend(toc_entry(0xAA, 4, 9000));
        assert_eq!(parse_toc(&b), Err(TocError::NoAudio));
        assert_eq!(parse_toc(&[1, 2]), Err(TocError::Unreadable));
    }

    #[test]
    fn cdtext_titles_for_disc_and_tracks() {
        let mut packs = pack(0x80, 0, b"Album\0Song O");
        packs.extend(pack(0x80, 1, b"ne\0Two\0"));
        packs.extend(pack(0x81, 0, b"Band\0\t\0"));
        let text = decode_cdtext(&packs);
        let get = |track: u8, field: &str| {
            text.iter()
                .find(|t| t.track == track && t.field == field)
                .map(|t| t.value.clone())
        };
        assert_eq!(get(0, "title").as_deref(), Some("Album"));
        assert_eq!(get(1, "title").as_deref(), Some("Song One"));
        assert_eq!(get(2, "title").as_deref(), Some("Two"));
        assert_eq!(get(0, "performer").as_deref(), Some("Band"));
        assert_eq!(get(1, "performer").as_deref(), Some("Band"));
    }

    #[test]
    fn cdtext_skips_other_blocks_double_byte_and_latin1() {
        let mut other = pack(0x80, 0, b"Nope\0");
        other[3] = 0x10; // block 1
        let mut wide = pack(0x80, 0, b"Nope\0");
        wide[3] = 0x80; // double byte
        let mut packs = other;
        packs.extend(wide);
        packs.extend(pack(0x82, 0, &[b'C', b'a', b'f', 0xE9, 0]));
        let text = decode_cdtext(&packs);
        assert_eq!(text.len(), 1);
        assert_eq!(text[0].field, "songwriter");
        assert_eq!(text[0].value, "Caf\u{e9}");
        assert!(decode_cdtext(&[]).is_empty());
    }

    #[test]
    fn descriptor_strings_make_a_drive_name() {
        let mut b = vec![0u8; 64];
        b[12..16].copy_from_slice(&40u32.to_le_bytes());
        b[16..20].copy_from_slice(&48u32.to_le_bytes());
        b[40..45].copy_from_slice(b"ACME\0");
        b[48..54].copy_from_slice(b"DVD-RW");
        assert_eq!(descriptor_name(&b).as_deref(), Some("ACME DVD-RW"));
        assert_eq!(descriptor_name(&[0u8; 32]), None);
    }

    #[test]
    fn a_temp_folder_is_not_a_drive() {
        let dir = tempfile::tempdir().unwrap();
        let mut w = Windows::new();
        let path = dir.path().to_string_lossy().into_owned();
        let e = w.open(&path).unwrap_err();
        assert_eq!(e.code(), Some(codes::NO_DRIVE));
        assert_eq!(w.protection(&path).unwrap(), PROTECTION_UNKNOWN);
        assert_eq!(w.read_data(0, 1).unwrap_err().code(), Some(codes::NOT_OPEN));
        assert_eq!(
            w.read(0, 1, false).unwrap_err().code(),
            Some(codes::NOT_OPEN)
        );
    }
}
