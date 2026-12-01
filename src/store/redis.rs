use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use tokio::net::TcpStream;
use tokio::sync::Mutex;
use tokio_rustls::TlsConnector;

use super::Summary;
use crate::wire::{Io, Wire};
use crate::{Res, util};

/// Own RESP2 client for the cache in front of the primary store. Works with Redis, Dragonfly, Valkey and KeyDB.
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
    Int,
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
            b':' => Ok(Ok(Val::Int)),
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
        let r =
            Self { host, port, tls: scheme.eq_ignore_ascii_case("rediss"), user, pass, db, p: prefix.to_string(), conn: Mutex::new(None) };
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

    /// The cached summary and, when asked and cached, the raw message.
    pub async fn msg(&self, id: &str, with_raw: bool) -> Res<(Option<Summary>, Option<Vec<u8>>)> {
        let key = self.k(&format!("msg:{id}"));
        let c = if with_raw { cmd(&[b"HMGET", &key, b"meta", b"raw"]) } else { cmd(&[b"HMGET", &key, b"meta"]) };
        let mut v = self.one(c).await?.arr().into_iter();
        Ok((v.next().and_then(Self::parse_meta), v.next().and_then(Val::bytes)))
    }

    pub async fn keep(&self, s: &Summary, raw: Option<&[u8]>, ttl: u64) -> Res<()> {
        let key = self.k(&format!("msg:{}", s.id));
        let meta = serde_json::to_vec(s)?;
        let mut set = cmd(&[b"HSET", &key, b"meta", &meta]);
        if let Some(r) = raw {
            set.push(b"raw".to_vec());
            set.push(r.to_vec());
        }
        self.pipeline(vec![set, cmd(&[b"EXPIRE", &key, ttl.to_string().as_bytes()])]).await?;
        Ok(())
    }

    /// Takes a flag change now and leaves it marked dirty until `clean` confirms the primary store has it.
    pub async fn mark_dirty(&self, s: &Summary, ttl: u64) -> Res<()> {
        let key = self.k(&format!("msg:{}", s.id));
        let meta = serde_json::to_vec(s)?;
        self.pipeline(vec![
            cmd(&[b"HSET", &key, b"meta", &meta]),
            cmd(&[b"EXPIRE", &key, ttl.to_string().as_bytes()]),
            cmd(&[b"HSET", &self.k(&format!("dirty:{}", s.mailbox)), s.id.as_bytes(), &meta]),
            cmd(&[b"SADD", &self.k("dirty-boxes"), s.mailbox.as_bytes()]),
        ])
        .await?;
        Ok(())
    }

    pub async fn dirty_boxes(&self) -> Res<Vec<String>> {
        Ok(self.one(cmd(&[b"SMEMBERS", &self.k("dirty-boxes")])).await?.arr().into_iter().filter_map(Val::text).collect())
    }

    /// Pending changes of one mailbox as (id, summary JSON).
    pub async fn dirty(&self, mailbox: &str) -> Res<Vec<(String, Vec<u8>)>> {
        let mut v = self.one(cmd(&[b"HGETALL", &self.k(&format!("dirty:{mailbox}"))])).await?.arr().into_iter();
        let mut out = Vec::new();
        while let (Some(id), Some(meta)) = (v.next().and_then(Val::text), v.next().and_then(Val::bytes)) {
            out.push((id, meta));
        }
        Ok(out)
    }

    /// Clears a dirty entry unless it changed again since it was read.
    pub async fn clean(&self, mailbox: &str, id: &str, meta: &[u8]) -> Res<()> {
        const SCRIPT: &[u8] = b"if redis.call('HGET', KEYS[1], ARGV[1]) == ARGV[2] then redis.call('HDEL', KEYS[1], ARGV[1]) end \
            if redis.call('HLEN', KEYS[1]) == 0 then redis.call('SREM', KEYS[2], ARGV[3]) end return 0";
        self.one(cmd(&[
            b"EVAL",
            SCRIPT,
            b"2",
            &self.k(&format!("dirty:{mailbox}")),
            &self.k("dirty-boxes"),
            id.as_bytes(),
            meta,
            mailbox.as_bytes(),
        ]))
        .await?;
        Ok(())
    }

    pub async fn forget(&self, mailbox: &str, id: &str) -> Res<()> {
        self.pipeline(vec![
            cmd(&[b"DEL", &self.k(&format!("msg:{id}"))]),
            cmd(&[b"HDEL", &self.k(&format!("dirty:{mailbox}")), id.as_bytes()]),
        ])
        .await?;
        Ok(())
    }

    pub async fn get(&self, key: &str) -> Res<Option<Vec<u8>>> {
        Ok(self.one(cmd(&[b"GET", &self.k(key)])).await?.bytes())
    }

    pub async fn set(&self, key: &str, value: &[u8], ttl: u64) -> Res<()> {
        self.one(cmd(&[b"SET", &self.k(key), value, b"EX", ttl.to_string().as_bytes()])).await?;
        Ok(())
    }

    pub async fn del(&self, key: &str) -> Res<()> {
        self.one(cmd(&[b"DEL", &self.k(key)])).await?;
        Ok(())
    }

    pub async fn ping(&self) -> Res<()> {
        self.one(cmd(&[b"PING"])).await?;
        Ok(())
    }
}
