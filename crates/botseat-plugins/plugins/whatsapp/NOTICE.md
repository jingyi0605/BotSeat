# Third-party notices

The BotSeat WhatsApp connector (`botseat-connector whatsapp`) and adapted skills are project-authored code.

`wacli` binaries are from `openclaw/wacli` v0.26.0 at commit `535a8b969cc83c3aad57f66be77e8fd4a7fcaaa3`, under the MIT license reproduced in `LICENSE`. They contain upstream Go dependencies, including whatsmeow, libsignal, and SQLite; their licenses and notices are retained in `THIRD-PARTY-NOTICES.txt`.

QR code PNG images are encoded locally in Rust using the `qrcode` crate (MIT / Apache-2.0) and `flate2` (MIT / Apache-2.0). No pairing material is ever sent to an external QR renderer.

WhatsApp and its trademarks belong to their respective owners. This integration is unaffiliated with WhatsApp or Meta.
