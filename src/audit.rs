use serde::{Deserialize, Serialize};

use crate::Res;
use crate::app::App;

const KEY: &str = "audit:send-as";
const KEEP: usize = 5000;

/// One message an admin sent in the name of another account.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct SendAs {
    pub time: i64,
    pub admin: String,
    pub account: String,
    pub subject: String,
    pub message_id: String,
    pub recipients: usize,
}

static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn record(app: &App, entry: SendAs) -> Res<()> {
    let _guard = LOCK.lock().await;
    let mut list: Vec<SendAs> = app.store.kv_json(KEY).await?.unwrap_or_default();
    list.push(entry);
    if list.len() > KEEP {
        list.drain(..list.len() - KEEP);
    }
    app.store.kv_put_json(KEY, &list).await
}

/// Newest first.
pub async fn list(app: &App, limit: usize) -> Res<Vec<SendAs>> {
    let list: Vec<SendAs> = app.store.kv_json(KEY).await?.unwrap_or_default();
    Ok(list.into_iter().rev().take(limit).collect())
}
