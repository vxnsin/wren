use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::avatar::Picture;
use crate::settings::Settings;
use crate::store::UserRecord;
use crate::{Res, delivery, mime, util};

pub const MAX_BANNER: usize = 512 * 1024;

/// Dark text, neutral grey details and an orange accent; the banner sits below.
pub const DEFAULT_HTML: &str = r#"<table cellpadding="0" cellspacing="0" border="0" role="presentation" style="border-collapse:collapse;font-family:Arial,Helvetica,sans-serif;color:#1c1c1c">
<tr><td style="padding:0 0 10px 0">
<div style="font-size:15px;line-height:20px;font-weight:bold;color:#111111">{name}</div>
<div style="font-size:12px;line-height:18px;font-weight:bold;color:#FF6700;text-transform:uppercase;letter-spacing:1px">{role}</div>
</td></tr>
<tr><td style="border-left:3px solid #FF6700;padding:1px 0 1px 10px;font-size:12px;line-height:18px;color:#555555">
<span style="color:#999999">@</span>{username}<br>
<a href="mailto:{email}" style="color:#555555;text-decoration:none">{email}</a><br>
<a href="https://{domain}" style="color:#FF6700;text-decoration:none;font-weight:bold">{domain}</a>
</td></tr>
<tr><td style="padding:14px 0 0 0">{banner}</td></tr>
</table>"#;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct DomainSignature {
    pub enabled: bool,
    pub html: String,
    /// Width in pixels the banner is shown at; the image itself can be larger for sharp screens.
    pub banner_width: u32,
    /// Changes with every upload so mail clients fetch the new picture; 0 means no banner.
    pub banner_version: i64,
    /// Senders that never get the signature: full addresses, `no-reply@` or `*-bot@`.
    pub exclude: Vec<String>,
}

impl Default for DomainSignature {
    fn default() -> Self {
        Self { enabled: false, html: DEFAULT_HTML.into(), banner_width: 480, banner_version: 0, exclude: Vec::new() }
    }
}

pub const MAX_EXCLUDE: usize = 200;

/// Cleans the exclusion list an admin typed: lower case, no duplicates, only patterns for `domain`.
pub fn clean_exclude(domain: &str, input: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for raw in input {
        let p = raw.trim().to_ascii_lowercase();
        if p.is_empty() {
            continue;
        }
        let (local, dom) = p.split_once('@').unwrap_or((p.as_str(), ""));
        let local_ok = local.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | '*'));
        let dom_ok = dom.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '*'));
        if local.is_empty() || !local_ok || !dom_ok {
            return Err(format!("\"{}\" is not an address or a pattern like no-reply@ or *-bot@", raw.trim()));
        }
        if !dom.is_empty() && !dom.contains('*') && dom != domain {
            return Err(format!("{p} is not an address of {domain}"));
        }
        let p = if dom.is_empty() { format!("{local}@") } else { p.clone() };
        if !out.contains(&p) {
            out.push(p);
        }
    }
    if out.len() > MAX_EXCLUDE {
        return Err(format!("the exclusion list takes at most {MAX_EXCLUDE} entries"));
    }
    Ok(out)
}

fn glob(pattern: &str, text: &str) -> bool {
    let (p, t) = (pattern.as_bytes(), text.as_bytes());
    let (mut i, mut j) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while j < t.len() {
        if i < p.len() && p[i] == b'*' {
            star = Some((i, j));
            i += 1;
        } else if i < p.len() && p[i] == t[j] {
            i += 1;
            j += 1;
        } else if let Some((si, sj)) = star {
            i = si + 1;
            j = sj + 1;
            star = Some((si, sj + 1));
        } else {
            return false;
        }
    }
    p[i..].iter().all(|&c| c == b'*')
}

/// The local part without a `+tag`, so no-reply+reset@ counts as no-reply@.
fn base_local(local: &str) -> &str {
    local.split('+').next().unwrap_or(local)
}

/// True when `address` matches one of the patterns; a pattern without a domain matches any domain.
pub fn excluded(patterns: &[String], address: &str) -> bool {
    let address = address.trim().to_ascii_lowercase();
    let (local, domain) = address.rsplit_once('@').unwrap_or((address.as_str(), ""));
    patterns.iter().any(|p| {
        let (pl, pd) = p.split_once('@').unwrap_or((p.as_str(), ""));
        (pd.is_empty() || glob(pd, domain)) && glob(pl, if pl.contains('+') { local } else { base_local(local) })
    })
}

#[derive(Debug, PartialEq, Eq)]
pub enum Skip {
    Off,
    System,
    Excluded,
}

/// Whether mail from `user` gets this domain signature, and if not, why.
pub fn decide(sig: &DomainSignature, user: &UserRecord) -> Result<(), Skip> {
    if !sig.enabled || sig.html.trim().is_empty() {
        Err(Skip::Off)
    } else if !for_people(user) {
        Err(Skip::System)
    } else if excluded(&sig.exclude, &user.address) {
        Err(Skip::Excluded)
    } else {
        Ok(())
    }
}

pub async fn load(app: &App, domain: &str) -> DomainSignature {
    app.store.kv_json(&format!("signature:{domain}")).await.ok().flatten().unwrap_or_default()
}

pub async fn save(app: &App, domain: &str, s: &DomainSignature) -> Res<()> {
    app.store.kv_put_json(&format!("signature:{domain}"), s).await
}

pub async fn banner(app: &App, domain: &str) -> Option<Picture> {
    app.store.kv_json(&format!("signature-banner:{domain}")).await.ok().flatten()
}

pub async fn set_banner(app: &App, domain: &str, p: Option<&Picture>) -> Res<()> {
    let key = format!("signature-banner:{domain}");
    match p {
        Some(p) => app.store.kv_put_json(&key, p).await,
        None => app.store.kv_del(&key).await,
    }
}

pub fn allowed_banner(ct: &str) -> bool {
    // No WebP or SVG: Outlook and several webmailers do not show them.
    matches!(ct, "image/png" | "image/jpeg" | "image/gif")
}

/// The public address of the banner on this server, versioned so caches pick up a new upload.
pub fn banner_url(s: &Settings, domain: &str, sig: &DomainSignature) -> Option<String> {
    if sig.banner_version == 0 {
        return None;
    }
    let base = if s.public_url.is_empty() { format!("https://{}", s.hostname) } else { s.public_url.clone() };
    Some(format!("{base}/signature/{domain}/banner?v={}", sig.banner_version))
}

pub struct Rendered {
    pub html: String,
    pub text: String,
}

fn fill(template: &str, values: &[(&str, String)]) -> String {
    let mut out = String::with_capacity(template.len() + 256);
    let mut rest = template;
    while let Some(i) = rest.find('{') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        match values.iter().find(|(k, _)| rest.starts_with(k)) {
            Some((k, v)) => {
                out.push_str(v);
                rest = &rest[k.len()..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

pub fn render(sig: &DomainSignature, domain: &str, user: &UserRecord, banner_url: Option<&str>) -> Rendered {
    let esc = mime::escape_html;
    let local = user.address.split('@').next().unwrap_or("");
    let name = if user.name.trim().is_empty() { local.to_string() } else { user.name.trim().to_string() };
    let width = sig.banner_width.clamp(50, 1200);
    let banner = banner_url
        .map(|u| {
            format!(
                "<img src=\"{}\" alt=\"{}\" width=\"{width}\" style=\"display:block;border:0;outline:none;width:{width}px;max-width:100%;height:auto\">",
                esc(u),
                esc(domain)
            )
        })
        .unwrap_or_default();
    let values = [
        ("{display_name}", esc(&name)),
        ("{name}", esc(&name)),
        ("{username}", esc(local)),
        ("{local_part}", esc(local)),
        ("{email}", esc(&user.address)),
        ("{domain}", esc(domain)),
        ("{role}", esc(user.title.trim())),
        ("{title}", esc(user.title.trim())),
        ("{banner_url}", esc(banner_url.unwrap_or(""))),
        ("{banner}", banner),
    ];
    let body = fill(&sig.html, &values);
    Rendered {
        html: format!("<br><div id=\"wren-signature\" data-wren-signature=\"{}\">{body}</div>", esc(domain)),
        text: format!("-- \n{}", mime::html_to_text(&body)),
    }
}

/// Mail that machines send or that goes to a list keeps its body as it is.
fn wanted(h: &[(String, String)]) -> bool {
    let has = |n: &str| mime::get(h, n).is_some();
    let auto = mime::get(h, "auto-submitted").is_some_and(|v| !v.trim().eq_ignore_ascii_case("no"));
    let precedence = mime::get(h, "precedence").unwrap_or("").trim().to_ascii_lowercase();
    let off = mime::get(h, "x-wren-signature").is_some_and(|v| v.trim().eq_ignore_ascii_case("off"));
    !(auto || off || has("list-id") || has("list-unsubscribe") || matches!(precedence.as_str(), "bulk" | "list" | "junk"))
}

/// System accounts and addresses like no-reply@ never get a signature.
pub fn for_people(u: &UserRecord) -> bool {
    let address = u.address.to_ascii_lowercase();
    let compact = |s: &str| s.chars().filter(|c| !matches!(c, '-' | '_' | '.')).collect::<String>();
    let local = compact(base_local(address.split('@').next().unwrap_or("")));
    !u.system && !delivery::NOTIFY_SENDERS.iter().any(|s| compact(s) == local)
}

fn normalized(text: &str) -> String {
    text.lines()
        .map(|l| l.trim_start_matches(|c: char| c == '>' || c.is_whitespace()).trim_end())
        .filter(|l| !l.is_empty() && *l != "--")
        .collect::<Vec<_>>()
        .join("\n")
}

/// True when a quoted earlier message already carries this signature.
fn already_has(raw: &[u8], r: &Rendered) -> bool {
    let p = mime::parse(raw);
    if p.html.as_deref().is_some_and(|h| h.contains("wren-signature")) {
        return true;
    }
    let sig = normalized(&r.text);
    !sig.is_empty() && p.text.as_deref().is_some_and(|t| normalized(t).contains(&sig))
}

/// What a user's mail gets at the bottom, if anything.
pub async fn for_user(app: &App, user: &UserRecord) -> Option<Rendered> {
    if !for_people(user) {
        return None;
    }
    let domain = util::domain_of(&user.address);
    let sig = load(app, domain).await;
    decide(&sig, user).ok()?;
    let url = banner_url(&app.settings(), domain, &sig);
    Some(render(&sig, domain, user, url.as_deref()))
}

/// The message with the domain signature of its From address added, or None to send it unchanged.
pub async fn apply(app: &App, raw: &[u8]) -> Option<Vec<u8>> {
    let h = mime::headers(raw);
    if !wanted(&h) {
        return None;
    }
    let from = mime::address_in(mime::get(&h, "from")?);
    let user = app.store.get_user(&from).await.ok().flatten()?;
    let r = for_user(app, &user).await?;
    if already_has(raw, &r) {
        return None;
    }
    mime::add_footer(raw, &mime::Footer { html: &r.html, text: &r.text })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn user() -> UserRecord {
        UserRecord { address: "luis@velane.net".into(), name: "Luis".into(), title: "Developer".into(), ..Default::default() }
    }

    #[test]
    fn fills_placeholders() {
        let sig = DomainSignature {
            html: "{name} {display_name} {username} {local_part} {email} {domain} {role} {title} {nope}".into(),
            ..Default::default()
        };
        let r = render(&sig, "velane.net", &user(), None);
        assert!(r.html.contains("Luis Luis luis luis luis@velane.net velane.net Developer Developer {nope}"));
        assert!(r.html.contains("data-wren-signature=\"velane.net\""));
        assert!(r.text.starts_with("-- \n"));
    }

    #[test]
    fn escapes_values_once() {
        let mut u = user();
        u.name = "<b>{email}</b>".into();
        let sig = DomainSignature { html: "{name}".into(), ..Default::default() };
        let r = render(&sig, "velane.net", &u, None);
        assert!(r.html.contains("&lt;b&gt;{email}&lt;/b&gt;"));
    }

    #[test]
    fn default_design_renders() {
        let sig = DomainSignature { banner_version: 7, ..Default::default() };
        let s = Settings { hostname: "mail.velane.net".into(), ..Default::default() };
        let url = banner_url(&s, "velane.net", &sig).unwrap();
        assert_eq!(url, "https://mail.velane.net/signature/velane.net/banner?v=7");
        let r = render(&sig, "velane.net", &user(), Some(&url));
        assert!(r.html.contains("#FF6700"));
        assert!(r.html.contains("width=\"480\""));
        assert_eq!(r.text, "-- \nLuis\nDeveloper\n\n@luis\nluis@velane.net\nvelane.net");
    }

    #[test]
    fn skips_machines_and_lists() {
        let h = |s: &str| mime::headers(s.as_bytes());
        assert!(wanted(&h("From: a@b.c\r\n\r\nx")));
        assert!(!wanted(&h("From: a@b.c\r\nAuto-Submitted: auto-replied\r\n\r\nx")));
        assert!(!wanted(&h("From: a@b.c\r\nPrecedence: bulk\r\n\r\nx")));
        assert!(!wanted(&h("From: a@b.c\r\nList-Unsubscribe: <https://x>\r\n\r\nx")));
        assert!(!wanted(&h("From: a@b.c\r\nX-Wren-Signature: off\r\n\r\nx")));
        let mut u = user();
        assert!(for_people(&u));
        u.address = "no-reply@velane.net".into();
        assert!(!for_people(&u));
        u.address = "team@velane.net".into();
        u.system = true;
        assert!(!for_people(&u));
    }

    fn list(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn matches_exclusions() {
        let p = list(&["no-reply@", "*-bot@", "news@velane.net", "ops-*@*.velane.net"]);
        assert!(excluded(&p, "no-reply@velane.net"));
        assert!(excluded(&p, "No-Reply@Velane.NET"));
        assert!(excluded(&p, "no-reply+reset@velane.net"));
        assert!(excluded(&p, "deploy-bot@velane.net"));
        assert!(excluded(&p, "news@velane.net"));
        assert!(excluded(&p, "ops-alerts@eu.velane.net"));
        assert!(!excluded(&p, "news@other.net"));
        assert!(!excluded(&p, "bot@velane.net"));
        assert!(!excluded(&p, "no-replyx@velane.net"));
        assert!(!excluded(&p, "luis@velane.net"));
        assert!(!excluded(&p, "support+deploy-bot@velane.net"));
        assert!(excluded(&list(&["support+deploy@"]), "support+deploy@velane.net"));
        assert!(!excluded(&[], "no-reply@velane.net"));
        assert!(glob("*", ""));
        assert!(glob("a*b*c", "axxbyyc"));
        assert!(!glob("a*b", "axxbc"));
    }

    #[test]
    fn cleans_exclusions() {
        let c = clean_exclude("velane.net", &list(&[" No-Reply@ ", "no-reply", "", "NEWS@velane.net", "*-bot@*"])).unwrap();
        assert_eq!(c, list(&["no-reply@", "news@velane.net", "*-bot@*"]));
        assert!(clean_exclude("velane.net", &list(&["news@other.net"])).is_err());
        assert!(clean_exclude("velane.net", &list(&["@velane.net"])).is_err());
        assert!(clean_exclude("velane.net", &list(&["a@b@velane.net"])).is_err());
        assert!(clean_exclude("velane.net", &list(&["Luis <luis@velane.net>"])).is_err());
        assert!(clean_exclude("velane.net", &list(&["mailto:support@velane.net"])).is_err());
        assert!(clean_exclude("velane.net", &list(&["news/@velane.net"])).is_err());
        let many: Vec<String> = (0..=MAX_EXCLUDE).map(|i| format!("u{i}@")).collect();
        assert!(clean_exclude("velane.net", &many).is_err());
    }

    #[test]
    fn decides_who_gets_it() {
        let mut sig = DomainSignature { enabled: true, ..Default::default() };
        let mut u = user();
        assert_eq!(decide(&sig, &u), Ok(()));
        sig.exclude = list(&["luis@velane.net"]);
        assert_eq!(decide(&sig, &u), Err(Skip::Excluded));
        sig.exclude.clear();
        for a in ["no-reply@velane.net", "noreply@velane.net", "no_reply@velane.net", "No.Reply+x@velane.net", "notifications@velane.net"] {
            u.address = a.into();
            assert_eq!(decide(&sig, &u), Err(Skip::System), "{a}");
        }
        u.address = "support@velane.net".into();
        assert_eq!(decide(&sig, &u), Ok(()));
        sig.exclude = list(&["support@"]);
        assert_eq!(decide(&sig, &u), Err(Skip::Excluded));
        sig.enabled = false;
        assert_eq!(decide(&sig, &u), Err(Skip::Off));
        sig = DomainSignature { enabled: true, html: "  ".into(), ..Default::default() };
        assert_eq!(decide(&sig, &user()), Err(Skip::Off));
    }

    #[test]
    fn old_config_reads_without_exclusions() {
        let s: DomainSignature = serde_json::from_str(r#"{"enabled":true,"html":"x","banner_width":300,"banner_version":0}"#).unwrap();
        assert!(s.exclude.is_empty());
    }

    #[test]
    fn spots_quoted_signature() {
        let sig = DomainSignature { html: "<b>{name}</b><br>{email}".into(), ..Default::default() };
        let r = render(&sig, "velane.net", &user(), None);
        let reply = b"From: luis@velane.net\r\n\r\nThanks!\r\n\r\n> Hi\r\n> -- \r\n> Luis\r\n> luis@velane.net\r\n";
        assert!(already_has(reply, &r));
        assert!(!already_has(b"From: luis@velane.net\r\n\r\nHi there\r\n", &r));
        let html = b"From: luis@velane.net\r\nContent-Type: text/html\r\n\r\n<p>ok</p><div id=\"wren-signature\">x</div>";
        assert!(already_has(html, &r));
    }
}
