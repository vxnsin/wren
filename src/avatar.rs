use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::{Res, dns, httpc, util};

pub const MAX_BYTES: usize = 400 * 1024;
const REMOTE_TTL: i64 = 7 * 86400;

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Picture {
    pub content_type: String,
    /// base64
    pub data: String,
    pub fetched: i64,
}

pub fn allowed_type(ct: &str) -> bool {
    matches!(ct, "image/png" | "image/jpeg" | "image/webp" | "image/gif")
}

pub async fn local(app: &App, address: &str) -> Option<Picture> {
    app.store.kv_json(&format!("avatar:{address}")).await.ok().flatten()
}

pub async fn set_local(app: &App, address: &str, pic: &Picture) -> Res<()> {
    app.store.kv_put_json(&format!("avatar:{address}"), pic).await
}

pub async fn remove_local(app: &App, address: &str) -> Res<()> {
    app.store.kv_del(&format!("avatar:{address}")).await
}

/// A local account's picture, or one learned from another wren server.
pub async fn find(app: &App, address: &str) -> Option<Picture> {
    if let Some(p) = local(app, address).await {
        return Some(p);
    }
    let cached: Picture = app.store.kv_json(&format!("rav:{address}")).await.ok().flatten()?;
    (!cached.data.is_empty()).then_some(cached)
}

/// The URL prefix a domain publishes in `_wren.<domain>`: `v=wren1; avatar=https://mail.example.com/avatar/`
pub fn parse_record(txt: &str) -> Option<String> {
    let mut parts = txt.split(';').map(str::trim);
    if !parts.next()?.eq_ignore_ascii_case("v=wren1") {
        return None;
    }
    parts.find_map(|p| p.strip_prefix("avatar=")).map(|u| u.trim().to_string()).filter(|u| u.starts_with("https://"))
}

/// After a sender passed SPF: fetch their picture if their domain publishes one. Cached for a week, misses too.
pub async fn learn(app: Arc<App>, sender: String) {
    let key = format!("rav:{sender}");
    if let Ok(Some(c)) = app.store.kv_json::<Picture>(&key).await {
        if util::now() - c.fetched < REMOTE_TTL {
            return;
        }
    }
    let mut pic = Picture { fetched: util::now(), ..Default::default() };
    let domain = util::domain_of(&sender).to_string();
    let prefix = dns::txt(app.dns, &format!("_wren.{domain}")).await.unwrap_or_default().iter().find_map(|t| parse_record(t));
    if let Some(prefix) = prefix {
        let url = format!("{prefix}{}", sender.replace('@', "%40"));
        match httpc::get(&url, MAX_BYTES, true).await {
            Ok(f) if f.status == 200 && allowed_type(f.content_type.split(';').next().unwrap_or("")) => {
                pic.content_type = f.content_type.split(';').next().unwrap_or("").to_string();
                pic.data = util::b64_encode(&f.body);
                crate::debug!("learned the profile picture of {sender}");
            }
            Ok(_) => {}
            Err(e) => crate::debug!("profile picture of {sender}: {e}"),
        }
    }
    let _ = app.store.kv_put_json(&key, &pic).await;
}

#[cfg(test)]
mod tests {
    #[test]
    fn records() {
        assert_eq!(
            super::parse_record("v=wren1; avatar=https://mail.example.com/avatar/").as_deref(),
            Some("https://mail.example.com/avatar/")
        );
        assert_eq!(super::parse_record("v=wren1; avatar=http://insecure/"), None);
        assert_eq!(super::parse_record("v=spf1 -all"), None);
    }
}
