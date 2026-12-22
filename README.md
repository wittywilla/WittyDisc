# WittyDisc

WittyDisc holds the Rust crates that the disc engines and disc players share. It is not a module of its own: [WittyDVD](https://github.com/wittywilla/WittyDVD), [WittyBluray](https://github.com/wittywilla/WittyBluray) and WittyMediaPlayer are built on it.

It reads disc images you already have, without mounting them. It reads UDF and ISO 9660 file systems, and it also reads optical drives through a native helper.

Nothing here unlocks copy protection: a scrambled DVD or an AACS Blu-ray is refused with a plain message. Nothing is decrypted, and no media comes with it.

The Rust version is being made. It is untested, so do not rely on it yet.

## Licence

GNU Affero General Public License v3.0 or later. See [LICENSE](LICENSE) and [NOTICE](NOTICE).
