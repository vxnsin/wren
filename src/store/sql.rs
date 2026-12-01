use sqlx::any::{AnyPoolOptions, install_default_drivers};
use sqlx::{AnyPool, Row};

use super::{MailboxInfo, Summary, UserRecord};
use crate::Res;

/// MySQL reports TEXT columns as BLOB through the Any driver.
fn text(row: &sqlx::any::AnyRow, col: &str) -> Res<String> {
    match row.try_get::<String, _>(col) {
        Ok(s) => Ok(s),
        Err(_) => Ok(String::from_utf8(row.try_get::<Vec<u8>, _>(col)?)?),
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Sqlite,
    Postgres,
    Mysql,
}

/// SQLite, PostgreSQL and MySQL/MariaDB through sqlx's `Any` driver.
pub struct Sql {
    pool: AnyPool,
    kind: Kind,
    msg: String,
    user: String,
    kv: String,
}

impl Sql {
    pub async fn open(url: &str, prefix: &str) -> Res<Self> {
        install_default_drivers();
        let scheme = url.split(':').next().unwrap_or("").to_ascii_lowercase();
        let (kind, url) = match scheme.as_str() {
            "sqlite" => {
                let sep = if url.contains('?') { '&' } else { '?' };
                let url = if url.contains("mode=") { url.to_string() } else { format!("{url}{sep}mode=rwc") };
                (Kind::Sqlite, url)
            }
            "postgres" | "postgresql" => (Kind::Postgres, url.to_string()),
            _ => (Kind::Mysql, url.replacen("mariadb://", "mysql://", 1)),
        };
        let pool = AnyPoolOptions::new().max_connections(if kind == Kind::Sqlite { 1 } else { 8 }).connect(&url).await?;
        let p: String = prefix.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' }).collect();
        let s = Self { pool, kind, msg: format!("{p}messages"), user: format!("{p}users"), kv: format!("{p}kv") };
        s.migrate().await?;
        Ok(s)
    }

    pub fn kind(&self) -> &'static str {
        match self.kind {
            Kind::Sqlite => "sqlite",
            Kind::Postgres => "postgres",
            Kind::Mysql => "mysql",
        }
    }

    async fn migrate(&self) -> Res<()> {
        let (blob, text) = match self.kind {
            Kind::Sqlite => ("BLOB", "TEXT"),
            Kind::Postgres => ("BYTEA", "TEXT"),
            Kind::Mysql => ("LONGBLOB", "LONGTEXT"),
        };
        let stmts = [
            format!(
                "CREATE TABLE IF NOT EXISTS {} (id VARCHAR(32) PRIMARY KEY, mailbox VARCHAR(255) NOT NULL, category VARCHAR(64) NOT NULL, meta {text} NOT NULL, raw {blob} NOT NULL)",
                self.msg
            ),
            format!("CREATE TABLE IF NOT EXISTS {} (address VARCHAR(255) PRIMARY KEY, data {text} NOT NULL)", self.user),
            format!("CREATE TABLE IF NOT EXISTS {} (k VARCHAR(191) PRIMARY KEY, v {text} NOT NULL)", self.kv),
        ];
        for s in stmts {
            sqlx::query(&s).execute(&self.pool).await?;
        }
        // MySQL has no CREATE INDEX IF NOT EXISTS; a duplicate index is the only expected failure.
        let _ = sqlx::query(&format!("CREATE INDEX {0}_box ON {0} (mailbox, category, id)", self.msg)).execute(&self.pool).await;
        Ok(())
    }

    fn q(&self, sql: &str) -> String {
        if self.kind != Kind::Postgres {
            return sql.to_string();
        }
        let mut out = String::with_capacity(sql.len() + 8);
        let mut n = 0;
        for c in sql.chars() {
            if c == '?' {
                n += 1;
                out.push_str(&format!("${n}"));
            } else {
                out.push(c);
            }
        }
        out
    }

    pub async fn put(&self, s: &Summary, raw: &[u8]) -> Res<()> {
        sqlx::query(&self.q(&format!("INSERT INTO {} (id, mailbox, category, meta, raw) VALUES (?, ?, ?, ?, ?)", self.msg)))
            .bind(&s.id)
            .bind(&s.mailbox)
            .bind(&s.category)
            .bind(serde_json::to_string(s)?)
            .bind(raw.to_vec())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn list(&self, mailbox: &str, category: Option<&str>, limit: usize, offset: usize) -> Res<Vec<Summary>> {
        let rows = match category {
            Some(c) => {
                sqlx::query(
                    &self.q(&format!("SELECT meta FROM {} WHERE mailbox = ? AND category = ? ORDER BY id DESC LIMIT ? OFFSET ?", self.msg)),
                )
                .bind(mailbox)
                .bind(c)
                .bind(limit as i64)
                .bind(offset as i64)
                .fetch_all(&self.pool)
                .await?
            }
            None => {
                sqlx::query(&self.q(&format!("SELECT meta FROM {} WHERE mailbox = ? ORDER BY id DESC LIMIT ? OFFSET ?", self.msg)))
                    .bind(mailbox)
                    .bind(limit as i64)
                    .bind(offset as i64)
                    .fetch_all(&self.pool)
                    .await?
            }
        };
        rows.iter().map(|r| Ok(serde_json::from_str(&text(r, "meta")?)?)).collect()
    }

    pub async fn get(&self, id: &str) -> Res<Option<(Summary, Vec<u8>)>> {
        let row =
            sqlx::query(&self.q(&format!("SELECT meta, raw FROM {} WHERE id = ?", self.msg))).bind(id).fetch_optional(&self.pool).await?;
        match row {
            Some(r) => Ok(Some((serde_json::from_str(&text(&r, "meta")?)?, r.try_get::<Vec<u8>, _>("raw")?))),
            None => Ok(None),
        }
    }

    pub async fn summary(&self, id: &str) -> Res<Option<Summary>> {
        let row = sqlx::query(&self.q(&format!("SELECT meta FROM {} WHERE id = ?", self.msg))).bind(id).fetch_optional(&self.pool).await?;
        match row {
            Some(r) => Ok(Some(serde_json::from_str(&text(&r, "meta")?)?)),
            None => Ok(None),
        }
    }

    pub async fn update(&self, s: &Summary) -> Res<()> {
        let r = sqlx::query(&self.q(&format!("UPDATE {} SET category = ?, meta = ? WHERE id = ?", self.msg)))
            .bind(&s.category)
            .bind(serde_json::to_string(s)?)
            .bind(&s.id)
            .execute(&self.pool)
            .await?;
        if r.rows_affected() == 0 && self.summary(&s.id).await?.is_none() {
            return Err("message not found".into());
        }
        Ok(())
    }

    pub async fn delete(&self, id: &str) -> Res<bool> {
        let r = sqlx::query(&self.q(&format!("DELETE FROM {} WHERE id = ?", self.msg))).bind(id).execute(&self.pool).await?;
        Ok(r.rows_affected() > 0)
    }

    pub async fn mailboxes(&self) -> Res<Vec<MailboxInfo>> {
        let rows = sqlx::query(&format!("SELECT mailbox, COUNT(*) AS n FROM {} GROUP BY mailbox ORDER BY mailbox", self.msg))
            .fetch_all(&self.pool)
            .await?;
        rows.iter().map(|r| Ok(MailboxInfo { address: r.try_get("mailbox")?, messages: r.try_get::<i64, _>("n")?.max(0) as u64 })).collect()
    }

    async fn replace(&self, table: &str, key_col: &str, val_col: &str, key: &str, value: &str) -> Res<()> {
        let mut tx = self.pool.begin().await?;
        sqlx::query(&self.q(&format!("DELETE FROM {table} WHERE {key_col} = ?"))).bind(key).execute(&mut *tx).await?;
        sqlx::query(&self.q(&format!("INSERT INTO {table} ({key_col}, {val_col}) VALUES (?, ?)")))
            .bind(key)
            .bind(value)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn get_user(&self, address: &str) -> Res<Option<UserRecord>> {
        let row = sqlx::query(&self.q(&format!("SELECT data FROM {} WHERE address = ?", self.user)))
            .bind(address)
            .fetch_optional(&self.pool)
            .await?;
        match row {
            Some(r) => Ok(Some(serde_json::from_str(&text(&r, "data")?)?)),
            None => Ok(None),
        }
    }

    pub async fn put_user(&self, u: &UserRecord) -> Res<()> {
        self.replace(&self.user, "address", "data", &u.address, &serde_json::to_string(u)?).await
    }

    pub async fn delete_user(&self, address: &str) -> Res<bool> {
        let r = sqlx::query(&self.q(&format!("DELETE FROM {} WHERE address = ?", self.user))).bind(address).execute(&self.pool).await?;
        Ok(r.rows_affected() > 0)
    }

    pub async fn users(&self) -> Res<Vec<UserRecord>> {
        let rows = sqlx::query(&format!("SELECT data FROM {} ORDER BY address", self.user)).fetch_all(&self.pool).await?;
        rows.iter().map(|r| Ok(serde_json::from_str(&text(r, "data")?)?)).collect()
    }

    pub async fn kv_get(&self, key: &str) -> Res<Option<String>> {
        let row = sqlx::query(&self.q(&format!("SELECT v FROM {} WHERE k = ?", self.kv))).bind(key).fetch_optional(&self.pool).await?;
        Ok(match row {
            Some(r) => Some(text(&r, "v")?),
            None => None,
        })
    }

    pub async fn kv_put(&self, key: &str, value: &str) -> Res<()> {
        self.replace(&self.kv, "k", "v", key, value).await
    }

    pub async fn kv_del(&self, key: &str) -> Res<()> {
        sqlx::query(&self.q(&format!("DELETE FROM {} WHERE k = ?", self.kv))).bind(key).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn ping(&self) -> Res<()> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }
}
