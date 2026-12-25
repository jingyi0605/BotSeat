# Notices

The BotSeat Signal connector (`botseat-connector signal`) and its bundled skill are project-authored Rust code. This is an unofficial personal-account integration and is not affiliated with or endorsed by Signal Technology Foundation or the `signal-cli` project.

At runtime, BotSeat downloads and SHA-256-verifies unmodified upstream binaries into its managed runtime cache rather than embedding them in the repository:
- `AsamK/signal-cli` `v0.14.10` (GPL-3.0-only)
- Eclipse Temurin OpenJDK JRE `25.0.5+8` (GPL-2.0 with Classpath Exception)
- Linux `libsignal_jni.so` `v0.106.1` from `exquo/signal-libs-build` (AGPL-3.0-only upstream `signalapp/libsignal`)

Device-linking QR PNG images are rendered locally in Rust via `qrcode` (MIT / Apache-2.0) and `flate2` (MIT / Apache-2.0); pairing URIs are never transmitted to any external QR service.

See `THIRD-PARTY-NOTICES.md` for source URLs, pinned checksums, and license details.
