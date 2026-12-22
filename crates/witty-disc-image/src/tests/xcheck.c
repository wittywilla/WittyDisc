// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 WittyWilla and contributors

// What the reference libraries say about a disc, for witty-disc-image's cross-checks (tests/reference.rs
// builds and runs it; nothing ships it):
//
//   xcheck toc <image>                          libcdio: the tracks, the lead-out and the CD-TEXT
//   xcheck rip <image> <track> <out>            libcdio-paranoia: the track's audio, raw little-endian PCM
//   xcheck id <first> <last> <lead-out> <offset>...   libdiscid: the disc ids of a table of contents
//
// One fact a line, words split by single spaces, so the tests read it without a parser.

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include <cdio/cdio.h>
#include <cdio/cdtext.h>
#include <cdio/paranoia/cdda.h>
#include <cdio/paranoia/paranoia.h>
#include <discid/discid.h>

static CdIo_t *open_image(const char *path) {
    CdIo_t *p = cdio_open(path, DRIVER_UNKNOWN);
    if (!p) {
        fprintf(stderr, "libcdio can't open %s\n", path);
        exit(2);
    }
    return p;
}

static void text(const cdtext_t *ct, int track) {
    static const struct {
        cdtext_field_t field;
        const char *name;
    } fields[] = {
        {CDTEXT_FIELD_TITLE, "title"},       {CDTEXT_FIELD_PERFORMER, "performer"},
        {CDTEXT_FIELD_SONGWRITER, "songwriter"}, {CDTEXT_FIELD_COMPOSER, "composer"},
        {CDTEXT_FIELD_ARRANGER, "arranger"}, {CDTEXT_FIELD_MESSAGE, "message"},
    };
    for (size_t i = 0; i < sizeof fields / sizeof fields[0]; i++) {
        const char *v = cdtext_get_const(ct, fields[i].field, (track_t)track);
        if (v && *v) printf("text %d %s %s\n", track, fields[i].name, v);
    }
}

static int toc(const char *path) {
    CdIo_t *p = open_image(path);
    track_t first = cdio_get_first_track_num(p), n = cdio_get_num_tracks(p);
    if (first == CDIO_INVALID_TRACK || n == CDIO_INVALID_TRACK) {
        fprintf(stderr, "libcdio finds no tracks in %s\n", path);
        return 2;
    }
    for (int t = first; t < first + n; t++) {
        lsn_t pregap = cdio_get_track_pregap_lsn(p, (track_t)t);
        printf("track %d start %d pregap %d %s\n", t, (int)cdio_get_track_lsn(p, (track_t)t),
               pregap == CDIO_INVALID_LSN ? -1 : (int)pregap,
               cdio_get_track_format(p, (track_t)t) == TRACK_FORMAT_AUDIO ? "audio" : "data");
    }
    printf("leadout %d\n", (int)cdio_get_track_lsn(p, CDIO_CDROM_LEADOUT_TRACK));
    const cdtext_t *ct = cdio_get_cdtext(p);
    if (ct) {
        text(ct, 0);
        for (int t = first; t < first + n; t++) text(ct, t);
    }
    cdio_destroy(p);
    return 0;
}

static int rip(const char *path, int track, const char *out) {
    CdIo_t *p = open_image(path);
    cdrom_drive_t *d = cdio_cddap_identify_cdio(p, CDDA_MESSAGE_FORGETIT, NULL);
    if (!d || cdio_cddap_open(d) != 0) {
        fprintf(stderr, "libcdio-paranoia can't read %s\n", path);
        return 2;
    }
    lsn_t from = cdio_cddap_track_firstsector(d, (track_t)track);
    lsn_t to = cdio_cddap_track_lastsector(d, (track_t)track);
    if (from < 0 || to < from) {
        fprintf(stderr, "libcdio-paranoia has no track %d in %s\n", track, path);
        return 2;
    }
    cdrom_paranoia_t *par = cdio_paranoia_init(d);
    cdio_paranoia_modeset(par, PARANOIA_MODE_FULL ^ PARANOIA_MODE_NEVERSKIP);
    cdio_paranoia_seek(par, from, SEEK_SET);
    FILE *f = fopen(out, "wb");
    if (!f) return 2;
    for (lsn_t s = from; s <= to; s++) {
        int16_t *buf = cdio_paranoia_read(par, NULL);
        if (!buf) {
            fprintf(stderr, "libcdio-paranoia failed at sector %d\n", (int)s);
            return 3;
        }
        // Paranoia gives samples in the host's order; write them little-endian, as a rip keeps them.
        uint8_t le[CDIO_CD_FRAMESIZE_RAW];
        for (int i = 0; i < CDIO_CD_FRAMESIZE_RAW / 2; i++) {
            uint16_t v = (uint16_t)buf[i];
            le[2 * i] = (uint8_t)(v & 0xff);
            le[2 * i + 1] = (uint8_t)(v >> 8);
        }
        if (fwrite(le, 1, sizeof le, f) != sizeof le) return 3;
    }
    fclose(f);
    printf("sectors %d %d\n", (int)from, (int)to + 1);
    cdio_paranoia_free(par);
    cdio_cddap_close_no_free_cdio(d);
    cdio_destroy(p);
    return 0;
}

static int id(int argc, char **argv) {
    int first = atoi(argv[0]), last = atoi(argv[1]);
    int offsets[100] = {0};
    if (first < 1 || last > 99 || last < first || argc != 3 + last - first + 1) {
        fprintf(stderr, "xcheck id <first> <last> <lead-out> <one offset a track>\n");
        return 2;
    }
    offsets[0] = atoi(argv[2]);
    for (int t = first; t <= last; t++) offsets[t] = atoi(argv[3 + t - first]);
    DiscId *disc = discid_new();
    if (!discid_put(disc, first, last, offsets)) {
        printf("refused %s\n", discid_get_error_msg(disc));
    } else {
        printf("musicbrainz %s\n", discid_get_id(disc));
        printf("freedb %s\n", discid_get_freedb_id(disc));
        printf("toc %s\n", discid_get_toc_string(disc));
    }
    discid_free(disc);
    return 0;
}

int main(int argc, char **argv) {
    if (argc == 3 && !strcmp(argv[1], "toc")) return toc(argv[2]);
    if (argc == 5 && !strcmp(argv[1], "rip")) return rip(argv[2], atoi(argv[3]), argv[4]);
    if (argc > 5 && !strcmp(argv[1], "id")) return id(argc - 2, argv + 2);
    fprintf(stderr, "xcheck toc|rip|id ...\n");
    return 2;
}
