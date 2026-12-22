// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors
//
// The helper's few calls into libcdio and libcdio-paranoia, compiled against their own headers so
// no enum value or struct layout is copied by hand. Each function takes and gives plain C types;
// src/libcdio.rs is the Rust side. The helper is one thread, so the paranoia callback's state is
// a static.

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <cdio/cdio.h>
#include <cdio/cdtext.h>
#include <cdio/logging.h>
#include <cdio/mmc.h>
#include <cdio/paranoia/cdda.h>
#include <cdio/paranoia/paranoia.h>

void wcd_quiet(void) { cdio_loglevel_default = CDIO_LOG_ERROR; }

// The optical drives' device paths, NULL-terminated; free with wcd_free_list.
char **wcd_devices(void) { return cdio_get_devices(DRIVER_DEVICE); }
void wcd_free_list(char **l) { cdio_free_device_list(l); }

void *wcd_open(const char *path) { return cdio_open(path, DRIVER_UNKNOWN); }
void wcd_close(void *p) {
    if (p) cdio_destroy((CdIo_t *)p);
}

// The drive's maker and model, each at most 16 bytes; 0 when the drive won't say.
int wcd_hwinfo(void *p, char *vendor, char *model) {
    cdio_hwinfo_t hw;
    memset(&hw, 0, sizeof hw);
    if (!cdio_get_hwinfo((CdIo_t *)p, &hw)) return 0;
    strncpy(vendor, hw.psz_vendor, 16);
    strncpy(model, hw.psz_model, 16);
    return 1;
}

// What is in the drive: 0 nothing (or unknown), 1 an audio CD, 2 a CD of audio and data, 3 a data
// CD, 4 a DVD.
int wcd_disc(void *p) {
    switch (cdio_get_discmode((CdIo_t *)p)) {
    case CDIO_DISC_MODE_CD_DA: return 1;
    case CDIO_DISC_MODE_CD_MIXED: return 2;
    case CDIO_DISC_MODE_CD_DATA:
    case CDIO_DISC_MODE_CD_XA:
    case CDIO_DISC_MODE_CD_I: return 3;
    case CDIO_DISC_MODE_NO_INFO:
    case CDIO_DISC_MODE_ERROR: return 0;
    default: return 4;
    }
}

// The TOC: tracks first..last, their start sectors in start[n] and the lead-out's in start[0];
// kind[n] bit 0 audio, bit 1 pre-emphasis. 0 when there is no TOC.
int wcd_toc(void *v, int *first, int *last, int32_t *start, uint8_t *kind) {
    CdIo_t *p = v;
    track_t f = cdio_get_first_track_num(p), n = cdio_get_num_tracks(p);
    if (f == CDIO_INVALID_TRACK || n == CDIO_INVALID_TRACK || n == 0) return 0;
    *first = f;
    *last = f + n - 1;
    for (int t = f; t <= *last && t <= 99; t++) {
        start[t] = cdio_get_track_lsn(p, (track_t)t);
        kind[t] = (cdio_get_track_format(p, (track_t)t) == TRACK_FORMAT_AUDIO ? 1 : 0) |
                  (cdio_get_track_preemphasis(p, (track_t)t) == CDIO_TRACK_FLAG_TRUE ? 2 : 0);
    }
    start[0] = cdio_get_track_lsn(p, CDIO_CDROM_LEADOUT_TRACK);
    return start[0] != CDIO_INVALID_LSN;
}

// A track's ISRC, or the disc's catalogue number for track 0, into out (at least 14 bytes).
void wcd_code(void *v, int track, char *out) {
    char *s = track ? cdio_get_track_isrc((CdIo_t *)v, (track_t)track) : cdio_get_mcn((CdIo_t *)v);
    out[0] = 0;
    if (s) {
        strncpy(out, s, 13);
        out[13] = 0;
        cdio_free(s);
    }
}

// A CD-TEXT field of the first block: 0 title, 1 performer, 2 songwriter, 3 composer, 4 arranger,
// 5 message; track 0 is the disc. NULL when there is none. libcdio keeps the string.
const char *wcd_text(void *v, int field, int track) {
    static const cdtext_field_t fields[] = {CDTEXT_FIELD_TITLE, CDTEXT_FIELD_PERFORMER, CDTEXT_FIELD_SONGWRITER,
                                            CDTEXT_FIELD_COMPOSER, CDTEXT_FIELD_ARRANGER, CDTEXT_FIELD_MESSAGE};
    cdtext_t *ct = cdio_get_cdtext((CdIo_t *)v);
    if (!ct || field < 0 || field > 5) return NULL;
    return cdtext_get_const(ct, fields[field], (track_t)track);
}

// Audio sectors as the drive gives them, once. 0 when they read.
int wcd_read_audio(void *v, int32_t lsn, uint32_t count, uint8_t *buf) {
    return cdio_read_audio_sectors((CdIo_t *)v, buf, lsn, count) == DRIVER_OP_SUCCESS ? 0 : -1;
}

// How far ahead of the reader paranoia's reports are kept: more than it reads ahead at a time.
#define WCD_AHEAD 4096

// Paranoia's verified reads of one disc. It reads ahead of what is asked and checks each read
// against the one before by their overlap, so its place is kept from one call to the next: only a
// jump seeks, which throws away what it had read.
struct wcd_par {
    cdrom_drive_t *d;
    cdrom_paranoia_t *par;
    int32_t next;             // the sector the next read gives, -1 before the first
    uint8_t flags[WCD_AHEAD]; // what happened to sectors next.., by sector modulo WCD_AHEAD
};

void *wcd_paranoia(void *v) {
    cdrom_drive_t *d = cdio_cddap_identify_cdio((CdIo_t *)v, CDDA_MESSAGE_FORGETIT, NULL);
    if (!d) return NULL;
    if (cdio_cddap_open(d) != 0) {
        cdio_cddap_close_no_free_cdio(d);
        return NULL;
    }
    struct wcd_par *w = calloc(1, sizeof *w);
    if (!w) {
        cdio_cddap_close_no_free_cdio(d);
        return NULL;
    }
    w->d = d;
    w->next = -1;
    w->par = cdio_paranoia_init(d);
    if (!w->par) {
        cdio_cddap_close_no_free_cdio(d);
        free(w);
        return NULL;
    }
    // Every check, and a sector that never reads is skipped (as silence) rather than tried forever.
    cdio_paranoia_modeset(w->par, PARANOIA_MODE_FULL);
    return w;
}

void wcd_paranoia_free(void *v) {
    struct wcd_par *w = v;
    if (!w) return;
    cdio_paranoia_free(w->par);
    cdio_cddap_close_no_free_cdio(w->d);
    free(w);
}

// Whose flags the callback writes: it is given no pointer of its own.
static struct wcd_par *cb_par;

static void cb(long inpos, paranoia_cb_mode_t what) {
    if (!cb_par || inpos < 0) return;
    long s = inpos / CD_FRAMEWORDS;
    // Sectors already given are past changing; the ones read ahead are told with their own read.
    if (s < cb_par->next || s >= (long)cb_par->next + WCD_AHEAD) return;
    uint8_t *f = &cb_par->flags[s % WCD_AHEAD];
    switch (what) {
    case PARANOIA_CB_FIXUP_EDGE:
    case PARANOIA_CB_FIXUP_ATOM:
    case PARANOIA_CB_FIXUP_DROPPED:
    case PARANOIA_CB_FIXUP_DUPED:
    case PARANOIA_CB_REPAIR:
        *f |= 1; // corrected
        break;
    case PARANOIA_CB_READERR:
    case PARANOIA_CB_SCRATCH:
        *f |= 2; // unsure
        break;
    case PARANOIA_CB_SKIP:
        *f |= 4; // unreadable
        break;
    default:
        break;
    }
}

// Verified audio sectors, with a flag byte each (1 corrected, 2 unsure, 4 unreadable). 0 when they
// read; -1 when paranoia gave nothing.
int wcd_paranoia_read(void *v, int32_t lsn, uint32_t count, uint8_t *buf, uint8_t *flags, int retries) {
    struct wcd_par *w = v;
    memset(flags, 0, count);
    if (w->next != lsn) {
        memset(w->flags, 0, sizeof w->flags);
        cdio_paranoia_seek(w->par, lsn, SEEK_SET);
        w->next = lsn;
    }
    int ok = 0;
    cb_par = w;
    for (uint32_t i = 0; i < count; i++) {
        int16_t *s = cdio_paranoia_read_limited(w->par, cb, retries);
        if (!s) {
            w->next = -1; // its place is unknown now: the next read seeks
            ok = -1;
            break;
        }
        memcpy(buf + (size_t)i * CDIO_CD_FRAMESIZE_RAW, s, CDIO_CD_FRAMESIZE_RAW);
        uint8_t *f = &w->flags[w->next % WCD_AHEAD];
        flags[i] = *f;
        *f = 0;
        w->next++;
    }
    cb_par = NULL;
    return ok;
}

// The copy protection of a DVD, from its copyright descriptor (READ DVD STRUCTURE, format 1): the
// protection system byte, 0 none and 1 CSS; -1 when the drive won't say (a CD, say).
int wcd_protection(void *v) {
    mmc_cdb_t cdb = {{0}};
    uint8_t buf[8] = {0};
    CDIO_MMC_SET_COMMAND(cdb.field, CDIO_MMC_GPCMD_READ_DVD_STRUCTURE);
    cdb.field[7] = 0x01;
    CDIO_MMC_SET_READ_LENGTH16(cdb.field, sizeof buf);
    if (mmc_run_cmd((CdIo_t *)v, 2000, &cdb, SCSI_MMC_DATA_READ, sizeof buf, buf) != DRIVER_OP_SUCCESS) return -1;
    return buf[4];
}

// The sectors of 2048 bytes on a data disc; -1 when it can't say.
int64_t wcd_data_sectors(void *v) {
    lsn_t last = cdio_get_disc_last_lsn((CdIo_t *)v);
    return last == CDIO_INVALID_LSN ? -1 : (int64_t)last;
}

// Data sectors of 2048 bytes. 0 when they read.
int wcd_read_data(void *v, int32_t lsn, uint32_t count, uint8_t *buf) {
    return cdio_read_data_sectors((CdIo_t *)v, buf, lsn, CDIO_CD_FRAMESIZE, count) == DRIVER_OP_SUCCESS ? 0 : -1;
}

// Opens the tray. 0 when it did.
int wcd_eject(const char *path) { return cdio_eject_media_drive(path) == DRIVER_OP_SUCCESS ? 0 : -1; }
