mod files;
#[cfg(feature = "mongodb")]
mod mongo;
mod redis;
#[cfg(feature = "sql")]
mod sql;

use serde::{Deserialize, Serialize};

use crate::{Res, mime, util};

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Summary {
    pub id: String,
    pub mailbox: String,
    pub from: String,
    pub from_name: String,
    pub to: String,
    pub subject: String,
    pub date: String,
    pub received: i64,
    pub size: u64,
    pub category: String,
    pub seen: bool,
    pub starred: bool,
    pub spam_score: f32,
    pub spam_reasons: Vec<String>,
    pub attachments: usize,
    pub preview: String,
    pub list_unsubscribe: Option<String>,
    pub one_click: bool,
    pub message_id: Option<String>,
    pub account: Option<String>,
}

impl Summary {
    pub fn from_raw(id: String, mailbox: &str, raw: &[u8], received: i64) -> Summary {
        let h = mime::headers(raw);
        let from_header = mime::get(&h, "from").unwrap_or("");
        let parsed = mime::parse(raw);
        Summary {
            id,
            mailbox: mailbox.to_string(),
            from: mime::address_in(from_header),
            from_name: mime::display_name(from_header),
            to: mime::decode_words(mime::get(&h, "to").unwrap_or("")),
            subject: mime::decode_words(mime::get(&h, "subject").unwrap_or("")),
            date: mime::get(&h, "date").unwrap_or("").to_string(),
            received,
            size: raw.len() as u64,
            category: "inbox".into(),
            attachments: parsed.attachments.iter().filter(|a| a.content_id.is_none()).count(),
            preview: mime::preview(&parsed),
            list_unsubscribe: mime::get(&h, "list-unsubscribe").map(str::to_string),
            one_click: mime::get(&h, "list-unsubscribe-post").is_some_and(|v| v.to_ascii_lowercase().contains("one-click")),
            message_id: mime::get(&h, "message-id").map(str::to_string),
            account: mime::get(&h, "x-wren-account").map(str::to_string),
            ..Default::default()
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct UserRecord {
    pub address: String,
    pub hash: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub admin: bool,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub created: i64,
    /// Role or job title, e.g. "Developer"; shown in the domain signature.
    #[serde(default)]
    pub title: String,
    /// Automatic sender (no-reply, newsletters): never gets the domain signature.
    #[serde(default)]
    pub system: bool,
}

#[derive(Serialize, Clone, Debug)]
pub struct MailboxInfo {
    pub address: String,
    pub messages: u64,
}

enum Backend {
    Files(files::Files),
    #[cfg(feature = "mongodb")]
    Mongo(mongo::Mongo),
    #[cfg(feature = "sql")]
    Sql(sql::Sql),
}

macro_rules! each {
    ($self:ident, $s:ident => $e:expr) => {
        match &$self.primary {
            Backend::Files($s) => $e,
            #[cfg(feature = "mongodb")]
            Backend::Mongo($s) => $e,
            #[cfg(feature = "sql")]
            Backend::Sql($s) => $e,
        }
    };
}

#[cfg(feature = "mongodb")]
async fn open_mongo(url: &str, prefix: &str) -> Res<Backend> {
    Ok(Backend::Mongo(mongo::Mongo::open(url, prefix).await?))
}

#[cfg(not(feature = "mongodb"))]
async fn open_mongo(_: &str, _: &str) -> Res<Backend> {
    Err("this build has no MongoDB support (feature 'mongodb')".into())
}

#[cfg(feature = "sql")]
async fn open_sql(url: &str, prefix: &str) -> Res<Backend> {
    Ok(Backend::Sql(sql::Sql::open(url, prefix).await?))
}

#[cfg(not(feature = "sql"))]
async fn open_sql(_: &str, _: &str) -> Res<Backend> {
    Err("this build has no SQL support (feature 'sql')".into())
}

/// Raw messages above this size are read from the primary store every time.
const CACHE_RAW_MAX: usize = 1 << 20;

/// A primary store (Maildir, SQL or MongoDB) with an optional Redis-compatible cache in front.
/// New mail, deletes, users and settings are written through; flag changes land in the cache
/// first, marked dirty, and a background task persists them within about a second.
pub struct Store {
    primary: Backend,
    cache: Option<redis::Redis>,
    ttl: u64,
}

pub fn valid_key(mailbox: &str) -> Res<()> {
    if util::valid_address(mailbox) { Ok(()) } else { Err(format!("invalid mailbox '{mailbox}'").into()) }
}

fn is_cache_url(url: &str) -> bool {
    let scheme = url.split(':').next().unwrap_or("").to_ascii_lowercase();
    matches!(scheme.as_str(), "redis" | "rediss" | "dragonfly" | "valkey" | "keydb")
}

impl Store {
    pub async fn open(url: &str, prefix: &str) -> Res<Store> {
        let scheme = url.split(':').next().unwrap_or("").to_ascii_lowercase();
        let primary = match scheme.as_str() {
            "maildir" | "files" => Backend::Files(files::Files::open(url.split_once(':').map(|x| x.1).unwrap_or("./data")).await?),
            "mongodb" | "mongodb+srv" => open_mongo(url, prefix).await?,
            "sqlite" | "postgres" | "postgresql" | "mysql" | "mariadb" => open_sql(url, prefix).await?,
            _ if is_cache_url(url) => {
                return Err(
                    "Redis and Dragonfly work as a cache: set storage.url to Maildir, SQL or MongoDB and put this URL in storage.cache"
                        .into(),
                );
            }
            _ => return Err(format!("unknown storage url '{url}'").into()),
        };
        Ok(Store { primary, cache: None, ttl: 3600 })
    }

    /// Puts a Redis-compatible cache in front and persists whatever an earlier run left dirty.
    pub async fn with_cache(mut self, url: &str, prefix: &str, ttl: u64) -> Res<Store> {
        if !is_cache_url(url) {
            return Err(format!("storage.cache must be a redis:// or rediss:// URL, not '{url}'").into());
        }
        self.cache = Some(redis::Redis::open(url, prefix).await?);
        self.ttl = ttl.max(1);
        self.flush().await?;
        Ok(self)
    }

    pub async fn from_config(c: &crate::config::Storage) -> Res<Store> {
        let store = Store::open(&c.url, &c.prefix).await?;
        let cache = c.cache.trim();
        if cache.is_empty() { Ok(store) } else { store.with_cache(cache, &c.prefix, c.cache_ttl).await }
    }

    pub fn kind(&self) -> String {
        let primary = match &self.primary {
            Backend::Files(_) => "maildir",
            #[cfg(feature = "mongodb")]
            Backend::Mongo(_) => "mongodb",
            #[cfg(feature = "sql")]
            Backend::Sql(s) => s.kind(),
        };
        if self.cache.is_some() { format!("{primary} + cache") } else { primary.to_string() }
    }

    pub fn cached(&self) -> bool {
        self.cache.is_some()
    }

    fn cache_failed(e: crate::BoxErr) {
        crate::warn!("cache: {e}");
    }

    /// Writes dirty flag changes of one mailbox to the primary store.
    async fn flush_box(&self, mailbox: &str) -> Res<usize> {
        let Some(c) = &self.cache else { return Ok(0) };
        let mut n = 0;
        for (id, meta) in c.dirty(mailbox).await? {
            match serde_json::from_slice::<Summary>(&meta) {
                Ok(s) => match each!(self, b => b.update(&s).await) {
                    Ok(()) => n += 1,
                    Err(e) if e.to_string().contains("not found") => {}
                    Err(e) => return Err(e),
                },
                Err(e) => crate::warn!("cache: dropping unreadable change for {id}: {e}"),
            }
            c.clean(mailbox, &id, &meta).await?;
        }
        Ok(n)
    }

    /// Persists every dirty change; runs every second and once more on shutdown.
    pub async fn flush(&self) -> Res<usize> {
        let Some(c) = &self.cache else { return Ok(0) };
        let mut n = 0;
        for mailbox in c.dirty_boxes().await? {
            n += self.flush_box(&mailbox).await?;
        }
        Ok(n)
    }

    pub async fn put(&self, s: &Summary, raw: &[u8]) -> Res<()> {
        valid_key(&s.mailbox)?;
        each!(self, b => b.put(s, raw).await)?;
        if let Some(c) = &self.cache {
            if let Err(e) = c.keep(s, (raw.len() <= CACHE_RAW_MAX).then_some(raw), self.ttl).await {
                Self::cache_failed(e);
            }
        }
        Ok(())
    }

    /// Newest first.
    pub async fn list(&self, mailbox: &str, category: Option<&str>, limit: usize, offset: usize) -> Res<Vec<Summary>> {
        if let Err(e) = self.flush_box(mailbox).await {
            Self::cache_failed(e);
        }
        each!(self, b => b.list(mailbox, category, limit, offset).await)
    }

    /// Newest first, capped at `max`.
    pub async fn all(&self, mailbox: &str, max: usize) -> Res<Vec<Summary>> {
        self.list(mailbox, None, max, 0).await
    }

    pub async fn get(&self, id: &str) -> Res<Option<(Summary, Vec<u8>)>> {
        if !util::is_id(id) {
            return Ok(None);
        }
        let Some(c) = &self.cache else { return each!(self, b => b.get(id).await) };
        let (meta, cached_raw) = c.msg(id, true).await.unwrap_or_else(|e| {
            Self::cache_failed(e);
            (None, None)
        });
        if let (Some(m), Some(r)) = (&meta, cached_raw) {
            return Ok(Some((m.clone(), r)));
        }
        let Some((stored, raw)) = each!(self, b => b.get(id).await)? else { return Ok(None) };
        // A cached summary can be newer than the stored one while its change is still dirty.
        let s = meta.unwrap_or(stored);
        if let Err(e) = c.keep(&s, (raw.len() <= CACHE_RAW_MAX).then_some(&raw[..]), self.ttl).await {
            Self::cache_failed(e);
        }
        Ok(Some((s, raw)))
    }

    pub async fn summary(&self, id: &str) -> Res<Option<Summary>> {
        if !util::is_id(id) {
            return Ok(None);
        }
        let Some(c) = &self.cache else { return each!(self, b => b.summary(id).await) };
        match c.msg(id, false).await {
            Ok((Some(s), _)) => return Ok(Some(s)),
            Ok(_) => {}
            Err(e) => Self::cache_failed(e),
        }
        let s = each!(self, b => b.summary(id).await)?;
        if let Some(s) = &s {
            if let Err(e) = c.keep(s, None, self.ttl).await {
                Self::cache_failed(e);
            }
        }
        Ok(s)
    }

    pub async fn update(&self, s: &Summary) -> Res<()> {
        let Some(c) = &self.cache else { return each!(self, b => b.update(s).await) };
        if self.summary(&s.id).await?.is_none() {
            return Err("message not found".into());
        }
        if let Err(e) = c.mark_dirty(s, self.ttl).await {
            Self::cache_failed(e);
            each!(self, b => b.update(s).await)?;
            let _ = c.forget(&s.mailbox, &s.id).await;
        }
        Ok(())
    }

    pub async fn delete(&self, id: &str) -> Res<bool> {
        if !util::is_id(id) {
            return Ok(false);
        }
        if let Some(c) = &self.cache {
            if let Some(s) = self.summary(id).await? {
                c.forget(&s.mailbox, id).await?;
            }
        }
        each!(self, b => b.delete(id).await)
    }

    pub async fn mailboxes(&self) -> Res<Vec<MailboxInfo>> {
        each!(self, b => b.mailboxes().await)
    }

    async fn cached_get(&self, key: &str) -> Option<Vec<u8>> {
        match self.cache.as_ref()?.get(key).await {
            Ok(v) => v,
            Err(e) => {
                Self::cache_failed(e);
                None
            }
        }
    }

    async fn cached_set(&self, key: &str, value: &[u8]) {
        if let Some(c) = &self.cache {
            if let Err(e) = c.set(key, value, self.ttl).await {
                Self::cache_failed(e);
            }
        }
    }

    async fn invalidate(&self, key: &str) -> Res<()> {
        match &self.cache {
            Some(c) => c.del(key).await,
            None => Ok(()),
        }
    }

    pub async fn get_user(&self, address: &str) -> Res<Option<UserRecord>> {
        let key = format!("user:{address}");
        if let Some(u) = self.cached_get(&key).await.and_then(|b| serde_json::from_slice(&b).ok()) {
            return Ok(Some(u));
        }
        let u = each!(self, b => b.get_user(address).await)?;
        if let Some(u) = &u {
            self.cached_set(&key, &serde_json::to_vec(u)?).await;
        }
        Ok(u)
    }

    pub async fn put_user(&self, u: &UserRecord) -> Res<()> {
        valid_key(&u.address)?;
        each!(self, b => b.put_user(u).await)?;
        self.invalidate(&format!("user:{}", u.address)).await
    }

    pub async fn delete_user(&self, address: &str) -> Res<bool> {
        let gone = each!(self, b => b.delete_user(address).await)?;
        self.invalidate(&format!("user:{address}")).await?;
        Ok(gone)
    }

    pub async fn users(&self) -> Res<Vec<UserRecord>> {
        each!(self, b => b.users().await)
    }

    pub async fn kv_get(&self, key: &str) -> Res<Option<String>> {
        let ck = format!("kv:{key}");
        if let Some(b) = self.cached_get(&ck).await {
            return Ok(Some(String::from_utf8_lossy(&b).into_owned()));
        }
        let v = each!(self, b => b.kv_get(key).await)?;
        if let Some(v) = &v {
            self.cached_set(&ck, v.as_bytes()).await;
        }
        Ok(v)
    }

    pub async fn kv_put(&self, key: &str, value: &str) -> Res<()> {
        each!(self, b => b.kv_put(key, value).await)?;
        self.invalidate(&format!("kv:{key}")).await
    }

    pub async fn kv_del(&self, key: &str) -> Res<()> {
        each!(self, b => b.kv_del(key).await)?;
        self.invalidate(&format!("kv:{key}")).await
    }

    pub async fn kv_json<T: serde::de::DeserializeOwned>(&self, key: &str) -> Res<Option<T>> {
        match self.kv_get(key).await? {
            Some(v) => Ok(Some(serde_json::from_str(&v)?)),
            None => Ok(None),
        }
    }

    pub async fn kv_put_json<T: Serialize>(&self, key: &str, value: &T) -> Res<()> {
        self.kv_put(key, &serde_json::to_string(value)?).await
    }

    pub async fn ping(&self) -> Res<()> {
        each!(self, b => b.ping().await)?;
        if let Some(c) = &self.cache {
            c.ping().await?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub async fn exercise(store: &Store) {
        let raw = b"From: \"Anna\" <anna@example.org>\r\nTo: me@example.com\r\nSubject: =?UTF-8?B?R3LDvMOfZQ==?=\r\nList-Unsubscribe: <https://example.org/u/1>\r\nList-Unsubscribe-Post: List-Unsubscribe=One-Click\r\n\r\nHello there\r\n";
        let mut a = Summary::from_raw(util::new_id(), "me@example.com", raw, util::now());
        assert_eq!(a.subject, "Grüße");
        assert_eq!(a.from_name, "Anna");
        assert!(a.one_click);
        store.put(&a, raw).await.unwrap();
        std::thread::sleep(std::time::Duration::from_millis(2));
        let mut b = Summary::from_raw(util::new_id(), "me@example.com", raw, util::now());
        b.category = "newsletters".into();
        store.put(&b, raw).await.unwrap();

        let all = store.all("me@example.com", 100).await.unwrap();
        assert_eq!(all.len(), 2);
        assert_eq!(all[0].id, b.id, "newest first");
        let news = store.list("me@example.com", Some("newsletters"), 10, 0).await.unwrap();
        assert_eq!(news.len(), 1);
        assert_eq!(store.list("me@example.com", None, 1, 1).await.unwrap()[0].id, a.id);

        let (s, body) = store.get(&a.id).await.unwrap().unwrap();
        assert_eq!(body, raw);
        assert_eq!(s.preview, "Hello there");

        a.seen = true;
        a.category = "spam".into();
        store.update(&a).await.unwrap();
        let s = store.summary(&a.id).await.unwrap().unwrap();
        assert!(s.seen);
        assert_eq!(store.list("me@example.com", Some("spam"), 10, 0).await.unwrap().len(), 1);
        assert_eq!(store.list("me@example.com", Some("inbox"), 10, 0).await.unwrap().len(), 0);

        let boxes = store.mailboxes().await.unwrap();
        assert!(boxes.iter().any(|m| m.address == "me@example.com" && m.messages == 2));

        assert!(store.delete(&a.id).await.unwrap());
        assert!(!store.delete(&a.id).await.unwrap());
        assert!(store.get(&a.id).await.unwrap().is_none());

        let u = UserRecord {
            address: "me@example.com".into(),
            hash: "h".into(),
            name: "Me".into(),
            admin: true,
            disabled: false,
            created: 1,
            ..Default::default()
        };
        store.put_user(&u).await.unwrap();
        assert_eq!(store.get_user("me@example.com").await.unwrap().unwrap().name, "Me");
        assert_eq!(store.users().await.unwrap().len(), 1);
        assert!(store.delete_user("me@example.com").await.unwrap());
        assert!(store.get_user("me@example.com").await.unwrap().is_none());

        store.kv_put("settings", "{\"a\":1}").await.unwrap();
        assert_eq!(store.kv_get("settings").await.unwrap().as_deref(), Some("{\"a\":1}"));
        store.kv_del("settings").await.unwrap();
        assert!(store.kv_get("settings").await.unwrap().is_none());
        store.ping().await.unwrap();
    }

    #[tokio::test]
    async fn files_backend() {
        let dir = std::env::temp_dir().join(format!("wren-test-{}", util::new_id()));
        let store = Store::open(&format!("maildir:{}", dir.display()), "wren:").await.unwrap();
        exercise(&store).await;
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(feature = "sql")]
    #[tokio::test]
    async fn sqlite_backend() {
        let path = std::env::temp_dir().join(format!("wren-test-{}.db", util::new_id()));
        let store = Store::open(&format!("sqlite://{}", path.display().to_string().replace('\\', "/")), "wren_").await.unwrap();
        exercise(&store).await;
    }

    /// The tests below run against real servers when their variable is set (CI does).
    async fn external(var: &str) {
        let Ok(url) = std::env::var(var) else { return };
        let store = Store::open(&url, &format!("t{}_", util::new_id())).await.unwrap();
        exercise(&store).await;
    }

    /// Maildir behind the cache: the same checks, then a fresh primary-only view must see the flushed flags.
    async fn cached(var: &str) {
        let Ok(url) = std::env::var(var) else { return };
        let dir = std::env::temp_dir().join(format!("wren-test-{}", util::new_id()));
        let maildir = format!("maildir:{}", dir.display());
        let prefix = format!("t{}_", util::new_id());
        let store = Store::open(&maildir, &prefix).await.unwrap().with_cache(&url, &prefix, 60).await.unwrap();
        assert!(store.cached());
        exercise(&store).await;

        let raw = b"From: a@example.org\r\nSubject: hi\r\n\r\nbody\r\n";
        let mut s = Summary::from_raw(util::new_id(), "me@example.com", raw, util::now());
        store.put(&s, raw).await.unwrap();
        s.seen = true;
        s.starred = true;
        store.update(&s).await.unwrap();
        assert!(store.summary(&s.id).await.unwrap().unwrap().starred, "cache answers right away");
        let plain = Store::open(&maildir, &prefix).await.unwrap();
        assert!(!plain.summary(&s.id).await.unwrap().unwrap().starred, "not persisted before the flush");
        assert_eq!(store.flush().await.unwrap(), 1);
        assert_eq!(store.flush().await.unwrap(), 0, "clean after the flush");
        let plain = Store::open(&maildir, &prefix).await.unwrap();
        let back = plain.summary(&s.id).await.unwrap().unwrap();
        assert!(back.seen && back.starred);

        s.seen = false;
        store.update(&s).await.unwrap();
        assert!(!store.list("me@example.com", None, 10, 0).await.unwrap()[0].seen, "a list flushes its mailbox first");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn redis_cache() {
        cached("WREN_TEST_REDIS").await;
    }

    #[tokio::test]
    async fn dragonfly_cache() {
        cached("WREN_TEST_DRAGONFLY").await;
    }

    #[tokio::test]
    async fn redis_is_no_primary() {
        let e = Store::open("redis://127.0.0.1:6379", "wren:").await.err().unwrap();
        assert!(e.to_string().contains("storage.cache"));
    }

    #[cfg(feature = "mongodb")]
    #[tokio::test]
    async fn mongo_backend() {
        external("WREN_TEST_MONGO").await;
    }

    #[cfg(feature = "sql")]
    #[tokio::test]
    async fn postgres_backend() {
        external("WREN_TEST_POSTGRES").await;
    }

    #[cfg(feature = "sql")]
    #[tokio::test]
    async fn mysql_backend() {
        external("WREN_TEST_MYSQL").await;
    }
}
