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
    raw_buf: Vec<u8>,
    line_buf: String,
    checked_bom: bool,
    pending_cr: bool,
    eof: bool,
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
            raw_buf: Vec::new(),
            line_buf: String::new(),
            checked_bom: false,
            pending_cr: false,
            eof: false,
            pending_events: VecDeque::new(),
            event_type: String::new(),
            data: String::new(),
            has_data: false,
            last_event_id: String::new(),
            retry: None,
        }
    }

    fn strip_leading_bom(&mut self, is_eof: bool) -> bool {
        if self.checked_bom {
            return true;
        }
        if self.raw_buf.is_empty() {
            if is_eof {
                self.checked_bom = true;
            }
            return is_eof;
        }
        if self.raw_buf.len() < UTF8_BOM.len() && !is_eof {
            // Only wait for more bytes while the prefix still matches UTF-8 BOM.
            if UTF8_BOM.starts_with(&self.raw_buf) {
                return false;
            }
            self.checked_bom = true;
            return true;
        }
        self.checked_bom = true;
        if self.raw_buf.starts_with(&UTF8_BOM) {
            self.raw_buf.drain(..UTF8_BOM.len());
        }
        true
    }

    fn feed_bytes(&mut self, chunk: &[u8], is_eof: bool) -> Result<(), SseError> {
        if !chunk.is_empty() {
            self.raw_buf.extend_from_slice(chunk);
        }
        if !self.strip_leading_bom(is_eof) {
            return Ok(());
        }
        if self.raw_buf.is_empty() {
            return Ok(());
        }

        let valid_len = match std::str::from_utf8(&self.raw_buf) {
            Ok(_) => self.raw_buf.len(),
            Err(err) => {
                if err.error_len().is_some() || is_eof {
                    return Err(SseError::Utf8(err.to_string()));
                }
                err.valid_up_to()
            }
        };
        if valid_len == 0 {
            return Ok(());
        }
        let decoded: String = std::str::from_utf8(&self.raw_buf[..valid_len])
            .expect("prefix validated above")
            .to_owned();
        self.raw_buf.drain(..valid_len);
        self.consume_str(&decoded);
        Ok(())
    }

    fn consume_str(&mut self, mut s: &str) {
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
                    self.line_buf.push_str(&s[..idx]);
                    let term = s.as_bytes()[idx];
                    self.process_line();
                    s = &s[idx + 1..];
                    if term == b'\r' {
                        self.pending_cr = true;
                    }
                }
                None => {
                    self.line_buf.push_str(s);
                    break;
                }
            }
        }
    }

    fn process_line(&mut self) {
        let line = std::mem::take(&mut self.line_buf);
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
            return;
        }
        if line.starts_with(':') {
            return;
        }
        let (field, raw_value) = match line.split_once(':') {
            Some((f, v)) => (f, v),
            None => (line.as_str(), ""),
        };
        let value = raw_value.strip_prefix(' ').unwrap_or(raw_value);
        match field {
            "event" => {
                self.event_type.clear();
                self.event_type.push_str(value);
            }
            "data" => {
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
                        return Poll::Ready(Some(Err(err)));
                    }
                }
                Poll::Ready(Some(Err(err))) => {
                    this.eof = true;
                    return Poll::Ready(Some(Err(SseError::Transport(err.to_string()))));
                }
                Poll::Ready(None) => {
                    this.eof = true;
                    if let Err(err) = this.feed_bytes(&[], true) {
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

        // Split BOM byte-by-byte across 3 chunks.
        let split = collect_chunks([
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
}
