use serde::Serialize;

use crate::util;

pub fn split_head(raw: &[u8]) -> (&[u8], &[u8]) {
    if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
        return (&raw[..i], &raw[i + 4..]);
    }
    if let Some(i) = raw.windows(2).position(|w| w == b"\n\n") {
        return (&raw[..i], &raw[i + 2..]);
    }
    (raw, &[])
}

pub fn headers(raw: &[u8]) -> Vec<(String, String)> {
    let block = String::from_utf8_lossy(split_head(raw).0);
    let mut out: Vec<(String, String)> = Vec::new();
    for line in block.split('\n') {
        let line = line.trim_end_matches('\r');
        if line.starts_with([' ', '\t']) {
            if let Some(last) = out.last_mut() {
                last.1.push(' ');
                last.1.push_str(line.trim());
            }
        } else if let Some((k, v)) = line.split_once(':') {
            out.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    out
}

pub fn get<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

/// `"Name" <a@b>` or `a@b` to the bare address, lowercased.
pub fn address_in(value: &str) -> String {
    let v = match (value.rfind('<'), value.rfind('>')) {
        (Some(a), Some(b)) if a < b => &value[a + 1..b],
        _ => value,
    };
    v.trim().trim_matches('"').to_ascii_lowercase()
}

pub fn display_name(value: &str) -> String {
    match value.rfind('<') {
        Some(i) if i > 0 => decode_words(value[..i].trim().trim_matches('"')),
        _ => String::new(),
    }
}

/// RFC 2047 encoded words.
pub fn decode_words(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    let mut last_encoded = false;
    while let Some(start) = rest.find("=?") {
        let (before, tail) = rest.split_at(start);
        match parse_word(tail) {
            Some((text, len)) => {
                if !(last_encoded && before.trim().is_empty()) {
                    out.push_str(before);
                }
                out.push_str(&text);
                rest = &tail[len..];
                last_encoded = true;
            }
            None => {
                out.push_str(before);
                out.push_str("=?");
                rest = &tail[2..];
                last_encoded = false;
            }
        }
    }
    out.push_str(rest);
    out
}

fn parse_word(t: &str) -> Option<(String, usize)> {
    let body = t.get(2..)?;
    let q1 = body.find('?')?;
    let charset = &body[..q1];
    let r = &body[q1 + 1..];
    let q2 = r.find('?')?;
    let enc = &r[..q2];
    let r2 = &r[q2 + 1..];
    let end = r2.find("?=")?;
    let text = &r2[..end];
    if text.contains(' ') {
        return None;
    }
    let bytes = match enc {
        "B" | "b" => util::b64_decode(text)?,
        "Q" | "q" => qp_decode(text.as_bytes(), true),
        _ => return None,
    };
    Some((charset_decode(&bytes, charset), 2 + q1 + 1 + q2 + 1 + end + 2))
}

pub fn charset_decode(bytes: &[u8], charset: &str) -> String {
    let cs = charset.split('*').next().unwrap_or("").trim().to_ascii_lowercase();
    if matches!(cs.as_str(), "iso-8859-1" | "latin1" | "iso-8859-15" | "windows-1252" | "cp1252") {
        bytes.iter().map(|&b| b as char).collect()
    } else {
        String::from_utf8_lossy(bytes).into_owned()
    }
}

/// Quoted-printable; `header` turns `_` into a space.
pub fn qp_decode(b: &[u8], header: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'_' if header => out.push(b' '),
            b'=' => {
                if b.get(i + 1) == Some(&b'\r') && b.get(i + 2) == Some(&b'\n') {
                    i += 3;
                    continue;
                }
                if b.get(i + 1) == Some(&b'\n') {
                    i += 2;
                    continue;
                }
                let hex = b.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok());
                match hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(v) => {
                        out.push(v);
                        i += 3;
                        continue;
                    }
                    None => out.push(b'='),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    out
}

pub fn encode_word(s: &str) -> String {
    if s.is_ascii() {
        return s.to_string();
    }
    let mut out = Vec::new();
    let mut chunk = String::new();
    for c in s.chars() {
        if chunk.len() + c.len_utf8() > 45 {
            out.push(format!("=?UTF-8?B?{}?=", util::b64_encode(chunk.as_bytes())));
            chunk.clear();
        }
        chunk.push(c);
    }
    if !chunk.is_empty() {
        out.push(format!("=?UTF-8?B?{}?=", util::b64_encode(chunk.as_bytes())));
    }
    out.join("\r\n ")
}

pub fn normalize_crlf(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + data.len() / 40);
    let mut prev = 0u8;
    for &b in data {
        if b == b'\n' && prev != b'\r' {
            out.push(b'\r');
        }
        out.push(b);
        prev = b;
    }
    out
}

pub fn dot_stuff(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len() + 64);
    let mut line_start = true;
    for &b in data {
        if line_start && b == b'.' {
            out.push(b'.');
        }
        out.push(b);
        line_start = b == b'\n';
    }
    if !out.ends_with(b"\r\n") {
        out.extend_from_slice(b"\r\n");
    }
    out
}

struct ContentType {
    mime: String,
    params: Vec<(String, String)>,
}

impl ContentType {
    fn parse(v: Option<&str>) -> Self {
        let v = v.unwrap_or("text/plain");
        let mut parts = split_params(v).into_iter();
        let mime = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
        let params = parts
            .filter_map(|p| {
                let (k, v) = p.split_once('=')?;
                Some((k.trim().to_ascii_lowercase(), v.trim().trim_matches('"').to_string()))
            })
            .collect();
        Self { mime: if mime.is_empty() { "text/plain".into() } else { mime }, params }
    }

    fn param(&self, name: &str) -> Option<&str> {
        self.params
            .iter()
            .find(|(k, _)| k == name || k.strip_suffix('*').is_some_and(|b| b == name) || k.starts_with(&format!("{name}*")))
            .map(|(_, v)| v.as_str())
    }
}

fn split_params(v: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    for c in v.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                cur.push(c);
            }
            ';' if !quoted => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    out
}

fn decode_param(v: &str) -> String {
    // RFC 2231: utf-8''Gr%C3%BC%C3%9Fe.pdf
    if let Some((cs, rest)) = v.split_once("''") {
        let bytes = util::percent_decode(rest).into_bytes();
        return charset_decode(&bytes, cs);
    }
    decode_words(v)
}

#[derive(Serialize, Clone, Debug)]
pub struct Attachment {
    pub index: usize,
    pub filename: String,
    pub content_type: String,
    pub size: usize,
    pub content_id: Option<String>,
}

#[derive(Default, Debug)]
pub struct Parsed {
    pub text: Option<String>,
    pub html: Option<String>,
    pub attachments: Vec<Attachment>,
    parts: Vec<Vec<u8>>,
}

impl Parsed {
    pub fn attachment(&self, index: usize) -> Option<(&Attachment, &[u8])> {
        let a = self.attachments.iter().find(|a| a.index == index)?;
        Some((a, self.parts.get(index)?.as_slice()))
    }
}

pub fn parse(raw: &[u8]) -> Parsed {
    let mut p = Parsed::default();
    walk(raw, &mut p, 0);
    p
}

fn walk(entity: &[u8], p: &mut Parsed, depth: usize) {
    if depth > 12 {
        return;
    }
    let (head, body) = split_head(entity);
    let h = headers(head);
    let ct = ContentType::parse(get(&h, "content-type"));
    if ct.mime.starts_with("multipart/") {
        if let Some(boundary) = ct.param("boundary") {
            for part in split_multipart(body, boundary) {
                walk(part, p, depth + 1);
            }
            return;
        }
    }
    let cte = get(&h, "content-transfer-encoding").unwrap_or("7bit").trim().to_ascii_lowercase();
    let data = match cte.as_str() {
        "base64" => util::b64_decode(&String::from_utf8_lossy(body)).unwrap_or_default(),
        "quoted-printable" => qp_decode(body, false),
        _ => body.to_vec(),
    };
    let disposition = get(&h, "content-disposition").unwrap_or("");
    let disp = ContentType::parse(Some(if disposition.is_empty() { "inline" } else { disposition }));
    let filename = disp.param("filename").or_else(|| ct.param("name")).map(decode_param);
    let is_attachment = disp.mime == "attachment" || filename.is_some();
    if !is_attachment && ct.mime == "text/plain" && p.text.is_none() {
        p.text = Some(charset_decode(&data, ct.param("charset").unwrap_or("utf-8")));
        return;
    }
    if !is_attachment && ct.mime == "text/html" && p.html.is_none() {
        p.html = Some(charset_decode(&data, ct.param("charset").unwrap_or("utf-8")));
        return;
    }
    let index = p.parts.len();
    let ext = ct.mime.rsplit('/').next().unwrap_or("bin").to_string();
    p.attachments.push(Attachment {
        index,
        filename: filename.unwrap_or_else(|| format!("part-{}.{}", index + 1, if ct.mime == "message/rfc822" { "eml" } else { &ext })),
        content_type: ct.mime.clone(),
        size: data.len(),
        content_id: get(&h, "content-id").map(|c| c.trim_matches(|c| c == '<' || c == '>').to_string()),
    });
    p.parts.push(data);
}

fn split_multipart<'a>(body: &'a [u8], boundary: &str) -> Vec<&'a [u8]> {
    let delim = format!("--{boundary}");
    let d = delim.as_bytes();
    let mut starts = Vec::new();
    let mut i = 0;
    while i + d.len() <= body.len() {
        let at_line_start = i == 0 || body[i - 1] == b'\n';
        if at_line_start && &body[i..i + d.len()] == d {
            starts.push(i);
            i += d.len();
        } else {
            i += 1;
        }
    }
    let mut parts = Vec::new();
    for w in starts.windows(2) {
        let after = w[0] + d.len();
        if body[after..].starts_with(b"--") {
            break;
        }
        let start = body[after..].iter().position(|&b| b == b'\n').map(|p| after + p + 1).unwrap_or(after);
        let mut end = w[1];
        if end > start && body[end - 1] == b'\n' {
            end -= 1;
        }
        if end > start && body[end - 1] == b'\r' {
            end -= 1;
        }
        if start <= end {
            parts.push(&body[start..end]);
        }
    }
    parts
}

pub fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len() / 2);
    let mut in_tag = false;
    let lower = html.to_ascii_lowercase();
    let mut skip_until: Option<&str> = None;
    let mut i = 0;
    let bytes = html.as_bytes();
    while i < bytes.len() {
        if let Some(end) = skip_until {
            if lower[i..].starts_with(end) {
                skip_until = None;
                i += end.len();
            } else {
                i += html[i..].chars().next().map_or(1, char::len_utf8);
            }
            continue;
        }
        if lower[i..].starts_with("<style") {
            skip_until = Some("</style>");
            continue;
        }
        if lower[i..].starts_with("<script") {
            skip_until = Some("</script>");
            continue;
        }
        let c = html[i..].chars().next().unwrap_or(' ');
        match c {
            '<' => in_tag = true,
            '>' if in_tag => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
        i += c.len_utf8();
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn preview(p: &Parsed) -> String {
    let text = match (&p.text, &p.html) {
        (Some(t), _) if !t.trim().is_empty() => t.split_whitespace().collect::<Vec<_>>().join(" "),
        (_, Some(h)) => strip_html(h),
        _ => String::new(),
    };
    text.chars().take(180).collect()
}

pub struct Compose<'a> {
    pub hostname: &'a str,
    pub from: &'a str,
    pub from_name: Option<&'a str>,
    pub to: &'a [String],
    pub cc: &'a [String],
    pub reply_to: Option<&'a str>,
    pub in_reply_to: Option<&'a str>,
    pub subject: &'a str,
    pub text: Option<&'a str>,
    pub html: Option<&'a str>,
    pub attachments: &'a [(String, String, Vec<u8>)],
}

fn b64_body(data: &[u8]) -> String {
    let enc = util::b64_encode(data);
    let mut out = String::with_capacity(enc.len() + enc.len() / 38);
    for chunk in enc.as_bytes().chunks(76) {
        out.push_str(std::str::from_utf8(chunk).unwrap_or(""));
        out.push_str("\r\n");
    }
    out
}

fn text_part(kind: &str, body: &str) -> String {
    format!("Content-Type: text/{kind}; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n{}", b64_body(body.as_bytes()))
}

pub fn compose(c: &Compose) -> Vec<u8> {
    let mut m = String::new();
    match c.from_name {
        Some(name) if !name.trim().is_empty() => m.push_str(&format!("From: {} <{}>\r\n", encode_word(name.trim()), c.from)),
        _ => m.push_str(&format!("From: {}\r\n", c.from)),
    }
    if !c.to.is_empty() {
        m.push_str(&format!("To: {}\r\n", c.to.join(", ")));
    }
    if !c.cc.is_empty() {
        m.push_str(&format!("Cc: {}\r\n", c.cc.join(", ")));
    }
    if let Some(r) = c.reply_to {
        m.push_str(&format!("Reply-To: {r}\r\n"));
    }
    if let Some(r) = c.in_reply_to {
        m.push_str(&format!("In-Reply-To: {r}\r\nReferences: {r}\r\n"));
    }
    m.push_str(&format!("Subject: {}\r\n", encode_word(c.subject)));
    m.push_str(&format!("Date: {}\r\n", util::rfc2822(util::now())));
    m.push_str(&format!("Message-ID: <{}@{}>\r\n", util::new_id(), c.hostname));
    m.push_str("MIME-Version: 1.0\r\n");

    let body = match (c.text, c.html) {
        (Some(t), Some(h)) => {
            let b = format!("alt-{:016x}", util::random_u64());
            format!(
                "Content-Type: multipart/alternative; boundary=\"{b}\"\r\n\r\n--{b}\r\n{}--{b}\r\n{}--{b}--\r\n",
                text_part("plain", t),
                text_part("html", h)
            )
        }
        (None, Some(h)) => text_part("html", h),
        (t, None) => text_part("plain", t.unwrap_or("")),
    };
    if c.attachments.is_empty() {
        m.push_str(&body);
    } else {
        let b = format!("mix-{:016x}", util::random_u64());
        m.push_str(&format!("Content-Type: multipart/mixed; boundary=\"{b}\"\r\n\r\n--{b}\r\n{body}"));
        for (name, ctype, data) in c.attachments {
            let safe = name.replace(['"', '\r', '\n'], "");
            m.push_str(&format!(
                "--{b}\r\nContent-Type: {ctype}; name=\"{}\"\r\nContent-Disposition: attachment; filename=\"{}\"\r\nContent-Transfer-Encoding: base64\r\n\r\n{}",
                encode_word(&safe),
                encode_word(&safe),
                b64_body(data)
            ));
        }
        m.push_str(&format!("--{b}--\r\n"));
    }
    m.into_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_folded_headers() {
        let raw = b"Subject: hello\r\n world\r\nFrom: a@b.c\r\n\r\nbody\r\nX: no\r\n";
        let h = headers(raw);
        assert_eq!(get(&h, "subject"), Some("hello world"));
        assert_eq!(get(&h, "FROM"), Some("a@b.c"));
        assert_eq!(get(&h, "x"), None);
    }

    #[test]
    fn addresses_in_headers() {
        assert_eq!(address_in("\"Anna\" <Anna@Example.com>"), "anna@example.com");
        assert_eq!(address_in("b@x.org"), "b@x.org");
        assert_eq!(display_name("\"Anna B\" <a@x.org>"), "Anna B");
    }

    #[test]
    fn decodes_encoded_words() {
        assert_eq!(decode_words("=?UTF-8?B?R3LDvMOfZQ==?="), "Grüße");
        assert_eq!(decode_words("=?iso-8859-1?Q?Gr=FC=DFe_aus?= Berlin"), "Grüße aus Berlin");
        assert_eq!(decode_words("=?utf-8?q?a?= =?utf-8?q?b?="), "ab");
        assert_eq!(decode_words("plain =? text"), "plain =? text");
    }

    #[test]
    fn encodes_non_ascii_subjects() {
        let s = "Grüße aus Würzburg, eine ziemlich lange Betreffzeile mit Umlauten";
        let enc = encode_word(s);
        assert!(enc.starts_with("=?UTF-8?B?"));
        assert_eq!(decode_words(&enc.replace("\r\n", "")), s);
    }

    #[test]
    fn stuffs_dots() {
        assert_eq!(dot_stuff(b".a\r\nb\r\n.\r\n"), b"..a\r\nb\r\n..\r\n");
        assert_eq!(dot_stuff(b"x"), b"x\r\n");
    }

    #[test]
    fn crlf_and_qp() {
        assert_eq!(normalize_crlf(b"a\nb\r\nc"), b"a\r\nb\r\nc");
        assert_eq!(qp_decode(b"Gr=C3=BC=\r\n=C3=9Fe", false), "Grüße".as_bytes());
    }

    #[test]
    fn compose_then_parse_round_trip() {
        let to = vec!["b@example.org".to_string()];
        let att = vec![("Bericht.pdf".to_string(), "application/pdf".to_string(), b"%PDF-1.4 hello".to_vec())];
        let raw = compose(&Compose {
            hostname: "mx.example.com",
            from: "a@example.com",
            from_name: Some("Änne"),
            to: &to,
            cc: &[],
            reply_to: None,
            in_reply_to: None,
            subject: "Hi",
            text: Some("hello there"),
            html: Some("<p>hello <b>there</b></p>"),
            attachments: &att,
        });
        let h = headers(&raw);
        assert_eq!(display_name(get(&h, "from").unwrap()), "Änne");
        assert!(get(&h, "message-id").unwrap().ends_with("@mx.example.com>"));
        let p = parse(&raw);
        assert_eq!(p.text.as_deref(), Some("hello there"));
        assert_eq!(p.html.as_deref(), Some("<p>hello <b>there</b></p>"));
        assert_eq!(p.attachments.len(), 1);
        let (a, data) = p.attachment(0).unwrap();
        assert_eq!(a.filename, "Bericht.pdf");
        assert_eq!(data, b"%PDF-1.4 hello");
        assert_eq!(preview(&p), "hello there");
    }

    #[test]
    fn parses_qp_latin1() {
        let raw = b"Content-Type: text/plain; charset=iso-8859-1\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nGr=FC=DFe";
        assert_eq!(parse(raw).text.as_deref(), Some("Grüße"));
    }

    #[test]
    fn strips_html() {
        assert_eq!(strip_html("<style>p{}</style><p>Hi&nbsp;<b>you</b></p>"), "Hi you");
    }
}
