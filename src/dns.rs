use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

use crate::{Res, util};

pub const A: u16 = 1;
pub const MX: u16 = 15;
pub const TXT: u16 = 16;
pub const AAAA: u16 = 28;

#[derive(Debug, Clone, PartialEq)]
pub enum Rr {
    A(Ipv4Addr),
    Aaaa(Ipv6Addr),
    Mx(u16, String),
    Txt(String),
}

#[derive(Debug)]
pub struct Answer {
    pub rcode: u8,
    pub records: Vec<Rr>,
}

impl Answer {
    pub fn nxdomain(&self) -> bool {
        self.rcode == 3
    }
}

/// The first nameserver from /etc/resolv.conf, or 1.1.1.1.
pub fn resolver(configured: Option<&str>) -> SocketAddr {
    let parse = |s: &str| -> Option<SocketAddr> {
        let s = s.trim();
        s.parse::<SocketAddr>().ok().or_else(|| s.split('%').next()?.parse::<IpAddr>().ok().map(|ip| SocketAddr::new(ip, 53)))
    };
    if let Some(addr) = configured.and_then(parse) {
        return addr;
    }
    if let Ok(text) = std::fs::read_to_string("/etc/resolv.conf") {
        for line in text.lines() {
            if let Some(ns) = line.trim().strip_prefix("nameserver") {
                if let Some(addr) = parse(ns) {
                    return addr;
                }
            }
        }
    }
    SocketAddr::from(([1, 1, 1, 1], 53))
}

pub fn build_query(id: u16, name: &str, qtype: u16) -> Vec<u8> {
    let mut q = Vec::with_capacity(32 + name.len());
    q.extend_from_slice(&id.to_be_bytes());
    q.extend_from_slice(&[0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in name.trim_end_matches('.').split('.') {
        if label.is_empty() || label.len() > 63 {
            continue;
        }
        q.push(label.len() as u8);
        q.extend_from_slice(label.as_bytes());
    }
    q.push(0);
    q.extend_from_slice(&qtype.to_be_bytes());
    q.extend_from_slice(&1u16.to_be_bytes());
    q
}

fn read_name(msg: &[u8], mut pos: usize) -> Option<(String, usize)> {
    let mut name = String::new();
    let mut end = None;
    let mut hops = 0;
    loop {
        let len = *msg.get(pos)? as usize;
        if len & 0xC0 == 0xC0 {
            let ptr = ((len & 0x3F) << 8) | *msg.get(pos + 1)? as usize;
            end.get_or_insert(pos + 2);
            pos = ptr;
            hops += 1;
            if hops > 32 {
                return None;
            }
            continue;
        }
        if len == 0 {
            end.get_or_insert(pos + 1);
            break;
        }
        let label = msg.get(pos + 1..pos + 1 + len)?;
        if !name.is_empty() {
            name.push('.');
        }
        name.push_str(&String::from_utf8_lossy(label));
        pos += 1 + len;
    }
    Some((name.to_ascii_lowercase(), end?))
}

fn u16_at(msg: &[u8], pos: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*msg.get(pos)?, *msg.get(pos + 1)?]))
}

/// `None` for malformed packets; the bool is the truncation flag.
pub fn parse(msg: &[u8], id: u16) -> Option<(Answer, bool)> {
    if u16_at(msg, 0)? != id {
        return None;
    }
    let flags = u16_at(msg, 2)?;
    let qd = u16_at(msg, 4)?;
    let an = u16_at(msg, 6)?;
    let mut pos = 12;
    for _ in 0..qd {
        pos = read_name(msg, pos)?.1 + 4;
    }
    let mut records = Vec::new();
    for _ in 0..an {
        let (_, p) = read_name(msg, pos)?;
        let rtype = u16_at(msg, p)?;
        let rdlen = u16_at(msg, p + 8)? as usize;
        let rdata = p + 10;
        let data = msg.get(rdata..rdata + rdlen)?;
        match rtype {
            A if rdlen == 4 => records.push(Rr::A(Ipv4Addr::new(data[0], data[1], data[2], data[3]))),
            AAAA if rdlen == 16 => {
                let mut b = [0u8; 16];
                b.copy_from_slice(data);
                records.push(Rr::Aaaa(Ipv6Addr::from(b)));
            }
            MX => {
                let pref = u16_at(msg, rdata)?;
                let (host, _) = read_name(msg, rdata + 2)?;
                records.push(Rr::Mx(pref, host));
            }
            TXT => {
                let mut text = Vec::new();
                let mut i = 0;
                while i < data.len() {
                    let l = data[i] as usize;
                    text.extend_from_slice(data.get(i + 1..i + 1 + l)?);
                    i += 1 + l;
                }
                records.push(Rr::Txt(String::from_utf8_lossy(&text).into_owned()));
            }
            _ => {}
        }
        pos = rdata + rdlen;
    }
    Some((Answer { rcode: (flags & 0x000F) as u8, records }, flags & 0x0200 != 0))
}

async fn over_tcp(server: SocketAddr, q: &[u8], id: u16) -> Res<Answer> {
    let mut s = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(server)).await.map_err(|_| "dns tcp timeout")??;
    let mut out = (q.len() as u16).to_be_bytes().to_vec();
    out.extend_from_slice(q);
    s.write_all(&out).await?;
    let mut len = [0u8; 2];
    tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut len)).await.map_err(|_| "dns tcp timeout")??;
    let mut buf = vec![0u8; u16::from_be_bytes(len) as usize];
    tokio::time::timeout(Duration::from_secs(5), s.read_exact(&mut buf)).await.map_err(|_| "dns tcp timeout")??;
    Ok(parse(&buf, id).ok_or("malformed dns reply")?.0)
}

pub async fn query(server: SocketAddr, name: &str, qtype: u16) -> Res<Answer> {
    if !name.is_ascii() {
        return Err(format!("'{name}' is not an ASCII domain name").into());
    }
    let bind: SocketAddr = if server.is_ipv4() { ([0, 0, 0, 0], 0).into() } else { ([0u16; 8], 0).into() };
    let mut last: crate::BoxErr = "dns query failed".into();
    for _ in 0..3 {
        let id = util::random_u64() as u16;
        let q = build_query(id, name, qtype);
        let sock = UdpSocket::bind(bind).await?;
        sock.send_to(&q, server).await?;
        let mut buf = [0u8; 4096];
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        loop {
            match tokio::time::timeout_at(deadline, sock.recv_from(&mut buf)).await {
                Err(_) => {
                    last = format!("dns timeout for {name}").into();
                    break;
                }
                Ok(Err(e)) => {
                    last = e.into();
                    break;
                }
                Ok(Ok((n, from))) => {
                    if from.ip() != server.ip() {
                        continue;
                    }
                    let Some((answer, truncated)) = parse(&buf[..n], id) else { continue };
                    if truncated {
                        return over_tcp(server, &q, id).await;
                    }
                    return Ok(answer);
                }
            }
        }
    }
    Err(last)
}

pub async fn txt(server: SocketAddr, name: &str) -> Res<Vec<String>> {
    Ok(query(server, name, TXT).await?.records.into_iter().filter_map(|r| if let Rr::Txt(t) = r { Some(t) } else { None }).collect())
}

pub async fn ips(server: SocketAddr, host: &str) -> Vec<IpAddr> {
    let mut out = Vec::new();
    for qt in [A, AAAA] {
        if let Ok(a) = query(server, host, qt).await {
            for r in a.records {
                match r {
                    Rr::A(ip) => out.push(IpAddr::V4(ip)),
                    Rr::Aaaa(ip) => out.push(IpAddr::V6(ip)),
                    _ => {}
                }
            }
        }
    }
    out
}

pub enum MxError {
    Temp(String),
    Perm(String),
}

/// MX hosts by preference; the domain itself when it has no MX (RFC 5321 5.1).
pub async fn mx(server: SocketAddr, domain: &str) -> Result<Vec<String>, MxError> {
    let a = query(server, domain, MX).await.map_err(|e| MxError::Temp(e.to_string()))?;
    if a.nxdomain() {
        return Err(MxError::Perm(format!("domain {domain} does not exist")));
    }
    if a.rcode != 0 {
        return Err(MxError::Temp(format!("dns error {} for {domain}", a.rcode)));
    }
    let mut mx: Vec<(u16, String)> = a.records.into_iter().filter_map(|r| if let Rr::Mx(p, h) = r { Some((p, h)) } else { None }).collect();
    if mx.len() == 1 && mx[0].1.is_empty() {
        return Err(MxError::Perm(format!("{domain} does not accept mail (null MX)")));
    }
    mx.sort_by_key(|m| m.0);
    if mx.is_empty() {
        return Ok(vec![domain.to_string()]);
    }
    Ok(mx.into_iter().map(|m| m.1).filter(|h| !h.is_empty()).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_and_parses() {
        let q = build_query(0x1234, "example.com", MX);
        let mut r = q.clone();
        r[2] = 0x81;
        r[3] = 0x80;
        r[7] = 2;
        // MX 10 mail.example.com, name compressed against the question
        r.extend_from_slice(&[0xC0, 12, 0, 15, 0, 1, 0, 0, 0, 60, 0, 9, 0, 10, 4, b'm', b'a', b'i', b'l', 0xC0, 12]);
        r.extend_from_slice(&[0xC0, 12, 0, 16, 0, 1, 0, 0, 0, 60, 0, 12, 11]);
        r.extend_from_slice(b"v=spf1 -all");
        let (a, tc) = parse(&r, 0x1234).unwrap();
        assert!(!tc);
        assert_eq!(a.rcode, 0);
        assert_eq!(a.records, vec![Rr::Mx(10, "mail.example.com".into()), Rr::Txt("v=spf1 -all".into())]);
        assert!(parse(&r, 0x9999).is_none());
    }

    #[test]
    fn resolver_fallback() {
        assert_eq!(resolver(Some("9.9.9.9")), "9.9.9.9:53".parse().unwrap());
        assert_eq!(resolver(Some("127.0.0.1:5353")), "127.0.0.1:5353".parse().unwrap());
    }
}
