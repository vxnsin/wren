use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use crate::app::App;
use crate::settings::Webhook;
use crate::{Res, auth, httpc, util};

pub const EVENTS: [&str; 5] = ["message.received", "message.sent", "message.bounced", "spam.detected", "update.available"];

fn wants(h: &Webhook, event: &str) -> bool {
    h.enabled && (h.events.is_empty() || h.events.iter().any(|e| e == event || e == "*"))
}

pub async fn post(h: &Webhook, event: &str, body: &str) -> Res<u16> {
    let mut headers = vec![("Content-Type", "application/json".to_string()), ("X-Wren-Event", event.to_string())];
    if !h.secret.is_empty() {
        headers.push(("X-Wren-Signature", format!("sha256={}", auth::hmac_sha256_hex(h.secret.as_bytes(), body.as_bytes()))));
    }
    httpc::post(&h.url, &headers, body.as_bytes(), false).await
}

pub fn body(event: &str, data: Value) -> String {
    json!({ "event": event, "time": util::iso(util::now()), "data": data }).to_string()
}

/// Fire and forget, three tries per hook.
pub fn emit(app: &Arc<App>, event: &'static str, data: Value) {
    let hooks: Vec<Webhook> = app.settings().webhooks.into_iter().filter(|h| wants(h, event)).collect();
    if hooks.is_empty() {
        return;
    }
    let body = body(event, data);
    for h in hooks {
        let body = body.clone();
        tokio::spawn(async move {
            for attempt in 0..3u32 {
                match post(&h, event, &body).await {
                    Ok(code) if (200..300).contains(&code) => return,
                    Ok(code) => crate::warn!("webhook {} answered {code} for {event}", h.url),
                    Err(e) => crate::warn!("webhook {} failed for {event}: {e}", h.url),
                }
                tokio::time::sleep(Duration::from_secs(5 * 4u64.pow(attempt))).await;
            }
        });
    }
}
