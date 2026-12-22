//! Incremental Server-Sent Events (SSE) parser with zero full-response buffering.

/// Parsed SSE event frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseFrame {
    pub event: Option<String>,
    pub data: String,
}

/// Stateful incremental SSE parser fed byte chunks directly from an HTTP stream.
#[derive(Debug, Default)]
pub struct SseParser {
    buffer: String,
    current_event: Option<String>,
    current_data: Vec<String>,
}

impl SseParser {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed a chunk of UTF-8 text and extract all complete SSE frames.
    pub fn push(&mut self, chunk: &str) -> Vec<SseFrame> {
        self.buffer.push_str(chunk);
        let mut frames = Vec::new();

        while let Some(pos) = self.buffer.find('\n') {
            let mut line = self.buffer[..pos].to_owned();
            self.buffer.drain(..=pos);
            if line.ends_with('\r') {
                line.pop();
            }

            if line.is_empty() {
                if !self.current_data.is_empty() {
                    frames.push(SseFrame {
                        event: self.current_event.take(),
                        data: self.current_data.join("\n"),
                    });
                    self.current_data.clear();
                } else {
                    self.current_event = None;
                }
                continue;
            }

            if line.starts_with(':') {
                continue;
            }

            if let Some(ev) = line.strip_prefix("event:") {
                self.current_event = Some(ev.trim().to_owned());
            } else if let Some(data) = line.strip_prefix("data:") {
                self.current_data.push(data.trim_start().to_owned());
            }
        }

        frames
    }

    /// Flush any trailing buffered data at EOF.
    pub fn finish(&mut self) -> Option<SseFrame> {
        if !self.buffer.is_empty() {
            let line = std::mem::take(&mut self.buffer);
            let trimmed = line.trim_end_matches('\r');
            if let Some(data) = trimmed.strip_prefix("data:") {
                self.current_data.push(data.trim_start().to_owned());
            }
        }
        if !self.current_data.is_empty() {
            let frame = SseFrame {
                event: self.current_event.take(),
                data: self.current_data.join("\n"),
            };
            self.current_data.clear();
            Some(frame)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_split_chunks_and_multiline_data() {
        let mut p = SseParser::new();
        let f1 = p.push("event: content_block_delta\ndata: {\"a\":");
        assert!(f1.is_empty());
        let f2 = p.push("1}\n\ndata: [DONE]\n\n");
        assert_eq!(f2.len(), 2);
        assert_eq!(f2[0].event.as_deref(), Some("content_block_delta"));
        assert_eq!(f2[0].data, "{\"a\":1}");
        assert_eq!(f2[1].data, "[DONE]");
    }
}
