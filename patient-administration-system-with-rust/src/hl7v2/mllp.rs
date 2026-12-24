//! MLLP (Minimal Lower Layer Protocol) framing primitives for HL7 v2.
//!
//! Every MLLP frame on the wire looks like:
//!
//! ```text
//!   <SB><payload><EB><CR>
//!   SB = 0x0B (vertical tab)
//!   EB = 0x1C (file separator)
//!   CR = 0x0D
//! ```
//!
//! This module provides the byte-level read/write helpers; the higher-level
//! TCP listener that uses them lives in [`crate::hl7v2::listener`].

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{Error, Result};

/// Start-of-block byte.
pub const SB: u8 = 0x0B;
/// End-of-block byte.
pub const EB: u8 = 0x1C;
/// Carriage return (the byte that follows EB).
pub const CR: u8 = 0x0D;

/// Cap on frame payload size to keep a misbehaving sender from exhausting
/// memory. 1 MiB is far above any realistic ADT message.
pub(crate) const MAX_FRAME_BYTES: usize = 1024 * 1024;

/// What [`read_frame_checked`] read.
#[derive(Debug, PartialEq, Eq)]
pub enum Frame {
    /// One message's bytes, between `SB` and `EB CR`.
    Message(Vec<u8>),
    /// The peer closed the connection between frames.
    Closed,
    /// The frame grew past the 1 MiB limit: answer with an AE and close (NFR-31).
    TooLarge,
    /// Something other than whitespace came before `SB`: not an MLLP client (an HTTP probe, a port scan).
    /// Close without an answer.
    NotMllp,
}

/// Read one MLLP frame, telling apart what the listener must answer (NFR-31, HUB-3). Carriage returns, line
/// feeds and spaces before `SB` are skipped, as many senders send them between frames; any other byte means the
/// peer does not speak MLLP.
pub async fn read_frame_checked<R: AsyncReadExt + Unpin>(r: &mut R) -> Result<Frame> {
    let mut buf = [0u8; 1];
    loop {
        match r.read(&mut buf).await {
            Ok(0) => return Ok(Frame::Closed),
            Ok(_) if buf[0] == SB => break,
            Ok(_) if matches!(buf[0], b'\r' | b'\n' | b' ' | b'\t') => {}
            Ok(_) => return Ok(Frame::NotMllp),
            Err(e) => return Err(Error::Streaming(format!("MLLP read SB: {e}"))),
        }
    }
    let mut payload = Vec::with_capacity(512);
    loop {
        if payload.len() >= MAX_FRAME_BYTES {
            return Ok(Frame::TooLarge);
        }
        let mut byte = [0u8; 1];
        match r.read(&mut byte).await {
            Ok(0) => return Err(Error::Streaming("MLLP read: EOF before EB".to_string())),
            Ok(_) => {}
            Err(e) => return Err(Error::Streaming(format!("MLLP read body: {e}"))),
        }
        if byte[0] == EB {
            let mut cr = [0u8; 1];
            match r.read(&mut cr).await {
                Ok(0) => return Err(Error::Streaming("MLLP read: EOF before CR".to_string())),
                Ok(_) => {}
                Err(e) => return Err(Error::Streaming(format!("MLLP read CR: {e}"))),
            }
            if cr[0] != CR {
                return Err(Error::Streaming(format!(
                    "MLLP frame ended with EB {:#04x} (expected CR 0x0D)",
                    cr[0]
                )));
            }
            return Ok(Frame::Message(payload));
        }
        payload.push(byte[0]);
    }
}

/// Read one MLLP frame from `r`. Returns `Ok(None)` on a clean EOF (peer
/// closed the connection without starting a frame). Returns the payload
/// bytes (i.e. the content *between* `SB` and `EB CR`) on success.
///
/// The reader is consumed byte-by-byte — fine for ADT-sized messages, where
/// the throughput cost is dominated by network I/O, not framing.
pub async fn read_frame<R: AsyncReadExt + Unpin>(r: &mut R) -> Result<Option<Vec<u8>>> {
    // Skip any noise bytes before SB. A clean EOF here = no frame at all.
    let mut buf = [0u8; 1];
    loop {
        match r.read(&mut buf).await {
            Ok(0) => return Ok(None),
            Ok(_) => {
                if buf[0] == SB {
                    break;
                }
                // Anything other than SB before the frame starts is a
                // protocol violation. Many real-world senders preface frames
                // with stray CRLFs though, so we silently skip non-SB bytes.
            }
            Err(e) => return Err(Error::Streaming(format!("MLLP read SB: {e}"))),
        }
    }

    let mut payload = Vec::with_capacity(512);
    loop {
        if payload.len() >= MAX_FRAME_BYTES {
            return Err(Error::Streaming(format!(
                "MLLP frame exceeds {MAX_FRAME_BYTES} bytes"
            )));
        }
        let mut byte = [0u8; 1];
        match r.read(&mut byte).await {
            Ok(0) => {
                return Err(Error::Streaming("MLLP read: EOF before EB".to_string()));
            }
            Ok(_) => {}
            Err(e) => return Err(Error::Streaming(format!("MLLP read body: {e}"))),
        }
        if byte[0] == EB {
            // Expect CR immediately after EB.
            let mut cr = [0u8; 1];
            match r.read(&mut cr).await {
                Ok(0) => {
                    return Err(Error::Streaming("MLLP read: EOF before CR".to_string()));
                }
                Ok(_) => {}
                Err(e) => return Err(Error::Streaming(format!("MLLP read CR: {e}"))),
            }
            if cr[0] != CR {
                return Err(Error::Streaming(format!(
                    "MLLP frame ended with EB {:#04x} (expected CR 0x0D)",
                    cr[0]
                )));
            }
            return Ok(Some(payload));
        }
        payload.push(byte[0]);
    }
}

/// Write one MLLP frame (`SB <payload> EB CR`) to `w` and flush.
pub async fn write_frame<W: AsyncWriteExt + Unpin>(w: &mut W, payload: &[u8]) -> Result<()> {
    w.write_all(&[SB])
        .await
        .map_err(|e| Error::Streaming(format!("MLLP write SB: {e}")))?;
    w.write_all(payload)
        .await
        .map_err(|e| Error::Streaming(format!("MLLP write body: {e}")))?;
    w.write_all(&[EB, CR])
        .await
        .map_err(|e| Error::Streaming(format!("MLLP write EB CR: {e}")))?;
    w.flush()
        .await
        .map_err(|e| Error::Streaming(format!("MLLP flush: {e}")))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[tokio::test]
    async fn test_checked_read_tells_apart_message_close_oversize_and_not_mllp() {
        let mut ok = Cursor::new(b"\r\n \x0bMSH|x\x1c\r".to_vec());
        assert_eq!(
            read_frame_checked(&mut ok).await.unwrap(),
            Frame::Message(b"MSH|x".to_vec())
        );
        let mut closed = Cursor::new(b"\r\n".to_vec());
        assert_eq!(
            read_frame_checked(&mut closed).await.unwrap(),
            Frame::Closed
        );
        let mut http = Cursor::new(b"GET / HTTP/1.1\r\n\r\n".to_vec());
        assert_eq!(read_frame_checked(&mut http).await.unwrap(), Frame::NotMllp);
        let mut big = vec![SB];
        big.extend(std::iter::repeat_n(b'x', MAX_FRAME_BYTES + 10));
        assert_eq!(
            read_frame_checked(&mut Cursor::new(big)).await.unwrap(),
            Frame::TooLarge
        );
    }

    #[tokio::test]
    async fn test_read_frame_happy_path() {
        let bytes = b"\x0bMSH|^~\\&|...\x1c\x0d";
        let mut r = Cursor::new(bytes.to_vec());
        let payload = read_frame(&mut r).await.expect("read").expect("Some");
        assert_eq!(payload, b"MSH|^~\\&|...");
    }

    #[tokio::test]
    async fn test_read_frame_returns_none_on_clean_eof() {
        let mut r: Cursor<Vec<u8>> = Cursor::new(Vec::new());
        let res = read_frame(&mut r).await.expect("read");
        assert!(res.is_none());
    }

    #[tokio::test]
    async fn test_read_frame_skips_noise_bytes_before_sb() {
        // Real-world senders sometimes precede the frame with a CR/LF.
        let bytes = b"\r\n\x0bABC\x1c\x0d";
        let mut r = Cursor::new(bytes.to_vec());
        let payload = read_frame(&mut r).await.expect("read").expect("Some");
        assert_eq!(payload, b"ABC");
    }

    #[tokio::test]
    async fn test_read_frame_errors_on_missing_eb() {
        let bytes = b"\x0bABCDEF"; // truncated, no EB
        let mut r = Cursor::new(bytes.to_vec());
        assert!(read_frame(&mut r).await.is_err());
    }

    #[tokio::test]
    async fn test_read_frame_errors_on_eb_without_cr() {
        let bytes = b"\x0bABC\x1cX";
        let mut r = Cursor::new(bytes.to_vec());
        assert!(read_frame(&mut r).await.is_err());
    }

    #[tokio::test]
    async fn test_write_frame_round_trip() {
        let mut buf = Vec::new();
        write_frame(&mut buf, b"MSH|^~\\&|sample")
            .await
            .expect("write");
        // SB + body + EB + CR.
        assert_eq!(buf.first().copied(), Some(SB));
        assert_eq!(buf[buf.len() - 2], EB);
        assert_eq!(*buf.last().unwrap(), CR);
        // Round-trip back through read_frame.
        let mut r = Cursor::new(buf);
        let payload = read_frame(&mut r).await.expect("read").expect("Some");
        assert_eq!(payload, b"MSH|^~\\&|sample");
    }

    #[tokio::test]
    async fn test_two_frames_back_to_back() {
        let mut buf = Vec::new();
        write_frame(&mut buf, b"FIRST").await.unwrap();
        write_frame(&mut buf, b"SECOND").await.unwrap();
        let mut r = Cursor::new(buf);
        let a = read_frame(&mut r).await.unwrap().unwrap();
        let b = read_frame(&mut r).await.unwrap().unwrap();
        let eof = read_frame(&mut r).await.unwrap();
        assert_eq!(a, b"FIRST");
        assert_eq!(b, b"SECOND");
        assert!(eof.is_none());
    }

    struct FailAfterReader {
        data: Vec<u8>,
        pos: usize,
        fail_at_call: usize,
        calls: usize,
    }

    impl tokio::io::AsyncRead for FailAfterReader {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            let call = self.calls;
            self.calls += 1;
            if call == self.fail_at_call {
                return std::task::Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "read failed",
                )));
            }
            if self.pos < self.data.len() && buf.remaining() > 0 {
                let b = self.data[self.pos];
                self.pos += 1;
                buf.put_slice(&[b]);
            }
            std::task::Poll::Ready(Ok(()))
        }
    }

    struct FailWriter {
        fail_write_at: Option<usize>,
        writes: usize,
        fail_flush: bool,
    }

    impl tokio::io::AsyncWrite for FailWriter {
        fn poll_write(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &[u8],
        ) -> std::task::Poll<std::io::Result<usize>> {
            let w = self.writes;
            self.writes += 1;
            if self.fail_write_at == Some(w) {
                return std::task::Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "write failed",
                )));
            }
            std::task::Poll::Ready(Ok(buf.len()))
        }

        fn poll_flush(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            if self.fail_flush {
                return std::task::Poll::Ready(Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "flush failed",
                )));
            }
            std::task::Poll::Ready(Ok(()))
        }

        fn poll_shutdown(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn test_read_and_write_error_and_truncation_paths() {
        // read_frame_checked: EOF before EB, EOF before CR, bad CR byte.
        assert!(
            read_frame_checked(&mut Cursor::new(vec![SB, b'A']))
                .await
                .is_err()
        );
        assert!(
            read_frame_checked(&mut Cursor::new(vec![SB, b'A', EB]))
                .await
                .is_err()
        );
        assert!(
            read_frame_checked(&mut Cursor::new(vec![SB, b'A', EB, b'X']))
                .await
                .is_err()
        );

        // read_frame: EOF before CR, oversized frame.
        assert!(
            read_frame(&mut Cursor::new(vec![SB, b'A', EB]))
                .await
                .is_err()
        );
        let mut oversized = vec![SB];
        oversized.extend(std::iter::repeat_n(b'A', MAX_FRAME_BYTES + 1));
        assert!(read_frame(&mut Cursor::new(oversized)).await.is_err());

        // I/O errors at SB (call 0), body (call 1), and CR (call 3) for both readers.
        let frame = vec![SB, b'A', EB, CR];
        for fail_at in [0, 1, 3] {
            let mut r1 = FailAfterReader {
                data: frame.clone(),
                pos: 0,
                fail_at_call: fail_at,
                calls: 0,
            };
            assert!(read_frame_checked(&mut r1).await.is_err());
            let mut r2 = FailAfterReader {
                data: frame.clone(),
                pos: 0,
                fail_at_call: fail_at,
                calls: 0,
            };
            assert!(read_frame(&mut r2).await.is_err());
        }

        // write_frame I/O errors at SB, body, EB+CR, and flush.
        for fail_at in [0, 1, 2] {
            let mut w = FailWriter {
                fail_write_at: Some(fail_at),
                writes: 0,
                fail_flush: false,
            };
            assert!(write_frame(&mut w, b"MSH|x").await.is_err());
        }
        let mut wf = FailWriter {
            fail_write_at: None,
            writes: 0,
            fail_flush: true,
        };
        assert!(write_frame(&mut wf, b"MSH|x").await.is_err());
    }
}
