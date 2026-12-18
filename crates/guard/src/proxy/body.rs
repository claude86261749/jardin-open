//! Bodies: streamed through untouched, except the two the policy reads (setUserSettings
//! requests and fetchUserInfo answers), which are read up to [`BODY_CAP`] and decoded on a
//! copy. A body over the cap, or in an encoding the guard can't read, is "can't read it": the
//! guard refuses rather than guesses.
//!
//! Also [`Prefixed`]: a stream with bytes put back in front, to look at a tunnel's first byte
//! (TLS or plain HTTP) and still hand the whole stream on.

use std::io::{self, Read};
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::{Buf, Bytes};
use http::HeaderMap;
use http::header::{CONTENT_ENCODING, CONTENT_LENGTH, TRANSFER_ENCODING};
use http_body_util::combinators::BoxBody;
use http_body_util::{BodyExt, Empty, Full, LengthLimitError, Limited};
use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};

/// The most of a body the guard reads, before and after decoding.
pub const BODY_CAP: usize = 1 << 20;

pub(crate) type BoxError = Box<dyn std::error::Error + Send + Sync>;
pub(crate) type ProxyBody = BoxBody<Bytes, BoxError>;

pub(crate) fn full(b: impl Into<Bytes>) -> ProxyBody {
    Full::new(b.into()).map_err(|e| match e {}).boxed()
}

pub(crate) fn empty() -> ProxyBody {
    Empty::new().map_err(|e| match e {}).boxed()
}

/// Whether a message has a body (a non-zero length, or a transfer coding).
pub(crate) fn has_body(h: &HeaderMap) -> bool {
    h.contains_key(TRANSFER_ENCODING) || declared_len(h).is_some_and(|n| n > 0)
}

pub(crate) fn declared_len(h: &HeaderMap) -> Option<u64> {
    h.get(CONTENT_LENGTH)?.to_str().ok()?.trim().parse().ok()
}

/// What reading a body to the cap found.
pub(crate) enum Capped {
    /// The whole body, as it came.
    Whole(Bytes),
    /// It's longer than the cap.
    TooLarge,
    /// The stream failed.
    Failed(String),
}

pub(crate) async fn read_capped<B>(body: B) -> Capped
where
    B: hyper::body::Body<Data = Bytes>,
    B::Error: Into<BoxError>,
{
    match Limited::new(body, BODY_CAP).collect().await {
        Ok(c) => Capped::Whole(c.to_bytes()),
        Err(e) if e.downcast_ref::<LengthLimitError>().is_some() => Capped::TooLarge,
        Err(e) => Capped::Failed(e.to_string()),
    }
}

/// A body's content, its Content-Encoding undone (as mitmproxy's `get_content()` did), on a
/// copy: what's forwarded is the body as it came. An error when it can't be decoded, or is
/// over the cap once decoded.
pub(crate) fn decoded(h: &HeaderMap, raw: &Bytes) -> Result<Bytes, String> {
    let mut codings: Vec<String> = Vec::new();
    for v in h.get_all(CONTENT_ENCODING) {
        let v = v
            .to_str()
            .map_err(|_| "an unreadable Content-Encoding".to_string())?;
        codings.extend(
            v.split(',')
                .map(|c| c.trim().to_ascii_lowercase())
                .filter(|c| !c.is_empty()),
        );
    }
    let mut data = raw.clone();
    // Applied in the order listed, so undone from the last.
    for c in codings.iter().rev() {
        data = match c.as_str() {
            "identity" => data,
            "gzip" | "x-gzip" => bounded(flate2::read::MultiGzDecoder::new(&data[..]))?,
            "deflate" => {
                // zlib as the standard says, or raw deflate as some servers send.
                bounded(flate2::read::ZlibDecoder::new(&data[..]))
                    .or_else(|_| bounded(flate2::read::DeflateDecoder::new(&data[..])))?
            }
            "br" => bounded(brotli_decompressor::Decompressor::new(&data[..], 4096))?,
            "zstd" => bounded(
                ruzstd::decoding::StreamingDecoder::new(&data[..])
                    .map_err(|e| format!("zstd: {e}"))?,
            )?,
            other => return Err(format!("the encoding {other:?}")),
        };
    }
    Ok(data)
}

fn bounded(r: impl Read) -> Result<Bytes, String> {
    let mut out = Vec::new();
    r.take(BODY_CAP as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| format!("can't decode it: {e}"))?;
    if out.len() > BODY_CAP {
        return Err("over 1 MiB once decoded".into());
    }
    Ok(out.into())
}

/// A stream with `prefix` read first.
pub(crate) struct Prefixed<T> {
    prefix: Bytes,
    inner: T,
}

impl<T> Prefixed<T> {
    pub(crate) fn new(prefix: impl Into<Bytes>, inner: T) -> Self {
        Self {
            prefix: prefix.into(),
            inner,
        }
    }
}

impl<T: AsyncRead + Unpin> AsyncRead for Prefixed<T> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        if !self.prefix.is_empty() {
            let n = self.prefix.len().min(buf.remaining());
            buf.put_slice(&self.prefix[..n]);
            self.prefix.advance(n);
            return Poll::Ready(Ok(()));
        }
        Pin::new(&mut self.inner).poll_read(cx, buf)
    }
}

impl<T: AsyncWrite + Unpin> AsyncWrite for Prefixed<T> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        data: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write(cx, data)
    }
    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }
    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
    fn poll_write_vectored(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        bufs: &[io::IoSlice<'_>],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.inner).poll_write_vectored(cx, bufs)
    }
    fn is_write_vectored(&self) -> bool {
        self.inner.is_write_vectored()
    }
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use http::HeaderValue;

    use super::*;

    #[test]
    fn decoding() {
        let text = br#"{"userSettings":{}}"#;
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        gz.write_all(text).unwrap();
        let gz = Bytes::from(gz.finish().unwrap());
        let mut h = HeaderMap::new();
        assert_eq!(decoded(&h, &Bytes::from_static(text)).unwrap(), &text[..]);
        h.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        assert_eq!(decoded(&h, &gz).unwrap(), &text[..]);
        h.insert(CONTENT_ENCODING, HeaderValue::from_static("compress"));
        assert!(decoded(&h, &gz).is_err());
        // A small body that decodes to more than the cap is refused, not read.
        let mut bomb = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        bomb.write_all(&vec![b' '; BODY_CAP + 10]).unwrap();
        let bomb = Bytes::from(bomb.finish().unwrap());
        h.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        assert!(bomb.len() < BODY_CAP);
        assert!(decoded(&h, &bomb).unwrap_err().contains("over 1 MiB"));
    }

    #[tokio::test]
    async fn capped() {
        assert!(
            matches!(read_capped(Full::new(Bytes::from(vec![0u8; BODY_CAP]))).await, Capped::Whole(b) if b.len() == BODY_CAP)
        );
        assert!(matches!(
            read_capped(Full::new(Bytes::from(vec![0u8; BODY_CAP + 1]))).await,
            Capped::TooLarge
        ));
    }

    #[tokio::test]
    async fn prefixed() {
        use tokio::io::AsyncReadExt;
        let mut p = Prefixed::new(Bytes::from_static(b"ab"), &b"cd"[..]);
        let mut s = String::new();
        p.read_to_string(&mut s).await.unwrap();
        assert_eq!(s, "abcd");
    }
}
