# Third-Party Runtime Notices

BotSeat communicates with the separately downloaded, unmodified upstream `signal-cli` runtime over standard JSON-RPC stdio IPC. No source files from these third-party projects are copied into BotSeat.

## 1. AsamK/signal-cli v0.14.10
- Release: https://github.com/AsamK/signal-cli/releases/tag/v0.14.10
- Source: https://github.com/AsamK/signal-cli/tree/v0.14.10
- Archive SHA-256: `706a57d9faae7525cf732936efdabf210146e3c83f9e8ae7e4e62f5946121c33` (126,454,438 bytes)
- License: GNU General Public License v3.0 (GPL-3.0); upstream `LICENSE` and dependency notices are preserved in the extracted runtime cache directory.

## 2. Eclipse Temurin JRE 25.0.5+8
- Release: https://github.com/adoptium/temurin25-binaries/releases/tag/jdk-25.0.5%2B8
- Source: https://github.com/adoptium/temurin25-binaries
- Pinned SHA-256 digests:
  - `linux-x64`: `6fac98f0c8202efc3135a9e9e42aa61963ec42d1c5cbb40caf231e7b14a24ef6` (61,736,206 bytes)
  - `linux-arm64`: `963931723891302ebb2687178532c3d793d71e2577cd058061c7efb396140a86` (60,517,419 bytes)
  - `darwin-arm64`: `72ebd76b502c849e88dea39afae51baf5f82f2b5b1b6389c28ea707b20451bce` (56,298,727 bytes)
- License: GNU General Public License v2.0 with the Classpath Exception; legal notices remain in the extracted JRE `legal/` directory.

## 3. Linux libsignal_jni.so v0.106.1 (Optional on macOS)
- Release: https://github.com/exquo/signal-libs-build/releases/tag/libsignal_v0.106.1
- Upstream Source: https://github.com/signalapp/libsignal/tree/v0.106.1
- Pinned SHA-256 digests:
  - `linux-x64`: `31e275a9b30e66362455379f71a2d8a26bb5c9af3b7c6b8fa64fc59d2cc23150` (10,232,145 bytes)
  - `linux-arm64`: `993a8ff27d4320864f336fe891320bfc3ce39c513a957a3d81b3cd9e426d190e` (10,607,267 bytes)
- License: GNU Affero General Public License v3.0 (AGPL-3.0). macOS uses the native library already bundled inside `signal-cli`'s archive.

## 4. Local QR Rendering Libraries
- `qrcode` and `flate2` Rust crates (dual-licensed MIT / Apache-2.0).

## Trademarks
Signal and the Signal name/marks belong to Signal Technology Foundation. Reference to Signal identifies compatibility only.
