//! Zero-dependency, UTF-8-safe, BOM-stripping WHATWG Server-Sent Events (SSE) stream parser.
//!
//! Replaces `eventsource-stream` (affected by `RUSTSEC-2026-0733`, which slices a leading
//! 3-byte UTF-8 BOM at byte index 1 and panics).

use futures_util::Stream;
use std::collections::VecDeque;
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;
use thiserror::Error;

const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];
const REUSABLE_LINE_BUF_MAX_CAP: usize = 4096;

/// Default maximum buffered byte size for a single SSE line or accumulated event payload (2 MiB).
pub const DEFAULT_MAX_SSE_EVENT_BYTES: usize = crate::MAX_BODY_BYTES;

/// A single decoded Server-Sent Event frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    pub event: String,
    pub data: String,
    pub id: String,
    pub retry: Option<Duration>,
}

/// Errors emitted while decoding an SSE byte stream.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum SseError {
    #[error("invalid UTF-8 in SSE stream: {0}")]
    Utf8(String),
    #[error("SSE frame exceeded maximum size ({limit} bytes)")]
    FrameTooLarge { limit: usize },
    #[error("SSE transport error: {0}")]
    Transport(String),
}

/// Extension trait turning any byte-chunk stream into an [`SseStream`].
pub trait IntoSseStream: Stream + Sized {
    fn sse_events(self) -> SseStream<Self>;
}

impl<S, B, E> IntoSseStream for S
where
    S: Stream<Item = Result<B, E>>,
    B: AsRef<[u8]>,
    E: std::fmt::Display,
{
    fn sse_events(self) -> SseStream<Self> {
        SseStream::new(self)
    }
}

/// Incremental SSE frame decoder wrapping an arbitrary byte-chunk [`Stream`].
pub struct SseStream<S> {
    inner: Pin<Box<S>>,
    /// Stack buffer holding at most 3 incomplete leading-BOM or trailing UTF-8 bytes across chunks.
    raw_buf: [u8; 4],
    raw_len: usize,
    line_buf: String,
    checked_bom: bool,
    pending_cr: bool,
    eof: bool,
    max_event_bytes: usize,
    pending_events: VecDeque<SseEvent>,
    event_type: String,
    data: String,
    has_data: bool,
    last_event_id: String,
    retry: Option<Duration>,
}

impl<S> SseStream<S> {
    pub fn new(inner: S) -> Self {
        Self {
            inner: Box::pin(inner),
            raw_buf: [0; 4],
            raw_len: 0,
            line_buf: String::new(),
            checked_bom: false,
            pending_cr: false,
            eof: false,
            max_event_bytes: DEFAULT_MAX_SSE_EVENT_BYTES,
            pending_events: VecDeque::new(),
            event_type: String::new(),
            data: String::new(),
            has_data: false,
            last_event_id: String::new(),
            retry: None,
        }
    }

    /// Overrides the maximum buffered line/event size in bytes (default: [`DEFAULT_MAX_SSE_EVENT_BYTES`]).
    pub fn with_max_event_bytes(mut self, max_event_bytes: usize) -> Self {
        self.max_event_bytes = max_event_bytes.max(1);
        self
    }

    fn clear_partial_buffers(&mut self) {
        self.raw_len = 0;
        self.line_buf.clear();
        self.event_type.clear();
        self.data.clear();
        self.has_data = false;
        self.retry = None;
    }

    fn feed_bytes(&mut self, mut chunk: &[u8], is_eof: bool) -> Result<(), SseError> {
        // Phase 1: strip at most one leading UTF-8 BOM (`EF BB BF`) without staging full chunks.
        if !self.checked_bom {
            if self.raw_len == 0 && chunk.is_empty() {
                if is_eof {
                    self.checked_bom = true;
                }
                return Ok(());
            }
            if self.raw_len == 0 && chunk.len() >= UTF8_BOM.len() {
                self.checked_bom = true;
                if chunk.starts_with(&UTF8_BOM) {
                    chunk = &chunk[UTF8_BOM.len()..];
                }
            } else {
                let take = (UTF8_BOM.len() - self.raw_len).min(chunk.len());
                self.raw_buf[self.raw_len..self.raw_len + take].copy_from_slice(&chunk[..take]);
                self.raw_len += take;
                chunk = &chunk[take..];

                if self.raw_len < UTF8_BOM.len() && !is_eof {
                    if UTF8_BOM.starts_with(&self.raw_buf[..self.raw_len]) {
                        return Ok(());
                    }
                    self.checked_bom = true;
                } else {
                    self.checked_bom = true;
                    if self.raw_len == UTF8_BOM.len() && self.raw_buf[..UTF8_BOM.len()] == UTF8_BOM
                    {
                        self.raw_len = 0;
                    }
                }
            }
        }

        // Phase 2: resolve any 1–3 leftover bytes in the stack buffer before zero-copy parsing.
        while self.raw_len > 0 {
            match std::str::from_utf8(&self.raw_buf[..self.raw_len]) {
                Ok(_) => {
                    let mut tmp = [0u8; 4];
                    let n = self.raw_len;
                    tmp[..n].copy_from_slice(&self.raw_buf[..n]);
                    self.raw_len = 0;
                    let s = std::str::from_utf8(&tmp[..n]).expect("validated UTF-8");
                    self.consume_str(s)?;
                }
                Err(err) => {
                    let valid_up_to = err.valid_up_to();
                    if valid_up_to > 0 {
                        let mut tmp = [0u8; 4];
                        tmp[..valid_up_to].copy_from_slice(&self.raw_buf[..valid_up_to]);
                        let rem = self.raw_len - valid_up_to;
                        self.raw_buf.copy_within(valid_up_to..self.raw_len, 0);
                        self.raw_len = rem;
                        let s = std::str::from_utf8(&tmp[..valid_up_to]).expect("validated UTF-8");
                        self.consume_str(s)?;
                    } else if err.error_len().is_some() {
                        return Err(SseError::Utf8(err.to_string()));
                    } else if let Some((&first, rest)) = chunk.split_first() {
                        self.raw_buf[self.raw_len] = first;
                        self.raw_len += 1;
                        chunk = rest;
                    } else if is_eof {
                        return Err(SseError::Utf8(err.to_string()));
                    } else {
                        return Ok(());
                    }
                }
            }
        }

        // Phase 3: zero-copy fast path directly over `&chunk`.
        if chunk.is_empty() {
            return Ok(());
        }
        match std::str::from_utf8(chunk) {
            Ok(s) => self.consume_str(s),
            Err(err) => {
                if err.error_len().is_some() {
                    return Err(SseError::Utf8(err.to_string()));
                }
                let valid_up_to = err.valid_up_to();
                if valid_up_to > 0 {
                    let s =
                        std::str::from_utf8(&chunk[..valid_up_to]).expect("validated UTF-8 prefix");
                    self.consume_str(s)?;
                }
                let tail = &chunk[valid_up_to..];
                if is_eof {
                    return Err(SseError::Utf8(err.to_string()));
                }
                self.raw_buf[..tail.len()].copy_from_slice(tail);
                self.raw_len = tail.len();
                Ok(())
            }
        }
    }

    fn consume_str(&mut self, mut s: &str) -> Result<(), SseError> {
        while !s.is_empty() {
            if self.pending_cr {
                self.pending_cr = false;
                if let Some(rest) = s.strip_prefix('\n') {
                    s = rest;
                    continue;
                }
            }
            match s.find(['\r', '\n']) {
                Some(idx) => {
                    let piece = &s[..idx];
                    let term = s.as_bytes()[idx];
                    if self.line_buf.is_empty() {
                        self.process_line_str(piece)?;
                    } else {
                        if self.line_buf.len().saturating_add(piece.len()) > self.max_event_bytes {
                            return Err(SseError::FrameTooLarge {
                                limit: self.max_event_bytes,
                            });
                        }
                        self.line_buf.push_str(piece);
                        let mut line = std::mem::take(&mut self.line_buf);
                        let res = self.process_line_str(&line);
                        line.clear();
                        if line.capacity() <= REUSABLE_LINE_BUF_MAX_CAP {
                            self.line_buf = line;
                        }
                        res?;
                    }
                    s = &s[idx + 1..];
                    if term == b'\r' {
                        self.pending_cr = true;
                    }
                }
                None => {
                    if self.line_buf.len().saturating_add(s.len()) > self.max_event_bytes {
                        return Err(SseError::FrameTooLarge {
                            limit: self.max_event_bytes,
                        });
                    }
                    self.line_buf.push_str(s);
                    break;
                }
            }
        }
        Ok(())
    }

    fn process_line_str(&mut self, line: &str) -> Result<(), SseError> {
        if line.len() > self.max_event_bytes {
            return Err(SseError::FrameTooLarge {
                limit: self.max_event_bytes,
            });
        }
        if line.is_empty() {
            if self.has_data {
                if self.data.ends_with('\n') {
                    self.data.pop();
                }
                let event = if self.event_type.is_empty() {
                    "message".to_string()
                } else {
                    std::mem::take(&mut self.event_type)
                };
                self.event_type.clear();
                self.has_data = false;
                let data = std::mem::take(&mut self.data);
                let retry = self.retry.take();
                self.pending_events.push_back(SseEvent {
                    event,
                    data,
                    id: self.last_event_id.clone(),
                    retry,
                });
            } else {
                self.event_type.clear();
                self.retry = None;
            }
            return Ok(());
        }
        if line.starts_with(':') {
            return Ok(());
        }
        let (field, raw_value) = match line.split_once(':') {
            Some((f, v)) => (f, v),
            None => (line, ""),
        };
        let value = raw_value.strip_prefix(' ').unwrap_or(raw_value);
        match field {
            "event" => {
                self.event_type.clear();
                self.event_type.push_str(value);
            }
            "data" => {
                let extra = if self.has_data {
                    value.len().saturating_add(1)
                } else {
                    value.len()
                };
                // Account for the accumulated payload (stored with a trailing `\n` popped on dispatch).
                let current_payload_len =
                    self.data.len().saturating_sub(usize::from(self.has_data));
                if current_payload_len.saturating_add(extra) > self.max_event_bytes {
                    return Err(SseError::FrameTooLarge {
                        limit: self.max_event_bytes,
                    });
                }
                self.has_data = true;
                self.data.push_str(value);
                self.data.push('\n');
            }
            "id" => {
                if !value.contains('\0') {
                    self.last_event_id.clear();
                    self.last_event_id.push_str(value);
                }
            }
            "retry" => {
                if !value.is_empty()
                    && value.bytes().all(|b| b.is_ascii_digit())
                    && let Ok(ms) = value.parse::<u64>()
                {
                    self.retry = Some(Duration::from_millis(ms));
                }
            }
            _ => {}
        }
        Ok(())
    }
}

impl<S, B, E> Stream for SseStream<S>
where
    S: Stream<Item = Result<B, E>>,
    B: AsRef<[u8]>,
    E: std::fmt::Display,
{
    type Item = Result<SseEvent, SseError>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            if let Some(ev) = this.pending_events.pop_front() {
                return Poll::Ready(Some(Ok(ev)));
            }
            if this.eof {
                return Poll::Ready(None);
            }
            match this.inner.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(chunk))) => {
                    if let Err(err) = this.feed_bytes(chunk.as_ref(), false) {
                        this.eof = true;
                        this.clear_partial_buffers();
                        return Poll::Ready(Some(Err(err)));
                    }
                }
                Poll::Ready(Some(Err(err))) => {
                    this.eof = true;
                    this.clear_partial_buffers();
                    return Poll::Ready(Some(Err(SseError::Transport(err.to_string()))));
                }
                Poll::Ready(None) => {
                    this.eof = true;
                    if let Err(err) = this.feed_bytes(&[], true) {
                        this.clear_partial_buffers();
                        return Poll::Ready(Some(Err(err)));
                    }
                    if this.pending_events.is_empty() {
                        return Poll::Ready(None);
                    }
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::{StreamExt, stream};

    async fn collect_chunks<const N: usize>(chunks: [&[u8]; N]) -> Vec<Result<SseEvent, SseError>> {
        let items: Vec<Result<Vec<u8>, &'static str>> =
            chunks.into_iter().map(|c| Ok(c.to_vec())).collect();
        stream::iter(items).sse_events().collect().await
    }

    #[tokio::test]
    async fn strips_utf8_bom_single_and_split_without_panicking() {
        let full = b"\xEF\xBB\xBFevent: job\ndata: hello\n\n";
        let events = collect_chunks([full.as_slice()]).await;
        assert_eq!(events.len(), 1);
        let ev = events[0].as_ref().unwrap();
        assert_eq!(ev.event, "job");
        assert_eq!(ev.data, "hello");

        // Split BOM byte-by-byte across 3 chunks, preceded by an empty chunk.
        let split = collect_chunks([
            b"".as_slice(),
            b"\xEF".as_slice(),
            b"\xBB".as_slice(),
            b"\xBF".as_slice(),
            b"data: after-bom\n\n".as_slice(),
        ])
        .await;
        assert_eq!(split.len(), 1);
        let ev = split[0].as_ref().unwrap();
        assert_eq!(ev.event, "message");
        assert_eq!(ev.data, "after-bom");

        // Non-BOM 2-byte chunk containing a split multi-byte UTF-8 char at stream start.
        let split_start =
            collect_chunks([b":\xD8".as_slice(), b"\xA7\ndata: ok\n\n".as_slice()]).await;
        assert_eq!(split_start.len(), 1);
        assert_eq!(split_start[0].as_ref().unwrap().data, "ok");
    }

    #[tokio::test]
    async fn handles_split_utf8_crlf_comments_multiline_id_and_retry() {
        let arabic =
            "event: job\nid: 42\nretry: 1500\n: keepalive\ndata: خط أول\ndata: خط ثاني\r\n\r\n";
        let bytes = arabic.as_bytes();
        // Split right inside a 2-byte Arabic character and inside \r\n.
        let mid_arabic = bytes
            .iter()
            .position(|&b| b >= 0xC0)
            .expect("multibyte UTF-8 start")
            + 1;
        let cr_pos = bytes.iter().position(|&b| b == b'\r').expect("CR byte") + 1;
        let items: Vec<Result<Vec<u8>, &'static str>> = vec![
            Ok(bytes[..mid_arabic].to_vec()),
            Ok(bytes[mid_arabic..cr_pos].to_vec()),
            Ok(bytes[cr_pos..].to_vec()),
        ];
        let events: Vec<Result<SseEvent, SseError>> =
            stream::iter(items).sse_events().collect().await;
        assert_eq!(events.len(), 1);
        let ev = events[0].as_ref().unwrap();
        assert_eq!(ev.event, "job");
        assert_eq!(ev.id, "42");
        assert_eq!(ev.retry, Some(Duration::from_millis(1500)));
        assert_eq!(ev.data, "خط أول\nخط ثاني");
    }

    #[tokio::test]
    async fn reports_invalid_utf8_and_transport_errors_and_drops_unterminated_tail() {
        let invalid = collect_chunks([b"data: \xFF\xFE\n\n".as_slice()]).await;
        assert!(matches!(invalid.as_slice(), [Err(SseError::Utf8(_))]));

        let truncated_utf8 = collect_chunks([b"data: \xD8".as_slice()]).await;
        assert!(matches!(
            truncated_utf8.as_slice(),
            [Err(SseError::Utf8(_))]
        ));

        let unterminated = collect_chunks([b"data: incomplete".as_slice()]).await;
        assert!(unterminated.is_empty());

        let err_stream = stream::iter([Err::<Vec<u8>, _>("connection reset")]).sse_events();
        let res: Vec<_> = err_stream.collect().await;
        assert!(matches!(
            res.as_slice(),
            [Err(SseError::Transport(msg))] if msg == "connection reset"
        ));
    }

    #[tokio::test]
    async fn preserves_last_event_id_and_ignores_nul_and_empty_events() {
        let payload = b"event: empty\n\nid: 7\ndata: first\n\nid: bad\0id\ndata: second\n\n";
        let events = collect_chunks([payload.as_slice()]).await;
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].as_ref().unwrap().id, "7");
        assert_eq!(events[0].as_ref().unwrap().data, "first");
        assert_eq!(events[1].as_ref().unwrap().id, "7");
        assert_eq!(events[1].as_ref().unwrap().data, "second");
    }

    #[tokio::test]
    async fn enforces_max_event_bytes_across_lines_chunks_and_multiline_data() {
        // Frame within limit succeeds.
        let ok_items: Vec<Result<Vec<u8>, &'static str>> = vec![Ok(b"data: 12345678\n\n".to_vec())];
        let ok: Vec<_> = stream::iter(ok_items)
            .sse_events()
            .with_max_event_bytes(16)
            .collect()
            .await;
        assert_eq!(ok.len(), 1);
        assert_eq!(ok[0].as_ref().unwrap().data, "12345678");

        // Single line exceeding limit fails cleanly with FrameTooLarge.
        let big_line: Vec<Result<Vec<u8>, &'static str>> =
            vec![Ok(b"data: 12345678901234567890\n\n".to_vec())];
        let err1: Vec<_> = stream::iter(big_line)
            .sse_events()
            .with_max_event_bytes(16)
            .collect()
            .await;
        assert_eq!(err1, vec![Err(SseError::FrameTooLarge { limit: 16 })]);

        // Unterminated partial line spread across chunks exceeding limit fails immediately.
        let split_big: Vec<Result<Vec<u8>, &'static str>> = vec![
            Ok(b"data: 12345".to_vec()),
            Ok(b"67890123456".to_vec()),
            Ok(b"\n\n".to_vec()),
        ];
        let err2: Vec<_> = stream::iter(split_big)
            .sse_events()
            .with_max_event_bytes(16)
            .collect()
            .await;
        assert_eq!(err2, vec![Err(SseError::FrameTooLarge { limit: 16 })]);

        // Multi-line data payload exceeding limit fails cleanly.
        let multiline_big: Vec<Result<Vec<u8>, &'static str>> =
            vec![Ok(b"data: 123456789\ndata: 123456789\n\n".to_vec())];
        let err3: Vec<_> = stream::iter(multiline_big)
            .sse_events()
            .with_max_event_bytes(16)
            .collect()
            .await;
        assert_eq!(err3, vec![Err(SseError::FrameTooLarge { limit: 16 })]);
    }
}
