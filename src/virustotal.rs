//! Optional attachment check against VirusTotal. Only SHA-256 hashes leave the server, never files.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::{httpc, util};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub malicious: u32,
    pub suspicious: u32,
    pub engines: u32,
    pub checked: i64,
}

impl Report {
    pub fn known(&self) -> bool {
        self.engines > 0
    }

    /// A line for the reader, or None when nothing flagged the file.
    pub fn warning(&self) -> Option<String> {
        match (self.malicious, self.suspicious) {
            (0, 0) => None,
            (0, s) => Some(format!("VirusTotal: {s} of {} scanners find it suspicious", self.engines)),
            (m, _) => Some(format!("VirusTotal: {m} of {} scanners flag it as malware", self.engines)),
        }
    }
}

const KNOWN_TTL: i64 = 7 * 86400;
const UNKNOWN_TTL: i64 = 86400;

pub fn sha256_hex(data: &[u8]) -> String {
    ring::digest::digest(&ring::digest::SHA256, data).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// What an earlier lookup found, without asking again.
pub async fn cached(app: &App, hash: &str) -> Option<Report> {
    let r: Report = app.store.kv_json(&format!("vt:{hash}")).await.ok().flatten()?;
    let ttl = if r.known() { KNOWN_TTL } else { UNKNOWN_TTL };
    (util::now() - r.checked < ttl).then_some(r)
}

fn parse(body: &[u8]) -> Option<Report> {
    let v: serde_json::Value = serde_json::from_slice(body).ok()?;
    let stats = v["data"]["attributes"]["last_analysis_stats"].as_object()?;
    let n = |k: &str| stats.get(k).and_then(|x| x.as_u64()).unwrap_or(0) as u32;
    Some(Report {
        malicious: n("malicious"),
        suspicious: n("suspicious"),
        engines: stats.values().filter_map(|x| x.as_u64()).sum::<u64>() as u32,
        checked: util::now(),
    })
}

/// Looks the hash up when a key is set. Quota errors and timeouts give None, so mail is never held up.
pub async fn lookup(app: &App, hash: &str) -> Option<Report> {
    let key = app.settings().security.virustotal_key;
    if key.trim().is_empty() {
        return None;
    }
    if let Some(r) = cached(app, hash).await {
        return Some(r);
    }
    let url = format!("https://www.virustotal.com/api/v3/files/{hash}");
    let resp = httpc::fetch(&url, 512 << 10, &[("x-apikey", key.trim()), ("Accept", "application/json")], Duration::from_secs(8)).await;
    let report = match resp {
        Ok(r) if r.status == 200 => parse(&r.body)?,
        Ok(r) if r.status == 404 => Report { checked: util::now(), ..Default::default() },
        Ok(r) => {
            crate::debug!("VirusTotal answered {} for {hash}", r.status);
            return None;
        }
        Err(e) => {
            crate::debug!("VirusTotal lookup failed: {e}");
            return None;
        }
    };
    let _ = app.store.kv_put_json(&format!("vt:{hash}"), &report).await;
    Some(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_analysis_stats() {
        let body =
            br#"{"data":{"attributes":{"last_analysis_stats":{"malicious":3,"suspicious":1,"undetected":60,"harmless":0,"timeout":2}}}}"#;
        let r = parse(body).unwrap();
        assert_eq!((r.malicious, r.suspicious, r.engines), (3, 1, 66));
        assert_eq!(r.warning().unwrap(), "VirusTotal: 3 of 66 scanners flag it as malware");
        assert_eq!(Report { engines: 70, ..Default::default() }.warning(), None);
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }
}
