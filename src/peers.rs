//! Local address book. Computers are added when they are connected to. Their
//! passwords are only kept if asked to, readable for this Windows user alone.
//! Entries are scoped to the discovery network.
use anyhow::{Result, ensure};
use rusqlite::{Connection, OptionalExtension as _, params};
use std::path::Path;

use crate::{
    config::{protect_text, reveal_text},
    specs::Specs,
};

pub struct PeerStore {
    db: Connection,
}

#[derive(Clone)]
pub struct Computer {
    pub device_id: String,
    pub name: String,
    pub favorite: bool,
    pub last_seen: Option<String>,
    pub has_password: bool,
}

pub fn normalize_id(value: &str) -> Result<String> {
    let id: String = value
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '-')
        .collect::<String>()
        .to_ascii_uppercase();
    ensure!(
        id.len() == 12 && id.chars().all(|c| c.is_ascii_alphanumeric()),
        "裝置 ID 需為 12 個英數字"
    );
    Ok(id)
}

impl PeerStore {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(2))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
            CREATE TABLE IF NOT EXISTS saved_computers (
                network TEXT NOT NULL, device_id TEXT NOT NULL, name TEXT NOT NULL,
                favorite INTEGER NOT NULL DEFAULT 0, last_attempt TEXT,
                last_connected TEXT, last_seen TEXT,
                PRIMARY KEY(network, device_id));",
        )?;
        // Lists from before passwords could be kept.
        let known = db
            .prepare("SELECT protected_password FROM saved_computers")
            .is_ok();
        if !known {
            db.execute_batch("ALTER TABLE saved_computers ADD COLUMN protected_password TEXT")?;
        }
        if db.prepare("SELECT specs FROM saved_computers").is_err() {
            db.execute_batch(
                "ALTER TABLE saved_computers ADD COLUMN specs TEXT;
                ALTER TABLE saved_computers ADD COLUMN specs_at TEXT;",
            )?;
        }
        if db.prepare("SELECT thumbnail FROM saved_computers").is_err() {
            db.execute_batch("ALTER TABLE saved_computers ADD COLUMN thumbnail BLOB")?;
        }
        Ok(Self { db })
    }

    /// Adds a computer that was connected to, or moves it to the front.
    pub fn connected(&self, network: &str, id: &str) -> Result<()> {
        let id = normalize_id(id)?;
        self.db.execute(
            "INSERT INTO saved_computers(network,device_id,name,last_connected)
            VALUES(?1,?2,?2,?3)
            ON CONFLICT(network,device_id) DO UPDATE SET last_connected=excluded.last_connected",
            params![network, id, chrono::Utc::now().to_rfc3339()],
        )?;
        Ok(())
    }

    /// The name a computer has itself, unless another one was chosen here.
    pub fn suggest_name(&self, network: &str, id: &str, name: &str) -> Result<()> {
        if !name.trim().is_empty() {
            self.db.execute(
                "UPDATE saved_computers SET name=?3
                WHERE network=?1 AND device_id=?2 AND name=device_id",
                params![network, id, name.trim()],
            )?;
        }
        Ok(())
    }

    /// `None` forgets it.
    pub fn set_password(&self, network: &str, id: &str, password: Option<&str>) -> Result<()> {
        let protected = password.map(protect_text).transpose()?;
        self.db.execute(
            "UPDATE saved_computers SET protected_password=?3 WHERE network=?1 AND device_id=?2",
            params![network, id, protected],
        )?;
        Ok(())
    }

    pub fn password(&self, network: &str, id: &str) -> Result<Option<String>> {
        let protected: Option<Option<String>> = self
            .db
            .query_row(
                "SELECT protected_password FROM saved_computers WHERE network=?1 AND device_id=?2",
                params![network, id],
                |row| row.get(0),
            )
            .optional()?;
        protected.flatten().as_deref().map(reveal_text).transpose()
    }

    pub fn save_computer(&self, network: &str, id: &str, name: &str) -> Result<()> {
        let id = normalize_id(id)?;
        let name = name.trim();
        ensure!(name.chars().count() <= 80, "電腦名稱最多 80 個字元");
        let name = if name.is_empty() { &id } else { name };
        self.db.execute(
            "INSERT INTO saved_computers(network,device_id,name) VALUES(?1,?2,?3)
            ON CONFLICT(network,device_id) DO UPDATE SET name=excluded.name",
            params![network, id, name],
        )?;
        Ok(())
    }

    pub fn computers(&self, network: &str) -> Result<Vec<Computer>> {
        let mut query = self.db.prepare(
            "SELECT device_id,name,favorite,last_seen,protected_password IS NOT NULL
            FROM saved_computers WHERE network=?1
            ORDER BY favorite DESC, last_connected DESC, name, device_id LIMIT 200",
        )?;
        Ok(query
            .query_map([network], |r| {
                Ok(Computer {
                    device_id: r.get(0)?,
                    name: r.get(1)?,
                    favorite: r.get(2)?,
                    last_seen: r.get(3)?,
                    has_password: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn favorite(&self, network: &str, id: &str, value: bool) -> Result<()> {
        self.db.execute(
            "UPDATE saved_computers SET favorite=?3 WHERE network=?1 AND device_id=?2",
            params![network, id, value],
        )?;
        Ok(())
    }

    pub fn thumbnail(&self, network: &str, id: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db
            .query_row(
                "SELECT thumbnail FROM saved_computers WHERE network=?1 AND device_id=?2",
                params![network, id],
                |row| row.get(0),
            )
            .optional()?
            .flatten())
    }

    pub fn set_thumbnail(&self, network: &str, id: &str, image: &[u8]) -> Result<()> {
        self.db.execute(
            "UPDATE saved_computers SET thumbnail=?3 WHERE network=?1 AND device_id=?2",
            params![network, id, image],
        )?;
        Ok(())
    }

    /// What the computer told when it was last connected to, and when that was.
    pub fn specs(&self, network: &str, id: &str) -> Result<Option<(Specs, String)>> {
        let found: Option<(Option<String>, Option<String>)> = self
            .db
            .query_row(
                "SELECT specs,specs_at FROM saved_computers WHERE network=?1 AND device_id=?2",
                params![network, id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((Some(json), at)) = found else {
            return Ok(None);
        };
        Ok(Some((serde_json::from_str(&json)?, at.unwrap_or_default())))
    }

    pub fn set_specs(&self, network: &str, id: &str, specs: &Specs) -> Result<()> {
        self.db.execute(
            "UPDATE saved_computers SET specs=?3, specs_at=?4 WHERE network=?1 AND device_id=?2",
            params![
                network,
                id,
                serde_json::to_string(specs)?,
                chrono::Utc::now().to_rfc3339()
            ],
        )?;
        Ok(())
    }

    pub fn forget(&self, network: &str, id: &str) -> Result<()> {
        self.db.execute(
            "DELETE FROM saved_computers WHERE network=?1 AND device_id=?2",
            params![network, id],
        )?;
        Ok(())
    }

    pub fn last_seen(&self, network: &str, id: &str, value: Option<&str>) -> Result<()> {
        if let Some(value) = value {
            self.db.execute(
                "UPDATE saved_computers SET last_seen=?3 WHERE network=?1 AND device_id=?2",
                params![network, id, value],
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn thumbnails_are_scoped_and_removed_with_computers() {
        let store = PeerStore::open(Path::new(":memory:")).unwrap();
        let id = "ABCD1234EF56";
        store.connected("lan", id).unwrap();
        store.connected("cloud", id).unwrap();
        store.set_thumbnail("lan", id, b"preview").unwrap();
        assert_eq!(
            store.thumbnail("lan", id).unwrap().as_deref(),
            Some(&b"preview"[..])
        );
        assert!(store.thumbnail("cloud", id).unwrap().is_none());
        store.forget("lan", id).unwrap();
        assert!(store.thumbnail("lan", id).unwrap().is_none());
    }

    #[test]
    fn address_book_and_networks_remain_separate() {
        let store = PeerStore::open(Path::new(":memory:")).unwrap();
        assert_eq!(normalize_id("abcd-1234 ef56").unwrap(), "ABCD1234EF56");
        assert!(normalize_id("../bad").is_err());
        store
            .save_computer("lan", "ABCD1234EF56", "家裡電腦")
            .unwrap();
        let peers = store.computers("lan").unwrap();
        assert_eq!(peers[0].name, "家裡電腦");
        assert!(store.computers("other-server").unwrap().is_empty());
        store.forget("lan", "ABCD1234EF56").unwrap();
        assert!(store.computers("lan").unwrap().is_empty());
    }

    #[test]
    fn connecting_remembers_a_computer_and_its_password() {
        let store = PeerStore::open(Path::new(":memory:")).unwrap();
        let (first, second) = ("AAAABBBBCCCC", "DDDDEEEEFFFF");
        store.connected("lan", first).unwrap();
        store.suggest_name("lan", first, "OFFICE-PC").unwrap();
        store.connected("lan", second).unwrap();
        let names = |store: &PeerStore| {
            let computers = store.computers("lan").unwrap();
            computers.into_iter().map(|c| c.name).collect::<Vec<_>>()
        };
        assert_eq!(names(&store), [second, "OFFICE-PC"]);

        // The latest comes first. A name that was chosen here stays.
        store.save_computer("lan", first, "公司").unwrap();
        store.connected("lan", first).unwrap();
        store.suggest_name("lan", first, "OFFICE-PC").unwrap();
        assert_eq!(names(&store), ["公司", second]);

        store
            .set_password("lan", first, Some("a Secret 1"))
            .unwrap();
        let stored: String = store
            .db
            .query_row(
                "SELECT protected_password FROM saved_computers WHERE device_id=?1",
                [first],
                |row| row.get(0),
            )
            .unwrap();
        assert!(!stored.contains("Secret"));
        let password = |id| store.password("lan", id).unwrap();
        assert_eq!(password(first).as_deref(), Some("a Secret 1"));
        assert_eq!(password(second), None);
        assert!(store.computers("lan").unwrap()[0].has_password);
        store.set_password("lan", first, None).unwrap();
        assert_eq!(password(first), None);
    }

    #[test]
    fn names_and_favorites_survive_restart() {
        let path = std::env::temp_dir().join(format!(
            "remotedesk-computers-{}.sqlite3",
            uuid::Uuid::new_v4()
        ));
        {
            let store = PeerStore::open(&path).unwrap();
            store
                .save_computer("signal", "ABCD1234EF56", "Office PC")
                .unwrap();
            store.favorite("signal", "ABCD1234EF56", true).unwrap();
        }
        {
            let store = PeerStore::open(&path).unwrap();
            let computers = store.computers("signal").unwrap();
            assert_eq!(computers[0].name, "Office PC");
            assert!(computers[0].favorite);
        }
        std::fs::remove_file(path).unwrap();
    }
}
