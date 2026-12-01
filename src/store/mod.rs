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

#[derive(Serialize, Deserialize, Clone, Debug)]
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
}

#[derive(Serialize, Clone, Debug)]
pub struct MailboxInfo {
    pub address: String,
    pub messages: u64,
}

pub enum Store {
    Files(files::Files),
    Redis(redis::Redis),
    #[cfg(feature = "mongodb")]
    Mongo(mongo::Mongo),
    #[cfg(feature = "sql")]
    Sql(sql::Sql),
}

macro_rules! each {
    ($self:ident, $s:ident => $e:expr) => {
        match $self {
            Store::Files($s) => $e,
            Store::Redis($s) => $e,
            #[cfg(feature = "mongodb")]
            Store::Mongo($s) => $e,
            #[cfg(feature = "sql")]
            Store::Sql($s) => $e,
        }
    };
}

pub fn valid_key(mailbox: &str) -> Res<()> {
    if util::valid_address(mailbox) { Ok(()) } else { Err(format!("invalid mailbox '{mailbox}'").into()) }
}

impl Store {
    pub async fn open(url: &str, prefix: &str) -> Res<Store> {
        let scheme = url.split(':').next().unwrap_or("").to_ascii_lowercase();
        match scheme.as_str() {
            "maildir" | "files" => Ok(Store::Files(files::Files::open(url.split_once(':').map(|x| x.1).unwrap_or("./data")).await?)),
            "redis" | "dragonfly" | "valkey" | "keydb" => Ok(Store::Redis(redis::Redis::open(url, prefix).await?)),
            "mongodb" | "mongodb+srv" => {
                #[cfg(feature = "mongodb")]
                return Ok(Store::Mongo(mongo::Mongo::open(url, prefix).await?));
                #[cfg(not(feature = "mongodb"))]
                return Err("this build has no MongoDB support (feature 'mongodb')".into());
            }
            "sqlite" | "postgres" | "postgresql" | "mysql" | "mariadb" => {
                #[cfg(feature = "sql")]
                return Ok(Store::Sql(sql::Sql::open(url, prefix).await?));
                #[cfg(not(feature = "sql"))]
                return Err("this build has no SQL support (feature 'sql')".into());
            }
            _ => Err(format!("unknown storage url '{url}'").into()),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Store::Files(_) => "maildir",
            Store::Redis(_) => "redis",
            #[cfg(feature = "mongodb")]
            Store::Mongo(_) => "mongodb",
            #[cfg(feature = "sql")]
            Store::Sql(s) => s.kind(),
        }
    }

    pub async fn put(&self, s: &Summary, raw: &[u8]) -> Res<()> {
        valid_key(&s.mailbox)?;
        each!(self, b => b.put(s, raw).await)
    }

    /// Newest first.
    pub async fn list(&self, mailbox: &str, category: Option<&str>, limit: usize, offset: usize) -> Res<Vec<Summary>> {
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
        each!(self, b => b.get(id).await)
    }

    pub async fn summary(&self, id: &str) -> Res<Option<Summary>> {
        if !util::is_id(id) {
            return Ok(None);
        }
        each!(self, b => b.summary(id).await)
    }

    pub async fn update(&self, s: &Summary) -> Res<()> {
        each!(self, b => b.update(s).await)
    }

    pub async fn delete(&self, id: &str) -> Res<bool> {
        if !util::is_id(id) {
            return Ok(false);
        }
        each!(self, b => b.delete(id).await)
    }

    pub async fn mailboxes(&self) -> Res<Vec<MailboxInfo>> {
        each!(self, b => b.mailboxes().await)
    }

    pub async fn get_user(&self, address: &str) -> Res<Option<UserRecord>> {
        each!(self, b => b.get_user(address).await)
    }

    pub async fn put_user(&self, u: &UserRecord) -> Res<()> {
        valid_key(&u.address)?;
        each!(self, b => b.put_user(u).await)
    }

    pub async fn delete_user(&self, address: &str) -> Res<bool> {
        each!(self, b => b.delete_user(address).await)
    }

    pub async fn users(&self) -> Res<Vec<UserRecord>> {
        each!(self, b => b.users().await)
    }

    pub async fn kv_get(&self, key: &str) -> Res<Option<String>> {
        each!(self, b => b.kv_get(key).await)
    }

    pub async fn kv_put(&self, key: &str, value: &str) -> Res<()> {
        each!(self, b => b.kv_put(key, value).await)
    }

    pub async fn kv_del(&self, key: &str) -> Res<()> {
        each!(self, b => b.kv_del(key).await)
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
        each!(self, b => b.ping().await)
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

        let u =
            UserRecord { address: "me@example.com".into(), hash: "h".into(), name: "Me".into(), admin: true, disabled: false, created: 1 };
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

    #[tokio::test]
    async fn redis_backend() {
        external("WREN_TEST_REDIS").await;
    }

    #[tokio::test]
    async fn dragonfly_backend() {
        external("WREN_TEST_DRAGONFLY").await;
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
