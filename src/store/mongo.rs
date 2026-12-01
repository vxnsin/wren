use futures_util::TryStreamExt;
use mongodb::bson::spec::BinarySubtype;
use mongodb::bson::{Binary, Bson, Document, doc};
use mongodb::{Client, Collection, Database, IndexModel};

use super::{MailboxInfo, Summary, UserRecord};
use crate::Res;

pub struct Mongo {
    db: Database,
    messages: Collection<Document>,
    users: Collection<Document>,
    kv: Collection<Document>,
}

fn meta(d: &Document) -> Res<Summary> {
    Ok(serde_json::from_str(d.get_str("meta")?)?)
}

impl Mongo {
    pub async fn open(url: &str, prefix: &str) -> Res<Self> {
        let client = Client::with_uri_str(url).await?;
        let db = client.default_database().unwrap_or_else(|| client.database("wren"));
        let p: String = prefix.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
        let m = Self {
            messages: db.collection(&format!("{p}messages")),
            users: db.collection(&format!("{p}users")),
            kv: db.collection(&format!("{p}kv")),
            db,
        };
        m.ping().await?;
        let _ = m.messages.create_index(IndexModel::builder().keys(doc! { "mailbox": 1, "category": 1, "_id": -1 }).build()).await;
        Ok(m)
    }

    pub async fn put(&self, s: &Summary, raw: &[u8]) -> Res<()> {
        self.messages
            .insert_one(doc! {
                "_id": &s.id,
                "mailbox": &s.mailbox,
                "category": &s.category,
                "meta": serde_json::to_string(s)?,
                "raw": Binary { subtype: BinarySubtype::Generic, bytes: raw.to_vec() },
            })
            .await?;
        Ok(())
    }

    pub async fn list(&self, mailbox: &str, category: Option<&str>, limit: usize, offset: usize) -> Res<Vec<Summary>> {
        if limit == 0 {
            return Ok(Vec::new());
        }
        let mut filter = doc! { "mailbox": mailbox };
        if let Some(c) = category {
            filter.insert("category", c);
        }
        let mut cur = self
            .messages
            .find(filter)
            .sort(doc! { "_id": -1 })
            .skip(offset as u64)
            .limit(limit as i64)
            .projection(doc! { "meta": 1 })
            .await?;
        let mut out = Vec::new();
        while let Some(d) = cur.try_next().await? {
            out.push(meta(&d)?);
        }
        Ok(out)
    }

    pub async fn get(&self, id: &str) -> Res<Option<(Summary, Vec<u8>)>> {
        match self.messages.find_one(doc! { "_id": id }).await? {
            Some(d) => Ok(Some((meta(&d)?, d.get_binary_generic("raw")?.clone()))),
            None => Ok(None),
        }
    }

    pub async fn summary(&self, id: &str) -> Res<Option<Summary>> {
        match self.messages.find_one(doc! { "_id": id }).projection(doc! { "meta": 1 }).await? {
            Some(d) => Ok(Some(meta(&d)?)),
            None => Ok(None),
        }
    }

    pub async fn update(&self, s: &Summary) -> Res<()> {
        let r = self
            .messages
            .update_one(doc! { "_id": &s.id }, doc! { "$set": { "category": &s.category, "meta": serde_json::to_string(s)? } })
            .await?;
        if r.matched_count == 0 {
            return Err("message not found".into());
        }
        Ok(())
    }

    pub async fn delete(&self, id: &str) -> Res<bool> {
        Ok(self.messages.delete_one(doc! { "_id": id }).await?.deleted_count > 0)
    }

    pub async fn mailboxes(&self) -> Res<Vec<MailboxInfo>> {
        let mut cur = self
            .messages
            .aggregate(vec![doc! { "$group": { "_id": "$mailbox", "n": { "$sum": 1 } } }, doc! { "$sort": { "_id": 1 } }])
            .await?;
        let mut out = Vec::new();
        while let Some(d) = cur.try_next().await? {
            let n = match d.get("n") {
                Some(Bson::Int32(n)) => *n as u64,
                Some(Bson::Int64(n)) => *n as u64,
                _ => 0,
            };
            out.push(MailboxInfo { address: d.get_str("_id").unwrap_or_default().to_string(), messages: n });
        }
        Ok(out)
    }

    pub async fn get_user(&self, address: &str) -> Res<Option<UserRecord>> {
        match self.users.find_one(doc! { "_id": address }).await? {
            Some(d) => Ok(Some(serde_json::from_str(d.get_str("data")?)?)),
            None => Ok(None),
        }
    }

    pub async fn put_user(&self, u: &UserRecord) -> Res<()> {
        self.users
            .replace_one(doc! { "_id": &u.address }, doc! { "_id": &u.address, "data": serde_json::to_string(u)? })
            .upsert(true)
            .await?;
        Ok(())
    }

    pub async fn delete_user(&self, address: &str) -> Res<bool> {
        Ok(self.users.delete_one(doc! { "_id": address }).await?.deleted_count > 0)
    }

    pub async fn users(&self) -> Res<Vec<UserRecord>> {
        let mut cur = self.users.find(doc! {}).sort(doc! { "_id": 1 }).await?;
        let mut out = Vec::new();
        while let Some(d) = cur.try_next().await? {
            out.push(serde_json::from_str(d.get_str("data")?)?);
        }
        Ok(out)
    }

    pub async fn kv_get(&self, key: &str) -> Res<Option<String>> {
        Ok(self.kv.find_one(doc! { "_id": key }).await?.and_then(|d| d.get_str("v").ok().map(str::to_string)))
    }

    pub async fn kv_put(&self, key: &str, value: &str) -> Res<()> {
        self.kv.replace_one(doc! { "_id": key }, doc! { "_id": key, "v": value }).upsert(true).await?;
        Ok(())
    }

    pub async fn kv_del(&self, key: &str) -> Res<()> {
        self.kv.delete_one(doc! { "_id": key }).await?;
        Ok(())
    }

    pub async fn ping(&self) -> Res<()> {
        self.db.run_command(doc! { "ping": 1 }).await?;
        Ok(())
    }
}
