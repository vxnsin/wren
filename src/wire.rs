use std::io;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

pub trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

/// Buffered line protocol over any stream, swappable for STARTTLS.
pub struct Wire {
    io: Box<dyn Io>,
    buf: Vec<u8>,
}

impl Wire {
    pub fn new(io: Box<dyn Io>) -> Self {
        Self { io, buf: Vec::with_capacity(4096) }
    }

    pub fn placeholder() -> Self {
        Self::new(Box::new(tokio::io::duplex(1).0))
    }

    /// Line without CRLF, `None` on EOF.
    pub async fn read_line(&mut self, max: usize) -> io::Result<Option<Vec<u8>>> {
        let mut scanned = 0;
        loop {
            if let Some(i) = self.buf[scanned..].iter().position(|&b| b == b'\n') {
                let end = scanned + i;
                let mut line: Vec<u8> = self.buf.drain(..=end).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                return Ok(Some(line));
            }
            scanned = self.buf.len();
            if self.buf.len() > max {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "line too long"));
            }
            if !self.fill().await? {
                return Ok(None);
            }
        }
    }

    pub async fn read_exact(&mut self, n: usize) -> io::Result<Vec<u8>> {
        while self.buf.len() < n {
            if !self.fill().await? {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
        }
        Ok(self.buf.drain(..n).collect())
    }

    pub async fn read_to_end(&mut self, max: usize) -> io::Result<Vec<u8>> {
        while self.buf.len() <= max && self.fill().await? {}
        Ok(std::mem::take(&mut self.buf))
    }

    async fn fill(&mut self) -> io::Result<bool> {
        let mut tmp = [0u8; 8192];
        let n = self.io.read(&mut tmp).await?;
        self.buf.extend_from_slice(&tmp[..n]);
        Ok(n > 0)
    }

    pub async fn send(&mut self, data: &[u8]) -> io::Result<()> {
        self.io.write_all(data).await?;
        self.io.flush().await
    }

    /// Drops anything buffered, so plaintext sent before a TLS upgrade is never read as encrypted input.
    pub fn into_io(self) -> Box<dyn Io> {
        self.io
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reads_lines_and_exact() {
        let (a, mut b) = tokio::io::duplex(64);
        b.write_all(b"EHLO x\r\nNOOP\nabcdef").await.unwrap();
        drop(b);
        let mut w = Wire::new(Box::new(a));
        assert_eq!(w.read_line(100).await.unwrap().unwrap(), b"EHLO x");
        assert_eq!(w.read_line(100).await.unwrap().unwrap(), b"NOOP");
        assert_eq!(w.read_exact(3).await.unwrap(), b"abc");
        assert!(w.read_line(100).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn rejects_long_lines() {
        let (a, mut b) = tokio::io::duplex(4096);
        b.write_all(&[b'x'; 200]).await.unwrap();
        let mut w = Wire::new(Box::new(a));
        assert!(w.read_line(100).await.is_err());
    }
}
