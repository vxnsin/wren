use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;
use tokio::time::timeout;

use crate::app::{App, Resolve, Stats, Target};
use crate::delivery::{self, Envelope, Refused};
use crate::settings::RelayMode;
use crate::wire::{Io, Wire};
use crate::{VERSION, util};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    /// Port 25: mail from other servers, login optional.
    Mx,
    /// Port 587: own clients, STARTTLS then login.
    Submission,
    /// Port 465: own clients over TLS from the first byte.
    Implicit,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Mx => "smtp",
            Kind::Submission => "submission",
            Kind::Implicit => "smtps",
        }
    }
}

pub async fn serve(app: Arc<App>, listener: TcpListener, kind: Kind, limit: Arc<Semaphore>) {
    loop {
        let (stream, peer) = match listener.accept().await {
            Ok(x) => x,
            Err(e) => {
                crate::warn!("accept failed: {e}");
                tokio::time::sleep(Duration::from_millis(100)).await;
                continue;
            }
        };
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            tokio::spawn(async move {
                let mut s = stream;
                let _ = s.write_all(b"421 4.3.2 Too many connections, try again later\r\n").await;
            });
            continue;
        };
        let app = app.clone();
        tokio::spawn(async move {
            let _permit = permit;
            handle(app, stream, peer, kind).await;
        });
    }
}

struct Session {
    app: Arc<App>,
    wire: Wire,
    peer: SocketAddr,
    kind: Kind,
    tls: bool,
    helo: Option<String>,
    esmtp: bool,
    user: Option<String>,
    from: Option<String>,
    targets: Vec<Target>,
    rcpt_count: usize,
    auth_fails: u32,
}

async fn handle(app: Arc<App>, stream: TcpStream, peer: SocketAddr, kind: Kind) {
    let _ = stream.set_nodelay(true);
    Stats::bump(&app.stats.connections);
    let mut io: Box<dyn Io> = Box::new(stream);
    let mut tls = false;
    if kind == Kind::Implicit {
        let Some(acceptor) = app.tls.clone() else { return };
        match timeout(Duration::from_secs(30), acceptor.accept(io)).await {
            Ok(Ok(s)) => {
                io = Box::new(s);
                tls = true;
            }
            _ => return,
        }
    }
    let mut s = Session {
        app,
        wire: Wire::new(io),
        peer,
        kind,
        tls,
        helo: None,
        esmtp: false,
        user: None,
        from: None,
        targets: Vec::new(),
        rcpt_count: 0,
        auth_fails: 0,
    };
    if let Err(e) = s.run().await {
        crate::debug!("{peer}: {e}");
    }
}

fn parse_path<'a>(arg: &'a str, prefix: &str) -> Option<(String, &'a str)> {
    let head = arg.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(prefix) {
        return None;
    }
    let rest = arg[prefix.len()..].trim_start().strip_prefix('<')?;
    let end = rest.find('>')?;
    let mut addr = &rest[..end];
    if addr.starts_with('@') {
        addr = addr.split_once(':').map(|x| x.1).unwrap_or("");
    }
    Some((addr.trim().to_string(), rest[end + 1..].trim()))
}

impl Session {
    async fn reply(&mut self, code: u16, text: &str) -> io::Result<()> {
        self.wire.send(format!("{code} {text}\r\n").as_bytes()).await
    }

    fn reset(&mut self) {
        self.from = None;
        self.targets.clear();
        self.rcpt_count = 0;
    }

    fn submission(&self) -> bool {
        self.kind != Kind::Mx
    }

    fn auth_allowed(&self) -> bool {
        self.tls || self.app.cfg.smtp.allow_insecure_auth
    }

    async fn run(&mut self) -> io::Result<()> {
        let hostname = self.app.settings().hostname;
        self.reply(220, &format!("{hostname} ESMTP wren")).await?;
        loop {
            let line = match timeout(Duration::from_secs(300), self.wire.read_line(4096)).await {
                Err(_) => {
                    let _ = self.reply(421, "4.4.2 Idle for too long, closing").await;
                    return Ok(());
                }
                Ok(Err(e)) if e.kind() == io::ErrorKind::InvalidData => {
                    let _ = self.reply(500, "5.5.2 Line too long").await;
                    return Ok(());
                }
                Ok(Err(e)) => return Err(e),
                Ok(Ok(None)) => return Ok(()),
                Ok(Ok(Some(l))) => l,
            };
            let line = String::from_utf8_lossy(&line).into_owned();
            let (verb, arg) = match line.split_once(' ') {
                Some((v, a)) => (v.to_ascii_uppercase(), a.trim().to_string()),
                None => (line.trim().to_ascii_uppercase(), String::new()),
            };
            match verb.as_str() {
                "EHLO" | "HELO" => self.ehlo(&verb, &arg).await?,
                "STARTTLS" => {
                    if !self.starttls().await? {
                        return Ok(());
                    }
                }
                "AUTH" => {
                    if !self.auth(&arg).await? {
                        return Ok(());
                    }
                }
                "MAIL" => self.mail(&arg).await?,
                "RCPT" => self.rcpt(&arg).await?,
                "DATA" => self.data().await?,
                "RSET" => {
                    self.reset();
                    self.reply(250, "2.0.0 OK").await?;
                }
                "NOOP" => self.reply(250, "2.0.0 OK").await?,
                "VRFY" => self.reply(252, "2.5.2 Send some mail and I will try my best").await?,
                "HELP" => self.reply(214, "2.0.0 See RFC 5321").await?,
                "QUIT" => {
                    self.reply(221, "2.0.0 Bye").await?;
                    return Ok(());
                }
                "BDAT" => self.reply(502, "5.5.1 CHUNKING is not supported").await?,
                _ => self.reply(500, "5.5.2 Unknown command").await?,
            }
        }
    }

    async fn ehlo(&mut self, verb: &str, arg: &str) -> io::Result<()> {
        if arg.is_empty() {
            return self.reply(501, "5.5.4 Tell me who you are").await;
        }
        self.reset();
        self.helo = Some(arg.split_whitespace().next().unwrap_or(arg).to_string());
        self.esmtp = verb == "EHLO";
        let s = self.app.settings();
        if !self.esmtp {
            return self.reply(250, &s.hostname).await;
        }
        let mut lines = vec![
            format!("{} greets {}", s.hostname, self.helo.as_deref().unwrap_or("")),
            "PIPELINING".into(),
            format!("SIZE {}", s.max_message_bytes()),
            "8BITMIME".into(),
            "SMTPUTF8".into(),
            "ENHANCEDSTATUSCODES".into(),
        ];
        if !self.tls && self.app.tls.is_some() {
            lines.push("STARTTLS".into());
        }
        if self.auth_allowed() && self.user.is_none() {
            lines.push("AUTH PLAIN LOGIN".into());
        }
        lines.push("HELP".into());
        let mut out = String::new();
        for (i, l) in lines.iter().enumerate() {
            let sep = if i + 1 == lines.len() { ' ' } else { '-' };
            out.push_str(&format!("250{sep}{l}\r\n"));
        }
        self.wire.send(out.as_bytes()).await
    }

    async fn starttls(&mut self) -> io::Result<bool> {
        let Some(acceptor) = self.app.tls.clone().filter(|_| !self.tls) else {
            self.reply(502, "5.5.1 STARTTLS not available").await?;
            return Ok(true);
        };
        self.reply(220, "2.0.0 Ready to start TLS").await?;
        let wire = std::mem::replace(&mut self.wire, Wire::placeholder());
        match timeout(Duration::from_secs(30), acceptor.accept(wire.into_io())).await {
            Ok(Ok(stream)) => {
                self.wire = Wire::new(Box::new(stream));
                self.tls = true;
                self.helo = None;
                self.user = None;
                self.reset();
                Ok(true)
            }
            _ => Ok(false),
        }
    }

    async fn read_auth_line(&mut self, prompt: &str) -> io::Result<Option<String>> {
        self.reply(334, prompt).await?;
        let line = self.wire.read_line(4096).await?.unwrap_or_default();
        let line = String::from_utf8_lossy(&line).trim().to_string();
        if line == "*" {
            self.reply(501, "5.0.0 Authentication cancelled").await?;
            return Ok(None);
        }
        Ok(Some(line))
    }

    /// `false` closes the connection.
    async fn auth(&mut self, arg: &str) -> io::Result<bool> {
        if self.user.is_some() {
            self.reply(503, "5.5.1 Already authenticated").await?;
            return Ok(true);
        }
        if !self.auth_allowed() {
            self.reply(538, "5.7.11 Encryption required, send STARTTLS first").await?;
            return Ok(true);
        }
        if self.from.is_some() {
            self.reply(503, "5.5.1 Not during a mail transaction").await?;
            return Ok(true);
        }
        let mut parts = arg.split_whitespace();
        let mech = parts.next().unwrap_or("").to_ascii_uppercase();
        let initial = parts.next().map(str::to_string);
        let (user, pass) = match mech.as_str() {
            "PLAIN" => {
                let data = match initial {
                    Some(d) => d,
                    None => match self.read_auth_line("").await? {
                        Some(d) => d,
                        None => return Ok(true),
                    },
                };
                let Some(decoded) = util::b64_decode(&data) else {
                    self.reply(501, "5.5.2 Bad base64").await?;
                    return Ok(true);
                };
                let fields: Vec<&[u8]> = decoded.split(|&b| b == 0).collect();
                if fields.len() != 3 {
                    self.reply(501, "5.5.2 Bad PLAIN data").await?;
                    return Ok(true);
                }
                (String::from_utf8_lossy(fields[1]).into_owned(), String::from_utf8_lossy(fields[2]).into_owned())
            }
            "LOGIN" => {
                let user = match initial {
                    Some(u) => u,
                    None => match self.read_auth_line("VXNlcm5hbWU6").await? {
                        Some(u) => u,
                        None => return Ok(true),
                    },
                };
                let Some(pass) = self.read_auth_line("UGFzc3dvcmQ6").await? else { return Ok(true) };
                let dec = |s: &str| util::b64_decode(s).map(|b| String::from_utf8_lossy(&b).into_owned());
                match (dec(&user), dec(&pass)) {
                    (Some(u), Some(p)) => (u, p),
                    _ => {
                        self.reply(501, "5.5.2 Bad base64").await?;
                        return Ok(true);
                    }
                }
            }
            _ => {
                self.reply(504, "5.5.4 Unsupported mechanism").await?;
                return Ok(true);
            }
        };
        let ip = self.peer.ip();
        if self.app.throttled(ip) {
            self.reply(421, "4.7.0 Too many failed logins, try again later").await?;
            return Ok(false);
        }
        match self.app.login(&user, &pass).await {
            Some(u) => {
                self.app.clear_failures(ip);
                crate::info!("{} logged in as {}", self.peer, u.address);
                self.user = Some(u.address);
                self.reply(235, "2.7.0 Authentication successful").await?;
                Ok(true)
            }
            None => {
                self.app.note_failure(ip);
                self.auth_fails += 1;
                tokio::time::sleep(Duration::from_secs(1)).await;
                self.reply(535, "5.7.8 Authentication failed").await?;
                Ok(self.auth_fails < 3)
            }
        }
    }

    async fn mail(&mut self, arg: &str) -> io::Result<()> {
        if self.helo.is_none() {
            return self.reply(503, "5.5.1 Send EHLO first").await;
        }
        if self.submission() && self.user.is_none() {
            return self.reply(530, "5.7.0 Authentication required").await;
        }
        if self.from.is_some() {
            return self.reply(503, "5.5.1 Nested MAIL command").await;
        }
        let Some((addr, params)) = parse_path(arg, "FROM:") else {
            return self.reply(501, "5.5.4 Syntax: MAIL FROM:<address>").await;
        };
        let addr = addr.to_ascii_lowercase();
        if !addr.is_empty() && !util::valid_address(&addr) {
            return self.reply(553, "5.1.7 Bad sender address").await;
        }
        let s = self.app.settings();
        for p in params.split_whitespace() {
            if let Some(size) = p.to_ascii_uppercase().strip_prefix("SIZE=") {
                if size.parse::<usize>().unwrap_or(0) > s.max_message_bytes() {
                    return self.reply(552, "5.3.4 Message too big").await;
                }
            }
        }
        if let Some(user) = &self.user {
            // The null sender stays allowed for bounces and auto-replies; the From header is checked after DATA.
            if !addr.is_empty() && !s.may_send_as(user, &addr) {
                crate::warn!("{}: {user} tried MAIL FROM:<{addr}>", self.peer);
                return self.reply(553, "5.7.1 You can only send from your own address or one of your aliases").await;
            }
        }
        self.from = Some(addr);
        self.reply(250, "2.1.0 OK").await
    }

    async fn rcpt(&mut self, arg: &str) -> io::Result<()> {
        if self.from.is_none() {
            return self.reply(503, "5.5.1 Send MAIL first").await;
        }
        let s = self.app.settings();
        if self.rcpt_count >= s.max_recipients {
            return self.reply(452, "4.5.3 Too many recipients").await;
        }
        let Some((addr, _)) = parse_path(arg, "TO:") else {
            return self.reply(501, "5.5.4 Syntax: RCPT TO:<address>").await;
        };
        let addr = addr.to_ascii_lowercase();
        if !util::valid_address(&addr) {
            return self.reply(553, "5.1.3 Bad recipient address").await;
        }
        let relay_on = s.relay.mode != RelayMode::Off;
        match self.app.resolve(&addr).await {
            Resolve::Targets(t) => {
                if !relay_on && t.iter().any(|x| matches!(x, Target::Remote(_))) {
                    return self.reply(550, "5.7.1 This address forwards elsewhere and relaying is off").await;
                }
                self.targets.extend(t);
            }
            Resolve::Foreign if self.user.is_some() && relay_on => self.targets.push(Target::Remote(addr)),
            Resolve::Foreign => return self.reply(550, "5.7.1 Relaying denied").await,
            Resolve::Unknown => return self.reply(550, "5.1.1 No such mailbox here").await,
            Resolve::TempFail(e) => {
                crate::warn!("recipient lookup for {addr} failed: {e}");
                return self.reply(451, "4.3.0 Temporary lookup failure").await;
            }
        }
        self.rcpt_count += 1;
        self.reply(250, "2.1.5 OK").await
    }

    async fn data(&mut self) -> io::Result<()> {
        if self.from.is_none() || self.rcpt_count == 0 {
            return self.reply(503, "5.5.1 Need MAIL and RCPT first").await;
        }
        self.reply(354, "End data with <CR><LF>.<CR><LF>").await?;
        let max = self.app.settings().max_message_bytes();
        let mut body = Vec::with_capacity(16 * 1024);
        let mut too_big = false;
        loop {
            let line = match timeout(Duration::from_secs(600), self.wire.read_line(1 << 20)).await {
                Err(_) => return Err(io::Error::new(io::ErrorKind::TimedOut, "data timeout")),
                Ok(r) => r?.ok_or(io::ErrorKind::UnexpectedEof)?,
            };
            if line == b"." {
                break;
            }
            let l = if line.starts_with(b".") { &line[1..] } else { &line[..] };
            if !too_big {
                if body.len() + l.len() + 2 > max {
                    too_big = true;
                    body = Vec::new();
                } else {
                    body.extend_from_slice(l);
                    body.extend_from_slice(b"\r\n");
                }
            }
        }
        if too_big {
            self.reset();
            return self.reply(552, "5.3.4 Message too big").await;
        }
        if let Some(user) = &self.user {
            let header = crate::mime::address_in(crate::mime::get(&crate::mime::headers(&body), "from").unwrap_or(""));
            if !self.app.settings().may_send_as(user, &header) {
                crate::warn!("{}: {user} tried to send with From: <{header}>", self.peer);
                self.reset();
                return self.reply(550, "5.7.1 The From header must be your own address or one of your aliases").await;
            }
        }
        let from = self.from.clone().unwrap_or_default();
        let hostname = self.app.settings().hostname;
        let helo = self.helo.clone().unwrap_or_default();
        let proto = format!(
            "{}{}{}",
            if self.esmtp { "ESMTP" } else { "SMTP" },
            if self.tls { "S" } else { "" },
            if self.user.is_some() { "A" } else { "" }
        );
        let received = format!(
            "Received: from {helo} ({})\r\n\tby {hostname} (wren {VERSION}) with {proto};\r\n\t{}\r\n",
            self.peer.ip(),
            util::rfc2822(util::now())
        );
        let mut raw = received.into_bytes();
        raw.extend_from_slice(&body);
        let env = Envelope { from: from.clone(), targets: self.targets.clone(), peer: Some(self.peer.ip()), helo, user: self.user.clone() };
        let size = raw.len();
        let result = delivery::deliver(&self.app, &env, &raw).await;
        self.reset();
        match result {
            Ok(id) => {
                crate::info!("{} <{from}> to {} recipient(s), {size} bytes, id {id}", self.peer, env.targets.len());
                self.reply(250, &format!("2.0.0 OK queued as {id}")).await
            }
            Err(Refused::Reject(m)) => self.reply(550, &format!("5.7.1 {m}")).await,
            Err(Refused::Temp(m)) => {
                crate::error!("delivery failed: {m}");
                self.reply(451, "4.3.0 Could not store the message, try again later").await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_path;

    #[test]
    fn paths() {
        assert_eq!(parse_path("FROM:<a@b.c> SIZE=10", "FROM:"), Some(("a@b.c".into(), "SIZE=10")));
        assert_eq!(parse_path("from: <a@b.c>", "FROM:"), Some(("a@b.c".into(), "")));
        assert_eq!(parse_path("FROM:<>", "FROM:"), Some(("".into(), "")));
        assert_eq!(parse_path("TO:<@relay.x:u@d.e>", "TO:"), Some(("u@d.e".into(), "")));
        assert_eq!(parse_path("FROM:a@b.c", "FROM:"), None);
        assert_eq!(parse_path("TO:<a@b.c>", "FROM:"), None);
    }
}
