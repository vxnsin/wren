use ring::rand::SystemRandom;
use ring::signature::{RSA_PKCS1_SHA256, RsaKeyPair};
use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::{Res, mime, util};

/// A DKIM key for one domain. Off until the admin creates one.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Key {
    pub selector: String,
    /// base64 PKCS#8
    pub private: String,
    /// base64 SubjectPublicKeyInfo, as published in DNS
    pub public: String,
    pub created: i64,
    pub enabled: bool,
}

const SIGNED: [&str; 12] = [
    "from",
    "to",
    "cc",
    "subject",
    "date",
    "message-id",
    "reply-to",
    "in-reply-to",
    "references",
    "mime-version",
    "content-type",
    "content-transfer-encoding",
];

pub fn generate(selector: &str) -> Res<Key> {
    use rsa::pkcs8::{EncodePrivateKey, EncodePublicKey};
    let k = rsa::RsaPrivateKey::new(&mut rand_core::OsRng, 2048)?;
    let private = k.to_pkcs8_der()?.as_bytes().to_vec();
    let public = rsa::RsaPublicKey::from(&k).to_public_key_der()?.as_bytes().to_vec();
    Ok(Key {
        selector: selector.into(),
        private: util::b64_encode(&private),
        public: util::b64_encode(&public),
        created: util::now(),
        enabled: true,
    })
}

pub fn record_name(domain: &str, k: &Key) -> String {
    format!("{}._domainkey.{domain}", k.selector)
}

pub fn record_value(k: &Key) -> String {
    format!("v=DKIM1; k=rsa; p={}", k.public)
}

pub async fn load(app: &App, domain: &str) -> Option<Key> {
    app.store.kv_json(&format!("dkim:{domain}")).await.ok().flatten()
}

pub async fn save(app: &App, domain: &str, k: &Key) -> Res<()> {
    app.store.kv_put_json(&format!("dkim:{domain}"), k).await
}

fn relaxed_header(name: &str, value: &str) -> String {
    format!("{}:{}\r\n", name.to_ascii_lowercase(), value.split_whitespace().collect::<Vec<_>>().join(" "))
}

pub fn relaxed_body(body: &[u8]) -> Vec<u8> {
    let text = String::from_utf8_lossy(body).replace("\r\n", "\n");
    let mut lines: Vec<String> =
        text.split('\n').map(|l| l.split([' ', '\t']).filter(|s| !s.is_empty()).collect::<Vec<_>>().join(" ")).collect();
    // keep leading whitespace collapsed to one space, as relaxed body canonicalization does
    for (l, orig) in lines.iter_mut().zip(text.split('\n')) {
        if !l.is_empty() && orig.starts_with([' ', '\t']) {
            l.insert(0, ' ');
        }
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    if lines.is_empty() {
        return Vec::new();
    }
    let mut out = lines.join("\r\n");
    out.push_str("\r\n");
    out.into_bytes()
}

/// Prepends a DKIM-Signature (rsa-sha256, relaxed/relaxed).
pub fn sign(raw: &[u8], domain: &str, key: &Key) -> Res<Vec<u8>> {
    let (_, body) = mime::split_head(raw);
    let headers = mime::headers(raw);
    let mut canon = String::new();
    let mut names = Vec::new();
    for n in SIGNED {
        if let Some((k, v)) = headers.iter().rev().find(|(k, _)| k.eq_ignore_ascii_case(n)) {
            canon.push_str(&relaxed_header(k, v));
            names.push(n);
        }
    }
    let bh = util::b64_encode(ring::digest::digest(&ring::digest::SHA256, &relaxed_body(body)).as_ref());
    let value = format!(
        "v=1; a=rsa-sha256; c=relaxed/relaxed; d={domain}; s={}; t={}; h={}; bh={bh}; b=",
        key.selector,
        util::now(),
        names.join(":")
    );
    canon.push_str(&format!("dkim-signature:{value}"));
    let der = util::b64_decode(&key.private).ok_or("bad DKIM key")?;
    let pair = RsaKeyPair::from_pkcs8(&der).map_err(|e| format!("DKIM key: {e:?}"))?;
    let mut sig = vec![0u8; pair.public().modulus_len()];
    pair.sign(&RSA_PKCS1_SHA256, &SystemRandom::new(), canon.as_bytes(), &mut sig).map_err(|e| format!("DKIM signing: {e:?}"))?;
    let b = util::b64_encode(&sig);
    let folded: Vec<&str> = b.as_bytes().chunks(72).map(|c| std::str::from_utf8(c).unwrap_or("")).collect();
    let head = value.trim_end_matches("b=").trim_end();
    let mut out = format!("DKIM-Signature: {head}\r\n\tb={}\r\n", folded.join("\r\n\t")).into_bytes();
    out.extend_from_slice(raw);
    Ok(out)
}

/// Signs when the From domain is local and has an enabled key; otherwise returns the message unchanged.
pub async fn maybe_sign(app: &App, raw: Vec<u8>) -> Vec<u8> {
    let from = mime::address_in(mime::get(&mime::headers(&raw), "from").unwrap_or(""));
    let domain = util::domain_of(&from).to_string();
    if domain.is_empty() || !app.settings().is_local_domain(&domain) {
        return raw;
    }
    match load(app, &domain).await {
        Some(k) if k.enabled => match sign(&raw, &domain, &k) {
            Ok(signed) => signed,
            Err(e) => {
                crate::warn!("DKIM for {domain}: {e}");
                raw
            }
        },
        _ => raw,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relaxed_body_rules() {
        assert_eq!(relaxed_body(b"a  b \t\r\n\r\n\r\n"), b"a b\r\n");
        assert_eq!(relaxed_body(b""), b"");
        assert_eq!(relaxed_body(b"\r\n\r\n"), b"");
        assert_eq!(relaxed_body(b"  x"), b" x\r\n");
    }

    #[test]
    fn signs_and_verifies() {
        use rsa::pkcs1::EncodeRsaPublicKey;
        use rsa::pkcs8::DecodePrivateKey;
        let key = generate("wren").unwrap();
        let raw = b"From: Luis <luis@example.com>\r\nTo: a@example.org\r\nSubject:  Hi   there\r\nDate: Tue, 01 Dec 2026 10:00:00 +0000\r\n\r\nHello  world \r\n\r\n";
        let signed = sign(raw, "example.com", &key).unwrap();
        let text = String::from_utf8(signed.clone()).unwrap();
        assert!(text.starts_with("DKIM-Signature: v=1; a=rsa-sha256; c=relaxed/relaxed; d=example.com; s=wren;"));
        assert!(text.contains("h=from:to:subject:date;"));

        // verify the way a receiver does: rebuild the canonical header block and check the signature
        let hdr = &text[..text.find("\r\nFrom:").unwrap()];
        let unfolded = hdr.replace("\r\n\t", " ");
        let value = unfolded.trim_start_matches("DKIM-Signature: ");
        let b_pos = value.find(" b=").unwrap();
        let sig = util::b64_decode(&value[b_pos + 3..].replace(' ', "")).unwrap();
        let without_b = format!("{}b=", &value[..b_pos + 1]);
        let mut canon = String::new();
        for (k, v) in [
            ("from", "Luis <luis@example.com>"),
            ("to", "a@example.org"),
            ("subject", "Hi there"),
            ("date", "Tue, 01 Dec 2026 10:00:00 +0000"),
        ] {
            canon.push_str(&format!("{k}:{v}\r\n"));
        }
        canon.push_str(&format!("dkim-signature:{}", without_b.split_whitespace().collect::<Vec<_>>().join(" ")));
        let private = rsa::RsaPrivateKey::from_pkcs8_der(&util::b64_decode(&key.private).unwrap()).unwrap();
        let pkcs1 = rsa::RsaPublicKey::from(&private).to_pkcs1_der().unwrap();
        let public = ring::signature::UnparsedPublicKey::new(&ring::signature::RSA_PKCS1_2048_8192_SHA256, pkcs1.as_bytes());
        public.verify(canon.as_bytes(), &sig).expect("signature verifies");

        let bh = util::b64_encode(ring::digest::digest(&ring::digest::SHA256, b"Hello world\r\n").as_ref());
        assert!(text.contains(&format!("bh={bh};")));
    }
}
