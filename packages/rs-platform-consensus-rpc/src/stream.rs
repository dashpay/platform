//! Lets people write quotes in a URL as they are, which Tenderdash's documentation does and HTTP
//! forbids.

use std::io;
use std::pin::Pin;
use std::task::{ready, Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

/// A connection whose first line has its quotes escaped. Later requests on the same connection
/// come from programs, which escape them.
pub(crate) struct Lenient {
    stream: TcpStream,
    /// What was read of the first line and not passed on yet.
    waiting: Vec<u8>,
    is_past_first_line: bool,
}

impl Lenient {
    pub(crate) fn new(stream: TcpStream) -> Self {
        Self {
            stream,
            waiting: Vec::new(),
            is_past_first_line: false,
        }
    }
}

/// Escapes the quotes up to the end of the line, which it looks for.
fn escape(bytes: &[u8]) -> (Vec<u8>, bool) {
    let end = bytes.iter().position(|byte| *byte == b'\n');
    let (line, rest) = bytes.split_at(end.unwrap_or(bytes.len()));
    let mut escaped = Vec::with_capacity(bytes.len());
    for byte in line {
        match byte {
            b'"' => escaped.extend(b"%22"),
            byte => escaped.push(*byte),
        }
    }
    escaped.extend(rest);
    (escaped, end.is_some())
}

impl AsyncRead for Lenient {
    fn poll_read(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        buffer: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        let this = self.get_mut();
        if this.waiting.is_empty() {
            if this.is_past_first_line {
                return Pin::new(&mut this.stream).poll_read(context, buffer);
            }
            let mut read = [0; 4096];
            let mut read = ReadBuf::new(&mut read);
            ready!(Pin::new(&mut this.stream).poll_read(context, &mut read))?;
            (this.waiting, this.is_past_first_line) = escape(read.filled());
        }
        let count = this.waiting.len().min(buffer.remaining());
        buffer.put_slice(&this.waiting[..count]);
        this.waiting.drain(..count);
        Poll::Ready(Ok(()))
    }
}

impl AsyncWrite for Lenient {
    fn poll_write(
        self: Pin<&mut Self>,
        context: &mut Context<'_>,
        bytes: &[u8],
    ) -> Poll<io::Result<usize>> {
        Pin::new(&mut self.get_mut().stream).poll_write(context, bytes)
    }

    fn poll_flush(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_flush(context)
    }

    fn poll_shutdown(self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.get_mut().stream).poll_shutdown(context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn should_escape_quotes_in_the_first_line_only() {
        let (escaped, is_whole) = escape(b"GET /tx?hash=\"a\" HTTP/1.1\r\nA: \"b\"\r\n");
        let expected = b"GET /tx?hash=%22a%22 HTTP/1.1\r\nA: \"b\"\r\n";
        assert_eq!((escaped.as_slice(), is_whole), (&expected[..], true));
        assert_eq!(escape(b"GET /\""), (b"GET /%22".to_vec(), false));
    }
}
