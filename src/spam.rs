use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;

use crate::app::App;
use crate::store::Store;
use crate::{Res, dns, httpc, mime, util};

#[derive(Debug, Default, Clone)]
pub struct Verdict {
    pub score: f32,
    pub reasons: Vec<String>,
    pub spf: Option<Spf>,
}

impl Verdict {
    fn add(&mut self, points: f32, why: impl Into<String>) {
        self.score += points;
        self.reasons.push(format!("{} ({points:+.1})", why.into()));
    }
}

pub struct Context<'a> {
    pub peer: Option<IpAddr>,
    /// Pulled from a linked account over IMAP: no SMTP session to judge, but the provider's own verdict.
    pub fetched: bool,
    pub helo: &'a str,
    pub mail_from: &'a str,
}

const SPAM_PHRASES: [&str; 26] = [
    "viagra",
    "cialis",
    "casino",
    "lottery",
    "jackpot",
    "you have won",
    "you've won",
    "claim your prize",
    "act now",
    "100% free",
    "risk-free",
    "no credit check",
    "inheritance",
    "beneficiary",
    "wire transfer",
    "crypto investment",
    "bitcoin investment",
    "double your",
    "work from home",
    "miracle",
    "weight loss",
    "sie haben gewonnen",
    "gewinnbenachrichtigung",
    "erbschaft",
    "dringende antwort",
    "kostenlos testen",
];

const ODD_TLDS: [&str; 14] =
    [".xyz", ".top", ".click", ".loan", ".work", ".gq", ".tk", ".ml", ".cf", ".ga", ".rest", ".country", ".zip", ".mov"];

pub async fn check(app: &App, cx: &Context<'_>, raw: &[u8]) -> Verdict {
    let s = app.settings();
    let mut v = Verdict::default();
    if !s.spam.enabled {
        return v;
    }
    let h = mime::headers(raw);
    let parsed = mime::parse(raw);
    if mime::get(&h, "message-id").is_none() {
        v.add(1.0, "no Message-ID");
    }
    if mime::get(&h, "date").is_none() {
        v.add(0.8, "no Date header");
    }
    let from_header = mime::get(&h, "from").unwrap_or("");
    let from = mime::address_in(from_header);
    if from.is_empty() {
        v.add(2.0, "no From address");
    }
    let from_domain = util::domain_of(&from).to_string();
    if s.is_local_domain(&from_domain) {
        v.add(3.0, "claims to be from your own domain");
    }
    let name = mime::display_name(from_header);
    if name.contains('@') && !name.to_ascii_lowercase().contains(&from) {
        v.add(2.0, "display name shows a different address");
    }
    if ODD_TLDS.iter().any(|t| from_domain.ends_with(t)) {
        v.add(1.0, "sender uses an unusual top-level domain");
    }

    let subject = mime::decode_words(mime::get(&h, "subject").unwrap_or(""));
    if subject.trim().is_empty() {
        v.add(0.5, "empty subject");
    }
    let letters: Vec<char> = subject.chars().filter(|c| c.is_alphabetic()).collect();
    if letters.len() >= 8 && letters.iter().filter(|c| c.is_uppercase()).count() * 10 >= letters.len() * 7 {
        v.add(1.5, "subject in capitals");
    }
    if subject.contains("!!") || subject.contains("$$") || subject.contains("€€") {
        v.add(0.8, "subject with repeated ! or currency signs");
    }

    let body = match (&parsed.text, &parsed.html) {
        (Some(t), _) => t.clone(),
        (None, Some(html)) => mime::strip_html(html),
        _ => String::new(),
    };
    let haystack = format!("{} {}", subject, body.chars().take(8000).collect::<String>()).to_lowercase();
    let hits = SPAM_PHRASES.iter().filter(|p| haystack.contains(*p)).take(4).count();
    if hits > 0 {
        v.add(1.0 * hits as f32, format!("{hits} typical spam phrase(s)"));
    }
    if parsed.text.is_none() && parsed.html.is_some() {
        v.add(0.7, "HTML only, no text part");
    }
    let html = parsed.html.as_deref().unwrap_or("").to_ascii_lowercase();
    let links = html.matches("href=").count();
    if links > 25 {
        v.add(1.0, format!("{links} links"));
    }
    if html.contains("href=\"http://1") || html.contains("href=\"http://2") || html.contains("href=\"http://[") {
        v.add(2.0, "links to bare IP addresses");
    }

    let helo = cx.helo.trim_matches(['[', ']']);
    if !cx.fetched && (helo.parse::<IpAddr>().is_ok() || !helo.contains('.')) {
        v.add(0.8, "client did not greet with a host name");
    }
    if cx.fetched && provider_flagged(&h) {
        v.add(s.spam.threshold.max(1.0), "marked as spam by the provider");
    }

    if let Some(ip) = cx.peer {
        if s.spam.check_spf {
            let domain = if cx.mail_from.is_empty() { helo.to_string() } else { util::domain_of(cx.mail_from).to_string() };
            if !domain.is_empty() {
                let mut lookups = 0;
                let result = spf(app.dns, canonical(ip), &domain, &mut lookups).await;
                match result {
                    Spf::Pass => v.add(-1.0, "SPF pass"),
                    Spf::Fail => v.add(3.5, "SPF fail"),
                    Spf::SoftFail => v.add(1.5, "SPF softfail"),
                    _ => {}
                }
                v.spf = Some(result);
            }
        }
        if let IpAddr::V4(v4) = canonical(ip) {
            if httpc::is_public(IpAddr::V4(v4)) {
                let o = v4.octets();
                for list in &s.spam.dnsbl {
                    let name = format!("{}.{}.{}.{}.{list}", o[3], o[2], o[1], o[0]);
                    if let Ok(a) = dns::query(app.dns, &name, dns::A).await {
                        if !a.records.is_empty() {
                            v.add(3.0, format!("listed on {list}"));
                        }
                    }
                }
            }
        }
    }

    if s.spam.bayes {
        if let Some(p) = app.bayes.probability(raw).await {
            if p > 0.95 {
                v.add(4.0, format!("Bayes {:.0}% spam", p * 100.0));
            } else if p > 0.8 {
                v.add(2.0, format!("Bayes {:.0}% spam", p * 100.0));
            } else if p < 0.2 {
                v.add(-1.5, format!("Bayes {:.0}% spam", p * 100.0));
            }
        }
    }
    for (i, a) in parsed.attachments.iter().filter(|a| a.content_id.is_none()).take(10).enumerate() {
        let Some((_, data)) = parsed.attachment(a.index) else { continue };
        match crate::archive::inspect(data) {
            Some(crate::archive::Finding::Bomb(why)) => v.add(6.0, format!("{} looks like a zip bomb: {why}", a.filename)),
            Some(crate::archive::Finding::Note(why)) => v.add(0.5, format!("{} {why}", a.filename)),
            None => {}
        }
        // The free VirusTotal key allows four lookups a minute.
        if i < 4 {
            if let Some(r) = crate::virustotal::lookup(app, &crate::virustotal::sha256_hex(data)).await {
                match (r.malicious, r.warning()) {
                    (m, Some(w)) if m >= 2 => v.add(10.0, format!("{}: {w}", a.filename)),
                    (_, Some(w)) => v.add(2.0, format!("{}: {w}", a.filename)),
                    _ => {}
                }
            }
        }
    }
    v.score = (v.score * 10.0).round() / 10.0;
    v
}

/// X-Spam-Flag / X-Spam-Status as SpamAssassin, GMX, web.de and others set them.
fn provider_flagged(h: &[(String, String)]) -> bool {
    let yes = |name: &str| mime::get(h, name).is_some_and(|v| v.trim_start().to_ascii_lowercase().starts_with("yes"));
    yes("x-spam-flag") || yes("x-spam-status") || yes("x-spam")
}

fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map(IpAddr::V4).unwrap_or(ip),
        v4 => v4,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Spf {
    Pass,
    Fail,
    SoftFail,
    Neutral,
    None,
    TempError,
    PermError,
}

impl Spf {
    pub fn name(self) -> &'static str {
        match self {
            Spf::Pass => "pass",
            Spf::Fail => "fail",
            Spf::SoftFail => "softfail",
            Spf::Neutral => "neutral",
            Spf::None => "none",
            Spf::TempError => "temperror",
            Spf::PermError => "permerror",
        }
    }
}

fn bits(ip: IpAddr) -> (u128, u32) {
    match ip {
        IpAddr::V4(v4) => (u32::from(v4) as u128, 32),
        IpAddr::V6(v6) => (u128::from(v6), 128),
    }
}

pub fn in_prefix(ip: IpAddr, net: IpAddr, len: u32) -> bool {
    let (a, width) = bits(ip);
    let (b, width_b) = bits(net);
    if width != width_b || len > width {
        return false;
    }
    if len == 0 {
        return true;
    }
    let shift = width - len;
    (a >> shift) == (b >> shift)
}

fn cidr(ip: IpAddr, spec: &str) -> bool {
    let (net, len) = spec.split_once('/').unwrap_or((spec, ""));
    let Ok(net) = net.parse::<IpAddr>() else { return false };
    let len = len.parse().unwrap_or(if net.is_ipv4() { 32 } else { 128 });
    in_prefix(ip, net, len)
}

/// `a`, `a:host`, `a/24`, `mx:host/24//64` to host and prefix lengths.
fn target<'a>(rest: &'a str, domain: &'a str) -> (&'a str, u32, u32) {
    let (host, lens) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let host = host.strip_prefix(':').filter(|h| !h.is_empty()).unwrap_or(domain);
    let (v4, v6) = match lens.strip_prefix('/') {
        Some(l) => match l.split_once("//") {
            Some((a, b)) => (a.parse().unwrap_or(32), b.parse().unwrap_or(128)),
            None if l.starts_with('/') => (32, l[1..].parse().unwrap_or(128)),
            None => (l.parse().unwrap_or(32), 128),
        },
        None => (32, 128),
    };
    (host, v4, v6)
}

fn any_match(ip: IpAddr, addrs: &[IpAddr], v4: u32, v6: u32) -> bool {
    addrs.iter().any(|a| in_prefix(ip, *a, if a.is_ipv4() { v4 } else { v6 }))
}

/// RFC 7208 without macros, PTR and exists.
pub fn spf<'a>(server: SocketAddr, ip: IpAddr, domain: &'a str, lookups: &'a mut u32) -> Pin<Box<dyn Future<Output = Spf> + Send + 'a>> {
    Box::pin(async move {
        let txts = match dns::txt(server, domain).await {
            Ok(t) => t,
            Err(_) => return Spf::TempError,
        };
        let records: Vec<&String> =
            txts.iter().filter(|t| t.eq_ignore_ascii_case("v=spf1") || t.to_ascii_lowercase().starts_with("v=spf1 ")).collect();
        let record = match records.as_slice() {
            [] => return Spf::None,
            [one] => (*one).clone(),
            _ => return Spf::PermError,
        };
        let mut redirect = None;
        for term in record.split_whitespace().skip(1) {
            let (q, mech) = match term.as_bytes()[0] {
                b'+' => (Spf::Pass, &term[1..]),
                b'-' => (Spf::Fail, &term[1..]),
                b'~' => (Spf::SoftFail, &term[1..]),
                b'?' => (Spf::Neutral, &term[1..]),
                _ => (Spf::Pass, term),
            };
            let m = mech.to_ascii_lowercase();
            if let Some(r) = m.strip_prefix("redirect=") {
                redirect = Some(r.to_string());
                continue;
            }
            let matched = if m == "all" {
                true
            } else if let Some(c) = m.strip_prefix("ip4:").or_else(|| m.strip_prefix("ip6:")) {
                cidr(ip, c)
            } else if m == "a" || m.starts_with("a:") || m.starts_with("a/") {
                *lookups += 1;
                if *lookups > 10 {
                    return Spf::PermError;
                }
                let (host, v4, v6) = target(&m[1..], domain);
                any_match(ip, &dns::ips(server, host).await, v4, v6)
            } else if m == "mx" || m.starts_with("mx:") || m.starts_with("mx/") {
                *lookups += 1;
                if *lookups > 10 {
                    return Spf::PermError;
                }
                let (host, v4, v6) = target(&m[2..], domain);
                let hosts = match dns::mx(server, host).await {
                    Ok(h) => h,
                    Err(dns::MxError::Temp(_)) => return Spf::TempError,
                    Err(dns::MxError::Perm(_)) => Vec::new(),
                };
                let mut hit = false;
                for h in hosts.iter().take(10) {
                    if any_match(ip, &dns::ips(server, h).await, v4, v6) {
                        hit = true;
                        break;
                    }
                }
                hit
            } else if let Some(d) = m.strip_prefix("include:") {
                *lookups += 1;
                if *lookups > 10 {
                    return Spf::PermError;
                }
                match spf(server, ip, d, lookups).await {
                    Spf::Pass => true,
                    Spf::TempError => return Spf::TempError,
                    Spf::PermError | Spf::None => return Spf::PermError,
                    _ => false,
                }
            } else if m.starts_with("exists:") || m.starts_with("ptr") {
                *lookups += 1;
                false
            } else {
                continue;
            };
            if matched {
                return q;
            }
        }
        if let Some(r) = redirect {
            *lookups += 1;
            if *lookups > 10 {
                return Spf::PermError;
            }
            return match spf(server, ip, &r, lookups).await {
                Spf::None => Spf::PermError,
                other => other,
            };
        }
        Spf::Neutral
    })
}

#[derive(Serialize, Deserialize, Default)]
struct BayesData {
    spam: u32,
    ham: u32,
    /// token -> [spam count, ham count]
    tokens: HashMap<String, [u32; 2]>,
}

/// Naive Bayes in Robinson's form, trained by moving mail in and out of Spam.
pub struct Bayes {
    data: Mutex<BayesData>,
}

const MAX_TOKENS: usize = 60_000;

pub fn tokens(raw: &[u8]) -> HashSet<String> {
    let h = mime::headers(raw);
    let p = mime::parse(raw);
    let mut out = HashSet::new();
    let subject = mime::decode_words(mime::get(&h, "subject").unwrap_or("")).to_lowercase();
    for w in subject.split(|c: char| !c.is_alphanumeric()).filter(|w| (3..=24).contains(&w.chars().count())) {
        out.insert(format!("s:{w}"));
    }
    let from = mime::address_in(mime::get(&h, "from").unwrap_or(""));
    if !from.is_empty() {
        out.insert(format!("f:{}", util::domain_of(&from)));
    }
    let body = match (&p.text, &p.html) {
        (Some(t), _) => t.clone(),
        (None, Some(html)) => {
            out.insert("x:html-only".into());
            mime::strip_html(html)
        }
        _ => String::new(),
    };
    for w in body.chars().take(20_000).collect::<String>().to_lowercase().split(|c: char| !c.is_alphanumeric()) {
        let n = w.chars().count();
        if (3..=24).contains(&n) && !w.chars().all(|c| c.is_ascii_digit()) {
            out.insert(w.to_string());
        }
    }
    out
}

impl Bayes {
    pub async fn load(store: &Store) -> Bayes {
        let data = store.kv_json::<BayesData>("bayes").await.ok().flatten().unwrap_or_default();
        Bayes { data: Mutex::new(data) }
    }

    pub async fn counts(&self) -> (u32, u32) {
        let d = self.data.lock().await;
        (d.spam, d.ham)
    }

    pub async fn learn(&self, store: &Store, raw: &[u8], spam: bool) -> Res<()> {
        let toks = tokens(raw);
        let json = {
            let mut d = self.data.lock().await;
            if spam {
                d.spam += 1;
            } else {
                d.ham += 1;
            }
            let slot = if spam { 0 } else { 1 };
            for t in toks {
                d.tokens.entry(t).or_default()[slot] += 1;
            }
            if d.tokens.len() > MAX_TOKENS {
                d.tokens.retain(|_, c| c[0] + c[1] > 1);
            }
            serde_json::to_string(&*d)?
        };
        store.kv_put("bayes", &json).await
    }

    /// `None` until both classes have at least ten examples.
    pub async fn probability(&self, raw: &[u8]) -> Option<f32> {
        let toks = tokens(raw);
        let d = self.data.lock().await;
        if d.spam < 10 || d.ham < 10 {
            return None;
        }
        let (ns, nh) = (d.spam as f64, d.ham as f64);
        let mut probs: Vec<f64> = toks
            .iter()
            .filter_map(|t| {
                let [s, h] = *d.tokens.get(t)?;
                let total = (s + h) as f64;
                let ps = (s as f64 / ns).min(1.0);
                let ph = (h as f64 / nh).min(1.0);
                if ps + ph == 0.0 {
                    return None;
                }
                let p = (0.5 + total * (ps / (ps + ph))) / (1.0 + total);
                Some(p.clamp(0.01, 0.99))
            })
            .collect();
        if probs.len() < 3 {
            return None;
        }
        probs.sort_by(|a, b| (b - 0.5).abs().total_cmp(&(a - 0.5).abs()));
        probs.truncate(15);
        let (ls, lh): (f64, f64) = probs.iter().fold((0.0, 0.0), |(s, h), p| (s + p.ln(), h + (1.0 - p).ln()));
        Some((1.0 / (1.0 + (lh - ls).exp())) as f32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefixes() {
        let ip: IpAddr = "192.0.2.77".parse().unwrap();
        assert!(cidr(ip, "192.0.2.0/24"));
        assert!(!cidr(ip, "192.0.3.0/24"));
        assert!(cidr(ip, "192.0.2.77"));
        assert!(cidr(ip, "0.0.0.0/0"));
        assert!(!cidr(ip, "2001:db8::/32"));
        let v6: IpAddr = "2001:db8::5".parse().unwrap();
        assert!(cidr(v6, "2001:db8::/32"));
    }

    #[test]
    fn spf_targets() {
        assert_eq!(target("", "example.com"), ("example.com", 32, 128));
        assert_eq!(target(":mail.example.com/24", "example.com"), ("mail.example.com", 24, 128));
        assert_eq!(target("/24//64", "example.com"), ("example.com", 24, 64));
        assert_eq!(target("//64", "example.com"), ("example.com", 32, 64));
    }

    #[tokio::test]
    async fn bayes_learns() {
        let dir = std::env::temp_dir().join(format!("wren-bayes-{}", util::new_id()));
        let store = Store::open(&format!("maildir:{}", dir.display()), "").await.unwrap();
        let bayes = Bayes { data: Mutex::new(BayesData::default()) };
        let spam = b"From: a@spam.example\r\nSubject: cheap pills casino jackpot\r\n\r\nbuy cheap pills now casino jackpot winner";
        let ham = b"From: anna@example.org\r\nSubject: meeting notes\r\n\r\nhere are the notes from our meeting about the roadmap";
        assert!(bayes.probability(spam).await.is_none());
        for _ in 0..12 {
            bayes.learn(&store, spam, true).await.unwrap();
            bayes.learn(&store, ham, false).await.unwrap();
        }
        assert!(bayes.probability(spam).await.unwrap() > 0.9);
        assert!(bayes.probability(ham).await.unwrap() < 0.1);
        let reloaded = Bayes::load(&store).await;
        assert_eq!(reloaded.counts().await, (12, 12));
        let _ = std::fs::remove_dir_all(dir);
    }
}
