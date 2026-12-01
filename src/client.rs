use std::time::Duration;

use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::wire::{Io, Wire};
use crate::{mime, util};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TlsMode {
    Implicit,
    Required,
    Opportunistic,
    Off,
}

pub struct Target {
    pub host: String,
    pub port: u16,
    pub tls: TlsMode,
    pub verify: bool,
    pub auth: Option<(String, String)>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Sent,
    Temp(String),
    Perm(String),
}

#[derive(Debug)]
pub struct Failure {
    pub perm: bool,
    pub tls: bool,
    pub msg: String,
}

fn temp(msg: impl Into<String>) -> Failure {
    Failure { perm: false, tls: false, msg: msg.into() }
}

fn by_code(code: u16, text: &str, stage: &str) -> Failure {
    Failure { perm: code >= 500, tls: false, msg: format!("{stage}: {code} {text}") }
}

async fn reply(w: &mut Wire) -> Result<(u16, String), Failure> {
    let mut text = String::new();
    loop {
        let line = w.read_line(8192).await.map_err(|e| temp(e.to_string()))?.ok_or_else(|| temp("connection closed"))?;
        let s = String::from_utf8_lossy(&line);
        let code: u16 = s.get(..3).and_then(|c| c.parse().ok()).ok_or_else(|| temp(format!("bad reply: {s}")))?;
        if !text.is_empty() {
            text.push(' ');
        }
        text.push_str(s.get(4..).unwrap_or("").trim());
        if s.as_bytes().get(3) != Some(&b'-') {
            return Ok((code, text));
        }
    }
}

async fn cmd(w: &mut Wire, line: &str) -> Result<(u16, String), Failure> {
    w.send(format!("{line}\r\n").as_bytes()).await.map_err(|e| temp(e.to_string()))?;
    reply(w).await
}

async fn ehlo(w: &mut Wire, helo: &str) -> Result<Vec<String>, Failure> {
    let (code, text) = cmd(w, &format!("EHLO {helo}")).await?;
    if code == 250 {
        return Ok(text.split(' ').map(|s| s.to_ascii_uppercase()).collect());
    }
    let (code, text) = cmd(w, &format!("HELO {helo}")).await?;
    if code != 250 {
        return Err(by_code(code, &text, "HELO"));
    }
    Ok(Vec::new())
}

async fn wrap(io: Box<dyn Io>, t: &Target) -> Result<Box<dyn Io>, Failure> {
    let name = rustls::pki_types::ServerName::try_from(t.host.clone()).map_err(|_| temp("bad host name"))?;
    let s = TlsConnector::from(crate::tls::client_config(t.verify)).connect(name, io).await.map_err(|e| Failure {
        perm: false,
        tls: true,
        msg: format!("tls with {}: {e}", t.host),
    })?;
    Ok(Box::new(s))
}

/// One SMTP transaction. Per-recipient results, or a failure for the whole message.
pub async fn send(t: &Target, helo: &str, from: &str, rcpts: &[String], data: &[u8]) -> Result<Vec<Outcome>, Failure> {
    match tokio::time::timeout(Duration::from_secs(600), transaction(t, helo, from, rcpts, data)).await {
        Ok(r) => r,
        Err(_) => Err(temp(format!("{} timed out", t.host))),
    }
}

async fn transaction(t: &Target, helo: &str, from: &str, rcpts: &[String], data: &[u8]) -> Result<Vec<Outcome>, Failure> {
    let tcp = tokio::time::timeout(Duration::from_secs(30), TcpStream::connect((t.host.as_str(), t.port)))
        .await
        .map_err(|_| temp(format!("connecting to {}:{} timed out", t.host, t.port)))?
        .map_err(|e| temp(format!("connecting to {}:{}: {e}", t.host, t.port)))?;
    let mut io: Box<dyn Io> = Box::new(tcp);
    let mut tls = false;
    if t.tls == TlsMode::Implicit {
        io = wrap(io, t).await?;
        tls = true;
    }
    let mut w = Wire::new(io);
    let (code, text) = reply(&mut w).await?;
    if code != 220 {
        return Err(by_code(code, &text, "greeting"));
    }
    let mut caps = ehlo(&mut w, helo).await?;
    if !tls && matches!(t.tls, TlsMode::Required | TlsMode::Opportunistic) && caps.iter().any(|c| c == "STARTTLS") {
        let (code, text) = cmd(&mut w, "STARTTLS").await?;
        if code == 220 {
            w = Wire::new(wrap(w.into_io(), t).await?);
            tls = true;
            caps = ehlo(&mut w, helo).await?;
        } else if t.tls == TlsMode::Required {
            return Err(by_code(code, &text, "STARTTLS"));
        }
    }
    if t.tls == TlsMode::Required && !tls {
        return Err(temp(format!("{} offers no STARTTLS", t.host)));
    }
    if let Some((user, pass)) = &t.auth {
        let (code, text) = if caps.iter().any(|c| c == "PLAIN") || !caps.iter().any(|c| c == "LOGIN") {
            cmd(&mut w, &format!("AUTH PLAIN {}", util::b64_encode(format!("\0{user}\0{pass}").as_bytes()))).await?
        } else {
            cmd(&mut w, "AUTH LOGIN").await?;
            cmd(&mut w, &util::b64_encode(user.as_bytes())).await?;
            cmd(&mut w, &util::b64_encode(pass.as_bytes())).await?
        };
        if code != 235 {
            return Err(Failure { perm: false, tls: false, msg: format!("login at {} failed: {code} {text}", t.host) });
        }
    }
    let size = if caps.iter().any(|c| c == "SIZE") { format!(" SIZE={}", data.len()) } else { String::new() };
    let (code, text) = cmd(&mut w, &format!("MAIL FROM:<{from}>{size}")).await?;
    if code != 250 {
        return Err(by_code(code, &text, "MAIL FROM"));
    }
    let mut outcomes = Vec::with_capacity(rcpts.len());
    for r in rcpts {
        let (code, text) = cmd(&mut w, &format!("RCPT TO:<{r}>")).await?;
        outcomes.push(match code {
            250 | 251 => Outcome::Sent,
            c if c >= 500 => Outcome::Perm(format!("{code} {text}")),
            _ => Outcome::Temp(format!("{code} {text}")),
        });
    }
    if !outcomes.iter().any(|o| *o == Outcome::Sent) {
        let _ = cmd(&mut w, "QUIT").await;
        return Ok(outcomes);
    }
    let (code, text) = cmd(&mut w, "DATA").await?;
    if code != 354 {
        return Err(by_code(code, &text, "DATA"));
    }
    let mut body = mime::dot_stuff(data);
    body.extend_from_slice(b".\r\n");
    w.send(&body).await.map_err(|e| temp(e.to_string()))?;
    let (code, text) = reply(&mut w).await?;
    if code != 250 {
        return Err(by_code(code, &text, "end of data"));
    }
    let _ = cmd(&mut w, "QUIT").await;
    Ok(outcomes)
}
