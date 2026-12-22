//! Zero-IO RFB 3.8 client-to-server byte-stream framer (`Spec 007` §2.2 / `FP-051`).
//!
//! Splits arbitrary WebSocket binary chunks into exact RFB 3.8 messages, classifies
//! user-input messages (`KeyEvent`, `PointerEvent`, `ClientCutText`, `xvp/250`,
//! `SetDesktopSize/251`, `QEMU Extended KeyEvent/255`), and fails closed on unknown
//! message types or frames exceeding 1 MiB.

use thiserror::Error;

/// Maximum single RFB message or buffered bytes allowed before Fail-Closed `1003` disconnect.
pub const RFB_MAX_FRAME_BYTES: usize = 1_048_576;

/// Exact 12-byte RFB 3.8 protocol version banner.
pub const RFB_VERSION_3_8: &[u8; 12] = b"RFB 003.008\n";

/// Current handshake or message stage of an RFB 3.8 client stream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RfbStage {
    Version,
    Security,
    Auth,
    Init,
    Ready,
}

/// Errors emitted when an RFB 3.8 stream violates protocol invariants (always Fail-Closed -> WS 1003).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RfbError {
    #[error("unsupported RFB protocol version")]
    UnsupportedVersion,
    #[error("unsupported RFB security type: {0}")]
    UnsupportedSecurityType(u8),
    #[error("unsupported RFB client message type: {0}")]
    UnsupportedMessageType(u8),
    #[error("RFB frame size {len} exceeds maximum {max} bytes")]
    FrameTooLarge { len: usize, max: usize },
    #[error("invalid RFB payload: {0}")]
    InvalidPayload(&'static str),
}

/// A single fully framed RFB 3.8 client-to-server message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RfbClientMessage {
    /// Stage in which this message was parsed (`Ready` for post-handshake messages).
    pub stage: RfbStage,
    /// RFB message type byte when `stage == RfbStage::Ready`; `None` during handshake.
    pub message_type: Option<u8>,
    /// True if this frame injects keyboard, pointer, clipboard, or desktop-control input
    /// and MUST be dropped when the viewer is read-only or holds a stale control generation.
    pub is_input: bool,
    /// Exact original wire bytes belonging to this message.
    pub bytes: Vec<u8>,
}

/// Zero-IO streaming parser for RFB 3.8 client-to-server frames independent of WebSocket framing.
#[derive(Debug, Clone)]
pub struct RfbClientMessages {
    stage: RfbStage,
    buffer: Vec<u8>,
    handshake_complete: bool,
    failed: bool,
}

impl Default for RfbClientMessages {
    fn default() -> Self {
        Self::new()
    }
}

impl RfbClientMessages {
    pub fn new() -> Self {
        Self {
            stage: RfbStage::Version,
            buffer: Vec::new(),
            handshake_complete: false,
            failed: false,
        }
    }

    pub const fn stage(&self) -> RfbStage {
        self.stage
    }

    /// True once the client has completed handshake and sent its first `FramebufferUpdateRequest (3)`.
    pub const fn handshake_complete(&self) -> bool {
        self.handshake_complete
    }

    pub fn buffered_len(&self) -> usize {
        self.buffer.len()
    }

    /// Feed an arbitrary WebSocket binary chunk and extract all complete RFB 3.8 frames.
    ///
    /// Fails closed on any unsupported security type, unsupported message type, or frame > 1 MiB.
    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<RfbClientMessage>, RfbError> {
        if self.failed {
            return Err(RfbError::InvalidPayload("parser previously failed closed"));
        }
        let next_len =
            self.buffer
                .len()
                .checked_add(chunk.len())
                .ok_or(RfbError::FrameTooLarge {
                    len: usize::MAX,
                    max: RFB_MAX_FRAME_BYTES,
                })?;
        if next_len > RFB_MAX_FRAME_BYTES {
            self.failed = true;
            return Err(RfbError::FrameTooLarge {
                len: next_len,
                max: RFB_MAX_FRAME_BYTES,
            });
        }
        self.buffer.extend_from_slice(chunk);

        let mut out = Vec::new();
        loop {
            match self.try_parse_one() {
                Ok(Some(msg)) => out.push(msg),
                Ok(None) => break,
                Err(err) => {
                    self.failed = true;
                    return Err(err);
                }
            }
        }
        Ok(out)
    }

    fn try_parse_one(&mut self) -> Result<Option<RfbClientMessage>, RfbError> {
        if self.buffer.is_empty() {
            return Ok(None);
        }

        match self.stage {
            RfbStage::Version => {
                if self.buffer.len() < 12 {
                    return Ok(None);
                }
                if &self.buffer[..12] != RFB_VERSION_3_8 {
                    return Err(RfbError::UnsupportedVersion);
                }
                let bytes = self.buffer.drain(..12).collect();
                self.stage = RfbStage::Security;
                Ok(Some(RfbClientMessage {
                    stage: RfbStage::Version,
                    message_type: None,
                    is_input: false,
                    bytes,
                }))
            }
            RfbStage::Security => {
                let sec_type = self.buffer[0];
                let next_stage = match sec_type {
                    1 => RfbStage::Init,
                    2 => RfbStage::Auth,
                    other => return Err(RfbError::UnsupportedSecurityType(other)),
                };
                let bytes = self.buffer.drain(..1).collect();
                self.stage = next_stage;
                Ok(Some(RfbClientMessage {
                    stage: RfbStage::Security,
                    message_type: None,
                    is_input: false,
                    bytes,
                }))
            }
            RfbStage::Auth => {
                if self.buffer.len() < 16 {
                    return Ok(None);
                }
                let bytes = self.buffer.drain(..16).collect();
                self.stage = RfbStage::Init;
                Ok(Some(RfbClientMessage {
                    stage: RfbStage::Auth,
                    message_type: None,
                    is_input: false,
                    bytes,
                }))
            }
            RfbStage::Init => {
                let bytes = self.buffer.drain(..1).collect();
                self.stage = RfbStage::Ready;
                Ok(Some(RfbClientMessage {
                    stage: RfbStage::Init,
                    message_type: None,
                    is_input: false,
                    bytes,
                }))
            }
            RfbStage::Ready => self.try_parse_ready_message(),
        }
    }

    fn try_parse_ready_message(&mut self) -> Result<Option<RfbClientMessage>, RfbError> {
        let kind = self.buffer[0];
        let (frame_len, is_input) = match kind {
            // SetPixelFormat: fixed 20 bytes
            0 => (20usize, false),
            // SetEncodings: 4 + 4 * u16_be(bytes[2..4])
            2 => {
                if self.buffer.len() < 4 {
                    return Ok(None);
                }
                let count = u16::from_be_bytes([self.buffer[2], self.buffer[3]]) as usize;
                let total =
                    4usize
                        .checked_add(count.saturating_mul(4))
                        .ok_or(RfbError::FrameTooLarge {
                            len: usize::MAX,
                            max: RFB_MAX_FRAME_BYTES,
                        })?;
                (total, false)
            }
            // FramebufferUpdateRequest: fixed 10 bytes (first one completes handshake)
            3 => (10usize, false),
            // KeyEvent: fixed 8 bytes (input)
            4 => (8usize, true),
            // PointerEvent: 7 bytes if extended button bit (0x80) set, else 6 bytes (input)
            5 => {
                if self.buffer.len() < 2 {
                    return Ok(None);
                }
                let len = if self.buffer[1] & 0x80 != 0 { 7 } else { 6 };
                (len, true)
            }
            // ClientCutText: 8 + abs(i32_be(bytes[4..8])) (input)
            6 => {
                if self.buffer.len() < 8 {
                    return Ok(None);
                }
                let raw_len = i32::from_be_bytes([
                    self.buffer[4],
                    self.buffer[5],
                    self.buffer[6],
                    self.buffer[7],
                ]);
                let payload_len = raw_len.unsigned_abs() as usize;
                let total = 8usize
                    .checked_add(payload_len)
                    .ok_or(RfbError::FrameTooLarge {
                        len: usize::MAX,
                        max: RFB_MAX_FRAME_BYTES,
                    })?;
                (total, true)
            }
            // EnableContinuousUpdates: fixed 10 bytes
            150 => (10usize, false),
            // ClientFence: 9 + bytes[8]
            248 => {
                if self.buffer.len() < 9 {
                    return Ok(None);
                }
                let total = 9usize + self.buffer[8] as usize;
                (total, false)
            }
            // xvp / extended control input: fixed 4 bytes (input)
            250 => (4usize, true),
            // SetDesktopSize: 8 + 16 * bytes[6] (input)
            251 => {
                if self.buffer.len() < 8 {
                    return Ok(None);
                }
                let screens = self.buffer[6] as usize;
                let total = 8usize + screens * 16;
                (total, true)
            }
            // QEMU Extended KeyEvent: fixed 12 bytes (input)
            255 => (12usize, true),
            // Unknown extension: Fail-Closed immediately!
            other => return Err(RfbError::UnsupportedMessageType(other)),
        };

        if frame_len > RFB_MAX_FRAME_BYTES {
            return Err(RfbError::FrameTooLarge {
                len: frame_len,
                max: RFB_MAX_FRAME_BYTES,
            });
        }

        if self.buffer.len() < frame_len {
            return Ok(None);
        }

        let bytes = self.buffer.drain(..frame_len).collect();
        if kind == 3 {
            self.handshake_complete = true;
        }
        Ok(Some(RfbClientMessage {
            stage: RfbStage::Ready,
            message_type: Some(kind),
            is_input,
            bytes,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build_handshake_vnc_auth() -> Vec<Vec<u8>> {
        vec![RFB_VERSION_3_8.to_vec(), vec![2], vec![0xAB; 16], vec![1]]
    }

    fn sample_ready_frames() -> Vec<(u8, bool, Vec<u8>)> {
        let mut set_enc = vec![2, 0, 0, 2];
        set_enc.extend_from_slice(&[0, 0, 0, 1, 0, 0, 0, 2]);
        let mut cut_text = vec![6, 0, 0, 0, 0, 0, 0, 5];
        cut_text.extend_from_slice(b"hello");
        let mut ext_cut = vec![6, 0, 0, 0];
        ext_cut.extend_from_slice(&(-4i32).to_be_bytes());
        ext_cut.extend_from_slice(&[1, 2, 3, 4]);
        let mut fence = vec![248, 0, 0, 0, 0, 0, 0, 0, 3];
        fence.extend_from_slice(&[9, 8, 7]);
        let mut desktop_size = vec![251, 0, 5, 0, 3, 32, 1, 0];
        desktop_size.extend_from_slice(&[0u8; 16]);

        vec![
            (0, false, vec![0u8; 20]),
            (2, false, set_enc),
            (3, false, vec![3, 0, 0, 0, 0, 0, 5, 0, 3, 32]),
            (4, true, vec![4, 1, 0, 0, 0, 0, 0, 65]),
            (5, true, vec![5, 0x01, 0, 10, 0, 20]),
            (5, true, vec![5, 0x81, 0, 10, 0, 20, 0x04]),
            (6, true, cut_text),
            (6, true, ext_cut),
            (150, false, vec![150, 1, 0, 0, 0, 0, 5, 0, 3, 32]),
            (248, false, fence),
            (250, true, vec![250, 0, 1, 2]),
            (251, true, desktop_size),
            (255, true, vec![255, 0, 0, 1, 0, 0, 0, 65, 0, 0, 0, 30]),
        ]
    }

    #[test]
    fn parses_all_rfb_38_messages_under_byte_by_byte_and_coalesced_splits() {
        let hs = build_handshake_vnc_auth();
        let ready = sample_ready_frames();

        let mut full_stream = Vec::new();
        for h in &hs {
            full_stream.extend_from_slice(h);
        }
        for (_, _, f) in &ready {
            full_stream.extend_from_slice(f);
        }

        for chunk_size in [1usize, 2, 3, 7, 13, 64, full_stream.len()] {
            let mut parser = RfbClientMessages::new();
            let mut parsed = Vec::new();
            for chunk in full_stream.chunks(chunk_size) {
                parsed.extend(parser.push(chunk).expect("valid RFB stream"));
            }
            assert!(parser.handshake_complete());
            assert_eq!(parser.buffered_len(), 0);
            assert_eq!(parsed.len(), hs.len() + ready.len());

            let reconstructed: Vec<u8> = parsed.iter().flat_map(|m| m.bytes.clone()).collect();
            assert_eq!(reconstructed, full_stream);

            for (idx, (expected_type, expected_input, expected_bytes)) in ready.iter().enumerate() {
                let msg = &parsed[hs.len() + idx];
                assert_eq!(msg.stage, RfbStage::Ready);
                assert_eq!(msg.message_type, Some(*expected_type));
                assert_eq!(msg.is_input, *expected_input);
                assert_eq!(&msg.bytes, expected_bytes);
            }
        }
    }

    #[test]
    fn fails_closed_on_unknown_extension_bad_version_and_oversized_frames() {
        let mut p_ver = RfbClientMessages::new();
        assert_eq!(
            p_ver.push(b"RFB 003.007\n").unwrap_err(),
            RfbError::UnsupportedVersion
        );

        let mut p_sec = RfbClientMessages::new();
        p_sec.push(RFB_VERSION_3_8).unwrap();
        assert_eq!(
            p_sec.push(&[19]).unwrap_err(),
            RfbError::UnsupportedSecurityType(19)
        );

        let mut p_unk = RfbClientMessages::new();
        p_unk.push(RFB_VERSION_3_8).unwrap();
        p_unk.push(&[1, 1]).unwrap();
        assert_eq!(
            p_unk.push(&[249, 0, 0, 0]).unwrap_err(),
            RfbError::UnsupportedMessageType(249)
        );

        let mut p_big = RfbClientMessages::new();
        p_big.push(RFB_VERSION_3_8).unwrap();
        p_big.push(&[1, 1]).unwrap();
        let mut oversized_cut = vec![6, 0, 0, 0];
        oversized_cut.extend_from_slice(&(2_000_000i32).to_be_bytes());
        assert!(matches!(
            p_big.push(&oversized_cut).unwrap_err(),
            RfbError::FrameTooLarge { .. }
        ));
    }
}
