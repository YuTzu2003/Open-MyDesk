//! Local address book. Connection history, passwords and auth codes are
//! deliberately absent. Entries are scoped to the discovery network.
use anyhow::{Result, ensure};
use rusqlite::{Connection, params};
use std::path::Path;

pub struct PeerStore {
    db: Connection,
}

#[derive(Clone)]
pub struct Computer {
    pub device_id: String,
    pub name: String,
    pub favorite: bool,
    pub last_seen: Option<String>,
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
        Ok(Self { db })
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
            "SELECT device_id,name,favorite,last_seen FROM saved_computers
            WHERE network=?1 ORDER BY favorite DESC, name, device_id LIMIT 200",
        )?;
        Ok(query
            .query_map([network], |r| {
                Ok(Computer {
                    device_id: r.get(0)?,
                    name: r.get(1)?,
                    favorite: r.get(2)?,
                    last_seen: r.get(3)?,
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
