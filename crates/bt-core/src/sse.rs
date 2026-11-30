use crate::{BelltowerError, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Incremental byte parser. UTF-8 is decoded only after a whole line arrives.
/// The transport archives bytes before calling this parser.
#[derive(Default)]
pub struct SseParser {
    line: Vec<u8>,
    event: Option<String>,
    data: Vec<String>,
    skip_lf: bool,
    frame_bytes: usize,
}

impl SseParser {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<Vec<SseEvent>> {
        let mut events = Vec::new();
        for &byte in chunk {
            if self.skip_lf {
                self.skip_lf = false;
                if byte == b'\n' {
                    continue;
                }
            }
            self.frame_bytes += 1;
            if self.frame_bytes > 16 * 1024 * 1024 {
                return Err(BelltowerError::Protocol("SSE frame exceeds 16 MiB".into()));
            }
            if byte == b'\r' || byte == b'\n' {
                self.skip_lf = byte == b'\r';
                if let Some(event) = self.finish_line()? {
                    events.push(event);
                }
            } else {
                self.line.push(byte);
            }
        }
        Ok(events)
    }

    fn finish_line(&mut self) -> Result<Option<SseEvent>> {
        let bytes = std::mem::take(&mut self.line);
        let line = std::str::from_utf8(&bytes)
            .map_err(|e| BelltowerError::Protocol(format!("invalid SSE UTF-8: {e}")))?;
        if line.is_empty() {
            self.frame_bytes = 0;
            let event = self.event.take();
            if self.data.is_empty() {
                return Ok(None);
            }
            return Ok(Some(SseEvent {
                event,
                data: std::mem::take(&mut self.data).join("\n"),
            }));
        }
        let (field, value) = line.split_once(':').unwrap_or((line, ""));
        let value = value.strip_prefix(' ').unwrap_or(value);
        match field {
            "event" => self.event = Some(value.to_owned()),
            "data" => self.data.push(value.to_owned()),
            _ => {}
        }
        Ok(None)
    }

    /// Incomplete data at EOF is evidence of a truncated response, not a final event.
    pub fn finish(&self) -> Result<()> {
        if !self.line.is_empty() || !self.data.is_empty() || self.event.is_some() {
            return Err(BelltowerError::Protocol(
                "incomplete SSE frame at EOF".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_byte_split_preserves_unicode_whitespace_and_crlf() {
        let input = "event: message\r\ndata:  科学 🧬  \r\ndata: second\r\n\r\n".as_bytes();
        for split in 0..=input.len() {
            let mut parser = SseParser::new();
            let mut events = parser.push(&input[..split]).unwrap();
            events.extend(parser.push(&input[split..]).unwrap());
            parser.finish().unwrap();
            assert_eq!(
                events,
                vec![SseEvent {
                    event: Some("message".into()),
                    data: " 科学 🧬  \nsecond".into()
                }],
                "split {split}"
            );
        }
    }

    #[test]
    fn single_byte_chunks_comments_and_multiple_frames() {
        let mut parser = SseParser::new();
        let mut events = Vec::new();
        for b in b":ping\r\ndata: one\r\n\r\ndata: two\n\n" {
            events.extend(parser.push(&[*b]).unwrap());
        }
        assert_eq!(
            events.iter().map(|e| e.data.as_str()).collect::<Vec<_>>(),
            ["one", "two"]
        );
        parser.finish().unwrap();
    }

    #[test]
    fn malformed_utf8_and_truncated_frames_fail() {
        assert!(SseParser::new().push(b"data: \xff\n\n").is_err());
        let mut parser = SseParser::new();
        parser.push(b"data: incomplete\n").unwrap();
        assert!(parser.finish().is_err());
    }
}
