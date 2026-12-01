use std::collections::HashMap;
use std::path::{Path, PathBuf};

use tokio::sync::Mutex;

use super::{MailboxInfo, Summary, UserRecord};
use crate::{Res, auth, util};

/// Maildir folders plus an `index.json` per mailbox so listing does not parse every message.
pub struct Files {
    root: PathBuf,
    index: Mutex<HashMap<String, Vec<Summary>>>,
    meta: Mutex<()>,
}

async fn write_atomic(path: &Path, data: &[u8]) -> Res<()> {
    let tmp = path.with_extension(format!("tmp{}", util::random_u64() as u16));
    tokio::fs::write(&tmp, data).await?;
    tokio::fs::rename(&tmp, path).await?;
    Ok(())
}

impl Files {
    pub async fn open(path: &str) -> Res<Self> {
        let root = PathBuf::from(if path.is_empty() { "./data" } else { path });
        tokio::fs::create_dir_all(root.join("_kv")).await.map_err(|e| format!("{}: {e}", root.display()))?;
        Ok(Self { root, index: Mutex::new(HashMap::new()), meta: Mutex::new(()) })
    }

    fn dir(&self, mailbox: &str) -> PathBuf {
        self.root.join(mailbox)
    }

    async fn mailbox_names(&self) -> Res<Vec<String>> {
        let mut out = Vec::new();
        let mut rd = tokio::fs::read_dir(&self.root).await?;
        while let Some(e) = rd.next_entry().await? {
            let name = e.file_name().to_string_lossy().into_owned();
            if !name.starts_with('_') && e.file_type().await?.is_dir() && util::valid_address(&name) {
                out.push(name);
            }
        }
        out.sort();
        Ok(out)
    }

    async fn read_index(&self, mailbox: &str) -> Res<Vec<Summary>> {
        let dir = self.dir(mailbox);
        if let Ok(text) = tokio::fs::read(dir.join("index.json")).await {
            if let Ok(list) = serde_json::from_slice::<Vec<Summary>>(&text) {
                return Ok(list);
            }
            crate::warn!("{}: index.json is damaged, rebuilding it from the messages", dir.display());
        }
        let mut list = Vec::new();
        for sub in ["new", "cur"] {
            let Ok(mut rd) = tokio::fs::read_dir(dir.join(sub)).await else { continue };
            while let Some(e) = rd.next_entry().await? {
                let name = e.file_name().to_string_lossy().into_owned();
                let id = name.split(':').next().unwrap_or("").to_string();
                if !util::is_id(&id) {
                    continue;
                }
                let raw = tokio::fs::read(e.path()).await?;
                let mut s = Summary::from_raw(id.clone(), mailbox, &raw, (util::id_millis(&id) / 1000) as i64);
                s.seen = sub == "cur";
                list.push(s);
            }
        }
        list.sort_by(|a, b| b.id.cmp(&a.id));
        if dir.exists() {
            self.write_index(mailbox, &list).await?;
        }
        Ok(list)
    }

    async fn write_index(&self, mailbox: &str, list: &[Summary]) -> Res<()> {
        write_atomic(&self.dir(mailbox).join("index.json"), &serde_json::to_vec(list)?).await
    }

    async fn loaded<'a>(&self, map: &'a mut HashMap<String, Vec<Summary>>, mailbox: &str) -> Res<&'a mut Vec<Summary>> {
        if !map.contains_key(mailbox) {
            let list = self.read_index(mailbox).await?;
            map.insert(mailbox.to_string(), list);
        }
        Ok(map.get_mut(mailbox).expect("inserted above"))
    }

    async fn locate(&self, map: &mut HashMap<String, Vec<Summary>>, id: &str) -> Res<Option<Summary>> {
        for list in map.values() {
            if let Some(s) = list.iter().find(|s| s.id == id) {
                return Ok(Some(s.clone()));
            }
        }
        for name in self.mailbox_names().await? {
            if map.contains_key(&name) {
                continue;
            }
            if let Some(s) = self.loaded(map, &name).await?.iter().find(|s| s.id == id) {
                return Ok(Some(s.clone()));
            }
        }
        Ok(None)
    }

    async fn file_of(&self, mailbox: &str, id: &str) -> Option<PathBuf> {
        let dir = self.dir(mailbox);
        let direct = dir.join("new").join(id);
        if tokio::fs::metadata(&direct).await.is_ok() {
            return Some(direct);
        }
        let mut rd = tokio::fs::read_dir(dir.join("cur")).await.ok()?;
        while let Ok(Some(e)) = rd.next_entry().await {
            if e.file_name().to_string_lossy().split(':').next() == Some(id) {
                return Some(e.path());
            }
        }
        None
    }

    pub async fn put(&self, s: &Summary, raw: &[u8]) -> Res<()> {
        let dir = self.dir(&s.mailbox);
        for sub in ["tmp", "new", "cur"] {
            tokio::fs::create_dir_all(dir.join(sub)).await?;
        }
        let tmp = dir.join("tmp").join(&s.id);
        tokio::fs::write(&tmp, raw).await?;
        tokio::fs::rename(&tmp, dir.join("new").join(&s.id)).await?;
        let mut map = self.index.lock().await;
        // A new mailbox gets its index rebuilt from disk, which already holds this file
        // with default metadata, so replace instead of skipping.
        let list = self.loaded(&mut map, &s.mailbox).await?;
        match list.iter_mut().find(|x| x.id == s.id) {
            Some(existing) => *existing = s.clone(),
            None => {
                let pos = list.iter().position(|x| x.id < s.id).unwrap_or(list.len());
                list.insert(pos, s.clone());
            }
        }
        let snapshot = list.clone();
        self.write_index(&s.mailbox, &snapshot).await
    }

    pub async fn list(&self, mailbox: &str, category: Option<&str>, limit: usize, offset: usize) -> Res<Vec<Summary>> {
        if !util::valid_address(mailbox) || !self.dir(mailbox).exists() {
            return Ok(Vec::new());
        }
        let mut map = self.index.lock().await;
        let list = self.loaded(&mut map, mailbox).await?;
        Ok(list.iter().filter(|s| category.is_none_or(|c| s.category == c)).skip(offset).take(limit).cloned().collect())
    }

    pub async fn get(&self, id: &str) -> Res<Option<(Summary, Vec<u8>)>> {
        let s = {
            let mut map = self.index.lock().await;
            self.locate(&mut map, id).await?
        };
        let Some(s) = s else { return Ok(None) };
        let Some(path) = self.file_of(&s.mailbox, id).await else { return Ok(None) };
        Ok(Some((s, tokio::fs::read(path).await?)))
    }

    pub async fn summary(&self, id: &str) -> Res<Option<Summary>> {
        let mut map = self.index.lock().await;
        self.locate(&mut map, id).await
    }

    pub async fn update(&self, s: &Summary) -> Res<()> {
        let mut map = self.index.lock().await;
        let list = self.loaded(&mut map, &s.mailbox).await?;
        let Some(slot) = list.iter_mut().find(|x| x.id == s.id) else { return Err("message not found".into()) };
        *slot = s.clone();
        let snapshot = list.clone();
        self.write_index(&s.mailbox, &snapshot).await
    }

    pub async fn delete(&self, id: &str) -> Res<bool> {
        let mut map = self.index.lock().await;
        let Some(s) = self.locate(&mut map, id).await? else { return Ok(false) };
        if let Some(path) = self.file_of(&s.mailbox, id).await {
            tokio::fs::remove_file(path).await?;
        }
        let list = self.loaded(&mut map, &s.mailbox).await?;
        list.retain(|x| x.id != id);
        let snapshot = list.clone();
        self.write_index(&s.mailbox, &snapshot).await?;
        Ok(true)
    }

    pub async fn mailboxes(&self) -> Res<Vec<MailboxInfo>> {
        let mut map = self.index.lock().await;
        let mut out = Vec::new();
        for name in self.mailbox_names().await? {
            let n = self.loaded(&mut map, &name).await?.len() as u64;
            out.push(MailboxInfo { address: name, messages: n });
        }
        Ok(out)
    }

    async fn read_users(&self) -> Res<Vec<UserRecord>> {
        match tokio::fs::read(self.root.join("_users.json")).await {
            Ok(b) => Ok(serde_json::from_slice(&b)?),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(e) => Err(e.into()),
        }
    }

    pub async fn get_user(&self, address: &str) -> Res<Option<UserRecord>> {
        let _g = self.meta.lock().await;
        Ok(self.read_users().await?.into_iter().find(|u| u.address == address))
    }

    pub async fn put_user(&self, u: &UserRecord) -> Res<()> {
        let _g = self.meta.lock().await;
        let mut users = self.read_users().await?;
        users.retain(|x| x.address != u.address);
        users.push(u.clone());
        users.sort_by(|a, b| a.address.cmp(&b.address));
        write_atomic(&self.root.join("_users.json"), &serde_json::to_vec_pretty(&users)?).await
    }

    pub async fn delete_user(&self, address: &str) -> Res<bool> {
        let _g = self.meta.lock().await;
        let mut users = self.read_users().await?;
        let before = users.len();
        users.retain(|x| x.address != address);
        write_atomic(&self.root.join("_users.json"), &serde_json::to_vec_pretty(&users)?).await?;
        Ok(users.len() != before)
    }

    pub async fn users(&self) -> Res<Vec<UserRecord>> {
        let _g = self.meta.lock().await;
        self.read_users().await
    }

    fn kv_path(&self, key: &str) -> PathBuf {
        self.root.join("_kv").join(format!("{}.json", &auth::sha256_hex(key.as_bytes())[..40]))
    }

    pub async fn kv_get(&self, key: &str) -> Res<Option<String>> {
        match tokio::fs::read_to_string(self.kv_path(key)).await {
            Ok(v) => Ok(Some(v)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    pub async fn kv_put(&self, key: &str, value: &str) -> Res<()> {
        write_atomic(&self.kv_path(key), value.as_bytes()).await
    }

    pub async fn kv_del(&self, key: &str) -> Res<()> {
        match tokio::fs::remove_file(self.kv_path(key)).await {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        }
    }

    pub async fn ping(&self) -> Res<()> {
        tokio::fs::metadata(&self.root).await?;
        Ok(())
    }
}
