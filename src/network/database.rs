use std::{collections::HashMap, path::Path, time::Duration};

use anyhow::{Context, Result};
use chrono::Utc;
use rusqlite::{Connection, params};
use serde::Deserialize;

#[derive(Debug, Clone)]
pub struct DeviceRecord {
    pub token_sha256: String,
    pub last_seen_utc: Option<String>,
}

pub struct Database {
    connection: Connection,
}

#[derive(Deserialize)]
struct LegacyRegistry {
    #[serde(default)]
    devices: HashMap<String, LegacyDeviceRecord>,
}

#[derive(Deserialize)]
struct LegacyDeviceRecord {
    token_sha256: String,
    last_seen_utc: Option<String>,
}

impl Database {
    pub fn open(path: &Path) -> Result<Self> {
        let connection = Connection::open(path)
            .with_context(|| format!("open SQLite database {}", path.display()))?;
        connection
            .busy_timeout(Duration::from_secs(5))
            .context("set SQLite busy timeout")?;
        connection
            .pragma_update(None, "journal_mode", "WAL")
            .context("enable SQLite write-ahead log")?;
        connection
            .pragma_update(None, "foreign_keys", "ON")
            .context("enable SQLite foreign keys")?;
        connection
            .execute_batch(
                "CREATE TABLE IF NOT EXISTS devices (
                device_id TEXT PRIMARY KEY,
                token_sha256 TEXT NOT NULL,
                created_at_utc TEXT NOT NULL,
                last_seen_utc TEXT
            );
            CREATE TABLE IF NOT EXISTS connection_history (
                session_id TEXT PRIMARY KEY,
                host_device_id TEXT NOT NULL,
                controller_name TEXT NOT NULL,
                requested_at_utc TEXT NOT NULL,
                connected_at_utc TEXT,
                ended_at_utc TEXT,
                permission TEXT,
                result TEXT NOT NULL,
                duration_seconds INTEGER,
                detail TEXT
            );
            CREATE INDEX IF NOT EXISTS idx_connection_history_host_requested
                ON connection_history(host_device_id, requested_at_utc DESC);",
            )
            .context("create Open-MyDesk SQLite tables")?;

        Ok(Self { connection })
    }

    /// Imports the previous JSON device registry without overwriting newer rows.
    pub fn import_legacy_registry(&mut self, path: &Path) -> Result<()> {
        if !path.exists() {
            return Ok(());
        }
        let bytes = std::fs::read(path)
            .with_context(|| format!("read legacy registry {}", path.display()))?;
        let legacy: LegacyRegistry = serde_json::from_slice(&bytes)
            .with_context(|| format!("parse legacy registry {}", path.display()))?;
        let now = Utc::now().to_rfc3339();
        let transaction = self
            .connection
            .transaction()
            .context("start SQLite device registry migration")?;
        for (device_id, record) in legacy.devices {
            let created_at = record.last_seen_utc.as_deref().unwrap_or(&now);
            transaction
                .execute(
                    "INSERT OR IGNORE INTO devices
                     (device_id, token_sha256, created_at_utc, last_seen_utc)
                     VALUES (?1, ?2, ?3, ?4)",
                    params![
                        device_id,
                        record.token_sha256,
                        created_at,
                        record.last_seen_utc
                    ],
                )
                .context("import legacy device registration")?;
        }
        transaction
            .commit()
            .context("commit SQLite device registry migration")?;
        Ok(())
    }

    pub fn load_devices(&self) -> Result<HashMap<String, DeviceRecord>> {
        let mut statement = self
            .connection
            .prepare("SELECT device_id, token_sha256, last_seen_utc FROM devices")
            .context("prepare device registry query")?;
        let rows = statement
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    DeviceRecord {
                        token_sha256: row.get(1)?,
                        last_seen_utc: row.get(2)?,
                    },
                ))
            })
            .context("query device registry")?;
        let mut devices = HashMap::new();
        for row in rows {
            let (device_id, record) = row.context("read device registry row")?;
            devices.insert(device_id, record);
        }
        Ok(devices)
    }

    pub fn register_device(&self, device_id: &str, token_sha256: &str, now: &str) -> Result<()> {
        self.connection
            .execute(
                "INSERT INTO devices(device_id, token_sha256, created_at_utc, last_seen_utc)
                 VALUES (?1, ?2, ?3, ?3)
                 ON CONFLICT(device_id) DO UPDATE SET last_seen_utc = excluded.last_seen_utc",
                params![device_id, token_sha256, now],
            )
            .context("save device registration")?;
        Ok(())
    }

    pub fn update_last_seen(&self, device_id: &str, now: &str) -> Result<()> {
        self.connection
            .execute(
                "UPDATE devices SET last_seen_utc = ?2 WHERE device_id = ?1",
                params![device_id, now],
            )
            .context("update device last-seen time")?;
        Ok(())
    }

    pub fn record_attempt(
        &self,
        session_id: &str,
        host_device_id: &str,
        controller_name: &str,
        requested_at_utc: &str,
        result: &str,
    ) -> Result<()> {
        self.connection
            .execute(
                "INSERT INTO connection_history
                 (session_id, host_device_id, controller_name, requested_at_utc, result)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    session_id,
                    host_device_id,
                    controller_name,
                    requested_at_utc,
                    result
                ],
            )
            .context("save connection attempt")?;
        Ok(())
    }

    pub fn mark_accepted(&self, session_id: &str, allow_control: bool) -> Result<()> {
        let permission = if allow_control {
            "control"
        } else {
            "view_only"
        };
        self.connection
            .execute(
                "UPDATE connection_history SET permission = ?2, result = 'accepted'
                 WHERE session_id = ?1",
                params![session_id, permission],
            )
            .context("record session approval")?;
        Ok(())
    }

    pub fn mark_connected(&self, session_id: &str, connected_at_utc: &str) -> Result<()> {
        self.connection
            .execute(
                "UPDATE connection_history
                 SET connected_at_utc = ?2, result = 'connected'
                 WHERE session_id = ?1",
                params![session_id, connected_at_utc],
            )
            .context("record session start")?;
        Ok(())
    }

    pub fn finish_session(
        &self,
        session_id: &str,
        ended_at_utc: &str,
        result: &str,
        duration_seconds: Option<u64>,
        detail: &str,
    ) -> Result<()> {
        self.connection
            .execute(
                "UPDATE connection_history
                 SET ended_at_utc = ?2, result = ?3, duration_seconds = ?4, detail = ?5
                 WHERE session_id = ?1",
                params![session_id, ended_at_utc, result, duration_seconds, detail],
            )
            .context("record session end")?;
        Ok(())
    }
}
