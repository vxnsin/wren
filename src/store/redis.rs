use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_rustls::TlsConnector;

use super::{MailboxInfo, Summary, UserRecord};
use crate::wire::{Io, Wire};
use crate::{Res, util};

/// Own RESP2 client. Works with Redis, Dragonfly, Valkey and KeyDB.
pub struct Redis {
    host: String,
    port: u16,
    tls: bool,
    user: Option<String>,
    pass: Option<String>,
    db: u32,
    p: String,
    conn: Mutex<Option<Wire>>,
}

#[derive(Debug)]
enum Val {
    Nil,
    Str(Vec<u8>),
    Int(i64),
    Arr(Vec<Val>),
}

impl Val {
    fn bytes(self) -> Option<Vec<u8>> {
        match self {
            Val::Str(b) => Some(b),
            _ => None,
        }
    }

    fn text(self) -> Option<String> {
        self.bytes().map(|b| String::from_utf8_lossy(&b).into_owned())
    }

    fn int(&self) -> i64 {
        match self {
            Val::Int(i) => *i,
            Val::Str(b) => String::from_utf8_lossy(b).parse().unwrap_or(0),
            _ => 0,
        }
    }

    fn arr(self) -> Vec<Val> {
        match self {
            Val::Arr(v) => v,
            _ => Vec::new(),
        }
    }
}

type Cmd = Vec<Vec<u8>>;

fn cmd(parts: &[&[u8]]) -> Cmd {
    parts.iter().map(|p| p.to_vec()).collect()
}

fn encode(cmds: &[Cmd]) -> Vec<u8> {
    let mut out = Vec::new();
    for c in cmds {
        out.extend_from_slice(format!("*{}\r\n", c.len()).as_bytes());
        for a in c {
            out.extend_from_slice(format!("${}\r\n", a.len()).as_bytes());
            out.extend_from_slice(a);
            out.extend_from_slice(b"\r\n");
        }
    }
    out
}

type Reply = Result<Val, String>;

fn read_val(w: &mut Wire) -> Pin<Box<dyn Future<Output = Res<Reply>> + Send + '_>> {
    Box::pin(async move {
        let line = w.read_line(1 << 20).await?.ok_or("redis closed the connection")?;
        let Some((t, rest)) = line.split_first() else { return Err("empty redis reply".into()) };
        let rest = String::from_utf8_lossy(rest).into_owned();
        match *t {
            b'+' => Ok(Ok(Val::Str(rest.into_bytes()))),
            b'-' => Ok(Err(rest)),
            b':' => Ok(Ok(Val::Int(rest.trim().parse()?))),
            b'_' => Ok(Ok(Val::Nil)),
            b'$' => {
                let n: i64 = rest.trim().parse()?;
                if n < 0 {
                    return Ok(Ok(Val::Nil));
                }
                let mut data = w.read_exact(n as usize + 2).await?;
                data.truncate(n as usize);
                Ok(Ok(Val::Str(data)))
            }
            b'*' => {
                let n: i64 = rest.trim().parse()?;
                if n < 0 {
                    return Ok(Ok(Val::Nil));
                }
                let mut items = Vec::with_capacity(n as usize);
                let mut err = None;
                for _ in 0..n {
                    match read_val(w).await? {
                        Ok(v) => items.push(v),
                        Err(e) => err = Some(e),
                    }
                }
                Ok(err.map_or(Ok(Val::Arr(items)), Err))
            }
            other => Err(format!("unexpected redis reply type '{}'", other as char).into()),
        }
    })
}

fn decode_cred(s: &str) -> String {
    util::percent_decode(&s.replace('+', "%2B"))
}

impl Redis {
    pub async fn open(url: &str, prefix: &str) -> Res<Self> {
        let (scheme, rest) = url.split_once("://").ok_or("redis url needs ://")?;
        let (cred, hostpart) = match rest.rsplit_once('@') {
            Some((c, h)) => (Some(c), h),
            None => (None, rest),
        };
        let (hostport, db) = match hostpart.split_once('/') {
            Some((h, d)) => (h, d.split('?').next().unwrap_or("").parse().unwrap_or(0)),
            None => (hostpart, 0),
        };
        let (host, port) = match hostport.rsplit_once(':') {
            Some((h, p)) if !h.is_empty() && !p.contains(']') => (h.trim_matches(['[', ']']).to_string(), p.parse()?),
            _ => (hostport.trim_matches(['[', ']']).to_string(), 6379),
        };
        let (user, pass) = match cred {
            Some(c) => match c.split_once(':') {
                Some((u, p)) => ((!u.is_empty()).then(|| decode_cred(u)), Some(decode_cred(p))),
                None => (None, Some(decode_cred(c))),
            },
            None => (None, None),
        };
        let r = Self {
            host,
            port,
            tls: scheme.eq_ignore_ascii_case("rediss"),
            user,
            pass,
            db,
            p: prefix.to_string(),
            conn: Mutex::new(None),
        };
        r.ping().await.map_err(|e| format!("redis at {}:{}: {e}", r.host, r.port))?;
        Ok(r)
    }

    async fn connect(&self) -> Res<Wire> {
        let tcp = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect((self.host.as_str(), self.port)))
            .await
            .map_err(|_| "connect timed out")??;
        let _ = tcp.set_nodelay(true);
        let io: Box<dyn Io> = if self.tls {
            let name = rustls::pki_types::ServerName::try_from(self.host.clone())?;
            Box::new(TlsConnector::from(crate::tls::client_config(true)).connect(name, tcp).await?)
        } else {
            Box::new(tcp)
        };
        let mut w = Wire::new(io);
        let mut init = Vec::new();
        match (&self.user, &self.pass) {
            (Some(u), Some(p)) => init.push(cmd(&[b"AUTH", u.as_bytes(), p.as_bytes()])),
            (None, Some(p)) => init.push(cmd(&[b"AUTH", p.as_bytes()])),
            _ => {}
        }
        if self.db != 0 {
            init.push(cmd(&[b"SELECT", self.db.to_string().as_bytes()]));
        }
        if !init.is_empty() {
            w.send(&encode(&init)).await?;
            for _ in &init {
                read_val(&mut w).await?.map_err(|e| format!("redis: {e}"))?;
            }
        }
        Ok(w)
    }

    async fn pipeline(&self, cmds: Vec<Cmd>) -> Res<Vec<Val>> {
        if cmds.is_empty() {
            return Ok(Vec::new());
        }
        let payload = encode(&cmds);
        let mut guard = self.conn.lock().await;
        let mut last_err = None;
        for _ in 0..2 {
            if guard.is_none() {
                *guard = Some(self.connect().await?);
            }
            let w = guard.as_mut().expect("connected above");
            let result: Res<Vec<Reply>> = async {
                w.send(&payload).await?;
                let mut out = Vec::with_capacity(cmds.len());
                for _ in 0..cmds.len() {
                    out.push(read_val(w).await?);
                }
                Ok(out)
            }
            .await;
            match result {
                Ok(replies) => return replies.into_iter().map(|r| r.map_err(|e| format!("redis: {e}").into())).collect(),
                Err(e) => {
                    *guard = None;
                    last_err = Some(e);
                }
            }
        }
        Err(last_err.unwrap_or_else(|| "redis failed".into()))
    }

    async fn one(&self, c: Cmd) -> Res<Val> {
        Ok(self.pipeline(vec![c]).await?.pop().unwrap_or(Val::Nil))
    }

    fn k(&self, s: &str) -> Vec<u8> {
        format!("{}{s}", self.p).into_bytes()
    }

    fn parse_meta(v: Val) -> Option<Summary> {
        v.bytes().and_then(|b| serde_json::from_slice(&b).ok())
    }

    pub async fn put(&self, s: &Summary, raw: &[u8]) -> Res<()> {
        let meta = serde_json::to_vec(s)?;
        let score = util::id_millis(&s.id).to_string();
        self.pipeline(vec![
            cmd(&[b"HSET", &self.k(&format!("msg:{}", s.id)), b"meta", &meta, b"raw", raw]),
            cmd(&[b"ZADD", &self.k(&format!("box:{}", s.mailbox)), score.as_bytes(), s.id.as_bytes()]),
            cmd(&[b"SADD", &self.k("mailboxes"), s.mailbox.as_bytes()]),
        ])
        .await?;
        Ok(())
    }

    async fn metas(&self, ids: Vec<String>) -> Res<Vec<Summary>> {
        let cmds = ids.iter().map(|id| cmd(&[b"HGET", &self.k(&format!("msg:{id}")), b"meta"])).collect();
        Ok(self.pipeline(cmds).await?.into_iter().filter_map(Self::parse_meta).collect())
    }

    pub async fn list(&self, mailbox: &str, category: Option<&str>, limit: usize, offset: usize) -> Res<Vec<Summary>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let (start, stop) = match category {
            Some(_) => (0i64, -1i64),
            None => (offset as i64, (offset + limit) as i64 - 1),
        };
        let ids: Vec<String> = self
            .one(cmd(&[b"ZREVRANGE", &self.k(&format!("box:{mailbox}")), start.to_string().as_bytes(), stop.to_string().as_bytes()]))
            .await?
            .arr()
            .into_iter()
            .filter_map(Val::text)
            .collect();
        let metas = self.metas(ids).await?;
        Ok(match category {
            Some(c) => metas.into_iter().filter(|s| s.category == c).skip(offset).take(limit).collect(),
            None => metas,
        })
    }

    pub async fn get(&self, id: &str) -> Res<Option<(Summary, Vec<u8>)>> {
        let mut v = self.one(cmd(&[b"HMGET", &self.k(&format!("msg:{id}")), b"meta", b"raw"])).await?.arr().into_iter();
        let (Some(meta), Some(raw)) = (v.next().and_then(Self::parse_meta), v.next().and_then(Val::bytes)) else {
            return Ok(None);
        };
        Ok(Some((meta, raw)))
    }

    pub async fn summary(&self, id: &str) -> Res<Option<Summary>> {
        Ok(Self::parse_meta(self.one(cmd(&[b"HGET", &self.k(&format!("msg:{id}")), b"meta"])).await?))
    }

    pub async fn update(&self, s: &Summary) -> Res<()> {
        if self.one(cmd(&[b"EXISTS", &self.k(&format!("msg:{}", s.id))])).await?.int() == 0 {
            return Err("message not found".into());
        }
        self.one(cmd(&[b"HSET", &self.k(&format!("msg:{}", s.id)), b"meta", &serde_json::to_vec(s)?])).await?;
        Ok(())
    }

    pub async fn delete(&self, id: &str) -> Res<bool> {
        let Some(s) = self.summary(id).await? else { return Ok(false) };
        self.pipeline(vec![
            cmd(&[b"DEL", &self.k(&format!("msg:{id}"))]),
            cmd(&[b"ZREM", &self.k(&format!("box:{}", s.mailbox)), id.as_bytes()]),
        ])
        .await?;
        Ok(true)
    }

    pub async fn mailboxes(&self) -> Res<Vec<MailboxInfo>> {
        let mut names: Vec<String> = self.one(cmd(&[b"SMEMBERS", &self.k("mailboxes")])).await?.arr().into_iter().filter_map(Val::text).collect();
        names.sort();
        let cmds = names.iter().map(|n| cmd(&[b"ZCARD", &self.k(&format!("box:{n}"))])).collect();
        let counts = self.pipeline(cmds).await?;
        Ok(names.into_iter().zip(counts).map(|(address, c)| MailboxInfo { address, messages: c.int().max(0) as u64 }).collect())
    }

    pub async fn get_user(&self, address: &str) -> Res<Option<UserRecord>> {
        match self.one(cmd(&[b"GET", &self.k(&format!("user:{address}"))])).await?.bytes() {
            Some(b) => Ok(Some(serde_json::from_slice(&b)?)),
            None => Ok(None),
        }
    }

    pub async fn put_user(&self, u: &UserRecord) -> Res<()> {
        self.pipeline(vec![
            cmd(&[b"SET", &self.k(&format!("user:{}", u.address)), &serde_json::to_vec(u)?]),
            cmd(&[b"SADD", &self.k("users"), u.address.as_bytes()]),
        ])
        .await?;
        Ok(())
    }

    pub async fn delete_user(&self, address: &str) -> Res<bool> {
        let r = self
            .pipeline(vec![cmd(&[b"DEL", &self.k(&format!("user:{address}"))]), cmd(&[b"SREM", &self.k("users"), address.as_bytes()])])
            .await?;
        Ok(r.first().is_some_and(|v| v.int() > 0))
    }

    pub async fn users(&self) -> Res<Vec<UserRecord>> {
        let names: Vec<String> = self.one(cmd(&[b"SMEMBERS", &self.k("users")])).await?.arr().into_iter().filter_map(Val::text).collect();
        let cmds = names.iter().map(|n| cmd(&[b"GET", &self.k(&format!("user:{n}"))])).collect();
        let mut out: Vec<UserRecord> =
            self.pipeline(cmds).await?.into_iter().filter_map(|v| v.bytes().and_then(|b| serde_json::from_slice(&b).ok())).collect();
        out.sort_by(|a, b| a.address.cmp(&b.address));
        Ok(out)
    }

    pub async fn kv_get(&self, key: &str) -> Res<Option<String>> {
        Ok(self.one(cmd(&[b"GET", &self.k(&format!("kv:{key}"))])).await?.text())
    }

    pub async fn kv_put(&self, key: &str, value: &str) -> Res<()> {
        self.one(cmd(&[b"SET", &self.k(&format!("kv:{key}")), value.as_bytes()])).await?;
        Ok(())
    }

    pub async fn kv_del(&self, key: &str) -> Res<()> {
        self.one(cmd(&[b"DEL", &self.k(&format!("kv:{key}"))])).await?;
        Ok(())
    }

    pub async fn ping(&self) -> Res<()> {
        self.one(cmd(&[b"PING"])).await?;
        Ok(())
    }
}
