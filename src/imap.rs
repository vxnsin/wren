use std::time::Duration;

use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::Res;
use crate::wire::{Io, Wire};

/// Just enough IMAP4rev1 to pull new mail out of the INBOX and the spam folder.
pub struct Imap {
    w: Wire,
    tag: u32,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Security {
    Tls,
    StartTls,
    Plain,
}

pub struct Response {
    pub text: String,
    pub literals: Vec<Vec<u8>>,
}

pub struct Mailbox {
    pub uid_validity: u32,
    pub uid_next: u32,
    pub exists: u32,
}

fn literal_len(line: &[u8]) -> Option<usize> {
    let line = line.strip_suffix(b"}")?;
    let open = line.iter().rposition(|&b| b == b'{')?;
    let n = std::str::from_utf8(&line[open + 1..]).ok()?.trim_end_matches('+');
    n.parse().ok()
}

pub fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

fn bracket_num(text: &str, key: &str) -> Option<u32> {
    let i = text.find(key)? + key.len();
    text[i..].trim_start().split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()
}

/// Reads one quoted string at the start of `s`, returning it and the rest.
fn quoted(s: &str) -> Option<(String, &str)> {
    let body = s.strip_prefix('"')?;
    let mut out = String::new();
    let mut esc = false;
    for (i, ch) in body.char_indices() {
        match ch {
            _ if esc => {
                out.push(ch);
                esc = false;
            }
            '\\' => esc = true,
            '"' => return Some((out, &body[i + 1..])),
            _ => out.push(ch),
        }
    }
    None
}

/// Flags and name of one `* LIST` line; a name sent as a literal comes in `literals`.
fn list_entry(r: &Response) -> Option<(String, String)> {
    let rest = r.text.strip_prefix("* LIST ")?;
    let (flags, after) = rest.split_once(')')?;
    let after = after.trim_start();
    let after = match quoted(after) {
        Some((_, rest)) => rest,
        None => after.split_once(' ').map_or("", |x| x.1),
    }
    .trim();
    let name = match r.literals.first() {
        Some(l) => String::from_utf8_lossy(l).into_owned(),
        None => quoted(after).map_or_else(|| after.to_string(), |q| q.0),
    };
    Some((flags.to_ascii_lowercase(), name))
}

const JUNK_NAMES: [&str; 5] = ["spam", "junk", "junk e-mail", "junk email", "bulk mail"];

/// The folder flagged \Junk (RFC 6154), else one with a usual spam folder name.
pub fn pick_junk(list: &[Response]) -> Option<String> {
    let entries: Vec<(String, String)> = list.iter().filter_map(list_entry).filter(|(f, _)| !f.contains("\\noselect")).collect();
    if let Some((_, name)) = entries.iter().find(|(f, _)| f.contains("\\junk")) {
        return Some(name.clone());
    }
    entries.into_iter().map(|(_, n)| n).find(|n| {
        let leaf = n.rsplit(['/', '.']).next().unwrap_or(n).to_lowercase();
        JUNK_NAMES.contains(&leaf.as_str())
    })
}

async fn wrap(io: Box<dyn Io>, host: &str, verify: bool) -> Res<Box<dyn Io>> {
    let name = rustls::pki_types::ServerName::try_from(host.to_string())?;
    Ok(Box::new(TlsConnector::from(crate::tls::client_config(verify)).connect(name, io).await?))
}

impl Imap {
    pub async fn connect(host: &str, port: u16, security: Security, verify: bool) -> Res<Imap> {
        let tcp = tokio::time::timeout(Duration::from_secs(20), TcpStream::connect((host, port)))
            .await
            .map_err(|_| format!("connecting to {host}:{port} timed out"))?
            .map_err(|e| format!("connecting to {host}:{port}: {e}"))?;
        let io: Box<dyn Io> = if security == Security::Tls { wrap(Box::new(tcp), host, verify).await? } else { Box::new(tcp) };
        let mut c = Imap { w: Wire::new(io), tag: 0 };
        let greeting = c.line().await?;
        if !greeting.starts_with(b"* OK") && !greeting.starts_with(b"* PREAUTH") {
            return Err(format!("unexpected greeting: {}", String::from_utf8_lossy(&greeting)).into());
        }
        if security == Security::StartTls {
            c.cmd("STARTTLS").await?;
            let io = std::mem::replace(&mut c.w, Wire::placeholder()).into_io();
            c.w = Wire::new(wrap(io, host, verify).await?);
        }
        Ok(c)
    }

    async fn line(&mut self) -> Res<Vec<u8>> {
        let read = self.w.read_line(1 << 20);
        Ok(tokio::time::timeout(Duration::from_secs(120), read)
            .await
            .map_err(|_| "IMAP server stopped answering")??
            .ok_or("IMAP server closed the connection")?)
    }

    /// Untagged responses; an error unless the tagged status is OK.
    pub async fn cmd(&mut self, command: &str) -> Res<Vec<Response>> {
        self.tag += 1;
        let tag = format!("w{}", self.tag);
        self.w.send(format!("{tag} {command}\r\n").as_bytes()).await?;
        let mut out = Vec::new();
        loop {
            let mut text = self.line().await?;
            let mut literals = Vec::new();
            while let Some(n) = literal_len(&text) {
                let read = self.w.read_exact(n);
                literals.push(tokio::time::timeout(Duration::from_secs(300), read).await.map_err(|_| "IMAP literal timed out")??);
                text.extend_from_slice(b" ");
                text.extend_from_slice(&self.line().await?);
            }
            let text = String::from_utf8_lossy(&text).into_owned();
            if let Some(status) = text.strip_prefix(&format!("{tag} ")) {
                if status.starts_with("OK") {
                    return Ok(out);
                }
                let shown = if command.starts_with("LOGIN") { "LOGIN" } else { command };
                return Err(format!("{shown}: {status}").into());
            }
            out.push(Response { text, literals });
        }
    }

    pub async fn login(&mut self, user: &str, password: &str) -> Res<()> {
        self.cmd(&format!("LOGIN {} {}", quote(user), quote(password))).await.map(|_| ()).map_err(|e| format!("login failed ({e})").into())
    }

    pub async fn select(&mut self, folder: &str) -> Res<Mailbox> {
        let resp = self.cmd(&format!("SELECT {}", quote(folder))).await?;
        let mut m = Mailbox { uid_validity: 0, uid_next: 0, exists: 0 };
        for r in &resp {
            if let Some(v) = bracket_num(&r.text, "[UIDVALIDITY") {
                m.uid_validity = v;
            }
            if let Some(v) = bracket_num(&r.text, "[UIDNEXT") {
                m.uid_next = v;
            }
            let mut parts = r.text.split_whitespace();
            if let (Some("*"), Some(n), Some("EXISTS")) = (parts.next(), parts.next(), parts.next()) {
                m.exists = n.parse().unwrap_or(0);
            }
        }
        Ok(m)
    }

    pub async fn uids_from(&mut self, first: u32) -> Res<Vec<u32>> {
        let resp = self.cmd(&format!("UID SEARCH UID {first}:*")).await?;
        let mut uids: Vec<u32> = resp
            .iter()
            .filter_map(|r| r.text.strip_prefix("* SEARCH"))
            .flat_map(|rest| rest.split_whitespace().filter_map(|n| n.parse().ok()).collect::<Vec<u32>>())
            .filter(|&u| u >= first)
            .collect();
        uids.sort_unstable();
        Ok(uids)
    }

    pub async fn fetch(&mut self, uid: u32) -> Res<Option<Vec<u8>>> {
        let resp = self.cmd(&format!("UID FETCH {uid} BODY.PEEK[]")).await?;
        Ok(resp.into_iter().find_map(|r| r.literals.into_iter().next()))
    }

    pub async fn junk_folder(&mut self) -> Res<Option<String>> {
        Ok(pick_junk(&self.cmd("LIST \"\" \"*\"").await?))
    }

    pub async fn logout(mut self) {
        let _ = tokio::time::timeout(Duration::from_secs(5), self.cmd("LOGOUT")).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

    #[test]
    fn helpers() {
        assert_eq!(literal_len(b"* 1 FETCH (UID 5 BODY[] {342}"), Some(342));
        assert_eq!(literal_len(b"* 1 FETCH (UID 5)"), None);
        assert_eq!(quote(r#"pa"ss\w"#), r#""pa\"ss\\w""#);
        assert_eq!(bracket_num("* OK [UIDVALIDITY 1700] UIDs valid", "[UIDVALIDITY"), Some(1700));
    }

    fn resp(text: &str) -> Response {
        Response { text: text.into(), literals: Vec::new() }
    }

    #[test]
    fn finds_the_spam_folder() {
        let gmail = [
            resp(r#"* LIST (\HasNoChildren) "/" "INBOX""#),
            resp(r#"* LIST (\HasChildren \Noselect) "/" "[Gmail]""#),
            resp(r#"* LIST (\HasNoChildren \Junk) "/" "[Gmail]/Spam""#),
        ];
        assert_eq!(pick_junk(&gmail).as_deref(), Some("[Gmail]/Spam"));
        let plain = [resp(r#"* LIST (\HasNoChildren) "." INBOX"#), resp(r#"* LIST (\HasNoChildren) "." INBOX.Junk"#)];
        assert_eq!(pick_junk(&plain).as_deref(), Some("INBOX.Junk"));
        let quoted = [resp(r#"* LIST () "/" "Junk E-Mail""#)];
        assert_eq!(pick_junk(&quoted).as_deref(), Some("Junk E-Mail"));
        let literal = [Response { text: r#"* LIST (\Junk) "/" {4} "#.into(), literals: vec![b"Spam".to_vec()] }];
        assert_eq!(pick_junk(&literal).as_deref(), Some("Spam"));
        assert_eq!(pick_junk(&[resp(r#"* LIST () "/" "Archive""#)]), None);
    }

    /// A scripted server: greeting, LOGIN, SELECT, SEARCH, FETCH with a literal.
    #[tokio::test]
    async fn fetches_with_literals() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        tokio::spawn(async move {
            let (s, _) = l.accept().await.unwrap();
            let (r, mut w) = s.into_split();
            let mut r = BufReader::new(r);
            w.write_all(b"* OK ready\r\n").await.unwrap();
            let body = "Subject: hi\r\n\r\nhello\r\n";
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).await.unwrap() == 0 {
                    return;
                }
                let tag = line.split_whitespace().next().unwrap().to_string();
                let cmd = line.split_whitespace().nth(1).unwrap_or("").to_string();
                let reply = match cmd.as_str() {
                    "LOGIN" => format!("{tag} OK logged in\r\n"),
                    "SELECT" => format!("* 3 EXISTS\r\n* OK [UIDVALIDITY 77] ok\r\n* OK [UIDNEXT 12] ok\r\n{tag} OK [READ-WRITE] done\r\n"),
                    "UID" if line.contains("SEARCH") => format!("* SEARCH 9 10 11\r\n{tag} OK done\r\n"),
                    "UID" => format!("* 3 FETCH (UID 11 BODY[] {{{}}}\r\n{body})\r\n{tag} OK done\r\n", body.len()),
                    _ => format!("{tag} OK bye\r\n"),
                };
                w.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        let mut c = Imap::connect("127.0.0.1", port, Security::Plain, false).await.unwrap();
        c.login("me@example.org", "secret").await.unwrap();
        let m = c.select("INBOX").await.unwrap();
        assert_eq!((m.uid_validity, m.uid_next, m.exists), (77, 12, 3));
        assert_eq!(c.uids_from(10).await.unwrap(), vec![10, 11]);
        assert_eq!(c.fetch(11).await.unwrap().unwrap(), b"Subject: hi\r\n\r\nhello\r\n");
        c.logout().await;
    }
}
