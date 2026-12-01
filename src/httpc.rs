use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use crate::wire::{Io, Wire};
use crate::{Res, VERSION};

pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || o[0] == 0
                || (o[0] == 100 && (64..128).contains(&o[1])))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let s = v6.segments();
            !(v6.is_loopback() || v6.is_unspecified() || v6.is_multicast() || (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80)
        }
    }
}

struct Url {
    https: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse_url(url: &str) -> Res<Url> {
    let (https, rest) = if let Some(r) = url.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("http://") {
        (false, r)
    } else {
        return Err("only http and https urls are supported".into());
    };
    let (authority, path) = match rest.find(['/', '?']) {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    let path = if path.starts_with('?') { format!("/{path}") } else { path };
    let authority = authority.rsplit('@').next().unwrap_or(authority);
    let default_port = if https { 443 } else { 80 };
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let (h, after) = rest.split_once(']').ok_or("bad ipv6 host")?;
        (h.to_string(), after.strip_prefix(':').map(|p| p.parse()).transpose().map_err(|_| "bad port")?.unwrap_or(default_port))
    } else {
        match authority.split_once(':') {
            Some((h, p)) => (h.to_string(), p.parse().map_err(|_| "bad port")?),
            None => (authority.to_string(), default_port),
        }
    };
    if host.is_empty() {
        return Err("url has no host".into());
    }
    Ok(Url { https, host, port, path })
}

/// POST and return the status code. `public_only` refuses private and loopback targets,
/// for urls that come from incoming mail.
pub async fn post(url: &str, headers: &[(&str, String)], body: &[u8], public_only: bool) -> Res<u16> {
    let u = parse_url(url)?;
    if public_only && !u.https {
        return Err("only https links are followed".into());
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((u.host.as_str(), u.port)).await?.collect();
    let addr = addrs.into_iter().find(|a| !public_only || is_public(a.ip())).ok_or("host resolves to no usable address")?;
    let tcp = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(addr)).await.map_err(|_| "connect timed out")??;
    let io: Box<dyn Io> = if u.https {
        let name = rustls::pki_types::ServerName::try_from(u.host.clone())?;
        Box::new(TlsConnector::from(crate::tls::client_config(true)).connect(name, tcp).await?)
    } else {
        Box::new(tcp)
    };
    let mut w = Wire::new(io);
    let host_header =
        if (u.https && u.port == 443) || (!u.https && u.port == 80) { u.host.clone() } else { format!("{}:{}", u.host, u.port) };
    let mut req = format!(
        "POST {} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: wren/{VERSION}\r\nContent-Length: {}\r\nConnection: close\r\n",
        u.path,
        body.len()
    );
    for (k, v) in headers {
        if !k.contains(['\r', '\n']) && !v.contains(['\r', '\n']) {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
    }
    req.push_str("\r\n");
    let mut data = req.into_bytes();
    data.extend_from_slice(body);
    tokio::time::timeout(Duration::from_secs(20), async {
        w.send(&data).await?;
        let line = w.read_line(8192).await?.ok_or("connection closed")?;
        let line = String::from_utf8_lossy(&line);
        let code = line.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or_else(|| format!("bad status line: {line}"))?;
        Ok::<u16, crate::BoxErr>(code)
    })
    .await
    .map_err(|_| "request timed out")?
}

pub struct Fetched {
    pub status: u16,
    pub content_type: String,
    pub body: Vec<u8>,
    pub location: Option<String>,
}

fn unchunk(data: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let mut rest = data;
    loop {
        let nl = rest.windows(2).position(|w| w == b"\r\n")?;
        let size = usize::from_str_radix(std::str::from_utf8(&rest[..nl]).ok()?.split(';').next()?.trim(), 16).ok()?;
        rest = &rest[nl + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(rest.get(..size)?);
        rest = rest.get(size + 2..)?;
    }
}

/// GET with a size cap; `public_only` as in [`post`].
pub async fn get(url: &str, max: usize, public_only: bool) -> Res<Fetched> {
    request(url, max, public_only, &[], Duration::from_secs(20)).await
}

/// GET from a public HTTPS address, following up to five redirects.
pub async fn fetch(url: &str, max: usize, headers: &[(&str, &str)], timeout: Duration) -> Res<Fetched> {
    let mut url = url.to_string();
    for _ in 0..6 {
        let r = request(&url, max, true, headers, timeout).await?;
        if !matches!(r.status, 301 | 302 | 303 | 307 | 308) {
            return Ok(r);
        }
        match r.location {
            Some(next) if next.starts_with("https://") => url = next,
            _ => return Err("redirect to a non-https address".into()),
        }
    }
    Err("too many redirects".into())
}

async fn request(url: &str, max: usize, public_only: bool, headers: &[(&str, &str)], timeout: Duration) -> Res<Fetched> {
    let u = parse_url(url)?;
    if public_only && !u.https {
        return Err("only https links are followed".into());
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((u.host.as_str(), u.port)).await?.collect();
    let addr = addrs.into_iter().find(|a| !public_only || is_public(a.ip())).ok_or("host resolves to no usable address")?;
    let tcp = tokio::time::timeout(Duration::from_secs(10), TcpStream::connect(addr)).await.map_err(|_| "connect timed out")??;
    let io: Box<dyn Io> = if u.https {
        let name = rustls::pki_types::ServerName::try_from(u.host.clone())?;
        Box::new(TlsConnector::from(crate::tls::client_config(true)).connect(name, tcp).await?)
    } else {
        Box::new(tcp)
    };
    let mut w = Wire::new(io);
    let host_header =
        if (u.https && u.port == 443) || (!u.https && u.port == 80) { u.host.clone() } else { format!("{}:{}", u.host, u.port) };
    let mut req = format!("GET {} HTTP/1.1\r\nHost: {host_header}\r\nUser-Agent: wren/{VERSION}\r\nConnection: close\r\n", u.path);
    for (k, v) in headers {
        if !k.contains(['\r', '\n', ':']) && !v.contains(['\r', '\n']) {
            req.push_str(&format!("{k}: {v}\r\n"));
        }
    }
    req.push_str("\r\n");
    tokio::time::timeout(timeout, async {
        w.send(req.as_bytes()).await?;
        let line = w.read_line(8192).await?.ok_or("connection closed")?;
        let line = String::from_utf8_lossy(&line).into_owned();
        let status = line.split_whitespace().nth(1).and_then(|c| c.parse().ok()).ok_or_else(|| format!("bad status line: {line}"))?;
        let (mut content_type, mut chunked, mut location) = (String::new(), false, None);
        loop {
            let h = w.read_line(8192).await?.ok_or("connection closed")?;
            if h.is_empty() {
                break;
            }
            let h = String::from_utf8_lossy(&h).into_owned();
            if let Some((k, v)) = h.split_once(':') {
                match k.trim().to_ascii_lowercase().as_str() {
                    "content-type" => content_type = v.trim().to_ascii_lowercase(),
                    "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
                    "location" => location = Some(v.trim().to_string()),
                    _ => {}
                }
            }
        }
        let raw = w.read_to_end(max + 1).await?;
        if raw.len() > max {
            return Err("response too large".into());
        }
        let body = if chunked { unchunk(&raw).ok_or("bad chunked body")? } else { raw };
        Ok::<Fetched, crate::BoxErr>(Fetched { status, content_type, body, location })
    })
    .await
    .map_err(|_| "request timed out")?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn urls() {
        let u = parse_url("https://hooks.example.com/a/b?x=1").unwrap();
        assert!(u.https && u.host == "hooks.example.com" && u.port == 443 && u.path == "/a/b?x=1");
        let u = parse_url("http://127.0.0.1:9000").unwrap();
        assert!(!u.https && u.port == 9000 && u.path == "/");
        let u = parse_url("http://[::1]:8080/x").unwrap();
        assert_eq!((u.host.as_str(), u.port), ("::1", 8080));
        assert!(parse_url("ftp://x").is_err());
    }

    #[test]
    fn public_addresses() {
        for ip in [
            "10.0.0.1",
            "127.0.0.1",
            "192.168.1.1",
            "172.16.5.5",
            "169.254.1.1",
            "100.64.0.1",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:10.0.0.1",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in ["1.1.1.1", "8.8.8.8", "2606:4700::1111"] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
    }
}
