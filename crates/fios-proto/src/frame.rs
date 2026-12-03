//! Framing: one compact JSON object per line, `\n`-terminated.
//!
//! Why lines and not length prefixes:
//! - `fios_core::json::to_string` never writes a raw newline (control
//!   characters inside strings are escaped), so a newline can only end a
//!   message. Splitting is unambiguous.
//! - It is the framing fast-ios already speaks everywhere: MCP over stdio is
//!   one JSON-RPC message per line, and `fast-ios events --json`, `watch`
//!   and `heal` print NDJSON. An event can be forwarded to stdout verbatim.
//! - It is debuggable with stock tools:
//!   `socat - UNIX-CONNECT:"$HOME/Library/Application Support/fast-ios/fiosd.sock"`.
//! - Messages are small (the largest is a status listing, a few KB) and rare
//!   next to the simctl and xcodebuild work behind them, so a binary or
//!   length-prefixed encoding would buy nothing measurable.
//!
//! A line longer than [`MAX_FRAME_BYTES`] is refused, so a runaway peer
//! cannot make the daemon buffer without bound. Blank lines are skipped.

use std::io::{BufRead, Write};

use fios_core::FiosError;
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt};

/// The longest line accepted: 16 MiB.
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// One message as a line, newline included.
pub fn encode<T: Serialize + ?Sized>(msg: &T) -> Result<String, FiosError> {
    let mut line = fios_core::json::to_string(msg)?;
    debug_assert!(!line.contains('\n'));
    line.push('\n');
    Ok(line)
}

/// Parses one line (with or without its newline).
pub fn decode<T: DeserializeOwned>(line: &[u8]) -> Result<T, FiosError> {
    let trimmed = trim_newline(line);
    serde_json::from_slice(trimmed).map_err(|e| FiosError::internal(format!("bad message from the other side: {e}")))
}

fn trim_newline(line: &[u8]) -> &[u8] {
    let mut end = line.len();
    while end > 0 && (line[end - 1] == b'\n' || line[end - 1] == b'\r') {
        end -= 1;
    }
    &line[..end]
}

fn too_long() -> FiosError {
    FiosError::internal(format!("message longer than {MAX_FRAME_BYTES} bytes"))
}

/// Writes one message and flushes.
pub async fn write_frame<W, T>(w: &mut W, msg: &T) -> Result<(), FiosError>
where
    W: AsyncWrite + Unpin + ?Sized,
    T: Serialize + ?Sized,
{
    let line = encode(msg)?;
    w.write_all(line.as_bytes()).await?;
    w.flush().await?;
    Ok(())
}

/// Writes a line that is already encoded (from [`encode`]).
pub async fn write_line<W>(w: &mut W, line: &str) -> Result<(), FiosError>
where
    W: AsyncWrite + Unpin + ?Sized,
{
    w.write_all(line.as_bytes()).await?;
    w.flush().await?;
    Ok(())
}

/// Reads lines from an async stream, with the length limit.
pub struct FrameReader<R> {
    inner: R,
    buf: Vec<u8>,
    max: usize,
}

impl<R: AsyncBufRead + Unpin> FrameReader<R> {
    pub fn new(inner: R) -> Self {
        Self { inner, buf: Vec::new(), max: MAX_FRAME_BYTES }
    }

    pub fn with_limit(inner: R, max: usize) -> Self {
        Self { inner, buf: Vec::new(), max }
    }

    /// The next non-blank line without its newline; None at end of stream.
    /// A partial line at end of stream is returned as a line.
    pub async fn next_line(&mut self) -> Result<Option<&[u8]>, FiosError> {
        loop {
            self.buf.clear();
            loop {
                let available = self.inner.fill_buf().await?;
                if available.is_empty() {
                    break;
                }
                match available.iter().position(|b| *b == b'\n') {
                    Some(i) => {
                        if self.buf.len() + i > self.max {
                            return Err(too_long());
                        }
                        self.buf.extend_from_slice(&available[..=i]);
                        self.inner.consume(i + 1);
                        break;
                    }
                    None => {
                        let n = available.len();
                        if self.buf.len() + n > self.max {
                            return Err(too_long());
                        }
                        self.buf.extend_from_slice(available);
                        self.inner.consume(n);
                    }
                }
            }
            if self.buf.is_empty() {
                return Ok(None);
            }
            let line = trim_newline(&self.buf);
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let len = line.len();
            return Ok(Some(&self.buf[..len]));
        }
    }

    /// The next message; None at end of stream.
    pub async fn next<T: DeserializeOwned>(&mut self) -> Result<Option<T>, FiosError> {
        match self.next_line().await? {
            Some(line) => decode(line).map(Some),
            None => Ok(None),
        }
    }

    pub fn into_inner(self) -> R {
        self.inner
    }
}

/// Blocking framing for clients without a tokio runtime (a GPUI thread, a
/// test helper).
pub mod blocking {
    use super::*;

    pub fn write_frame<W: Write + ?Sized, T: Serialize + ?Sized>(w: &mut W, msg: &T) -> Result<(), FiosError> {
        let line = encode(msg)?;
        w.write_all(line.as_bytes())?;
        w.flush()?;
        Ok(())
    }

    /// The next message; None at end of stream.
    pub fn read_frame<R: BufRead, T: DeserializeOwned>(r: &mut R) -> Result<Option<T>, FiosError> {
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let n = std::io::Read::take(&mut *r, MAX_FRAME_BYTES as u64 + 1).read_until(b'\n', &mut buf)?;
            if n == 0 {
                return Ok(None);
            }
            if buf.len() > MAX_FRAME_BYTES {
                return Err(too_long());
            }
            if trim_newline(&buf).iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            return decode(&buf).map(Some);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    #[test]
    fn encoded_lines_never_contain_inner_newlines() {
        let v = json!({"message": "two\nlines\r\tand \u{1} control", "path": "/a/b"});
        let line = encode(&v).unwrap();
        assert_eq!(line.matches('\n').count(), 1);
        assert!(line.ends_with('\n'));
        assert!(line.contains("/a/b"), "slashes stay unescaped");
        let back: Value = decode(line.as_bytes()).unwrap();
        assert_eq!(back, v);
    }

    #[tokio::test]
    async fn reader_splits_lines_and_skips_blanks() {
        let data = b"{\"a\":1}\n\n  \n{\"b\":2}\r\n{\"c\":3}".to_vec();
        let mut r = FrameReader::new(tokio::io::BufReader::with_capacity(3, &data[..]));
        let a: Value = r.next().await.unwrap().unwrap();
        let b: Value = r.next().await.unwrap().unwrap();
        let c: Value = r.next().await.unwrap().unwrap();
        assert_eq!((a["a"].as_i64(), b["b"].as_i64(), c["c"].as_i64()), (Some(1), Some(2), Some(3)));
        assert!(r.next::<Value>().await.unwrap().is_none());
    }

    #[tokio::test]
    async fn reader_refuses_huge_lines() {
        let data = [b'x'; 100];
        let mut r = FrameReader::with_limit(&data[..], 10);
        assert!(r.next_line().await.is_err());
    }

    #[test]
    fn blocking_round_trip() {
        let mut out = Vec::new();
        blocking::write_frame(&mut out, &json!({"x": [1, 2]})).unwrap();
        blocking::write_frame(&mut out, &json!({"y": null})).unwrap();
        let mut cursor = std::io::Cursor::new(out);
        let x: Value = blocking::read_frame(&mut cursor).unwrap().unwrap();
        let y: Value = blocking::read_frame(&mut cursor).unwrap().unwrap();
        assert_eq!(x["x"][1], 2);
        assert!(y["y"].is_null());
        assert!(blocking::read_frame::<_, Value>(&mut cursor).unwrap().is_none());
    }
}
