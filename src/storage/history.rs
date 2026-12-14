//! Who connected to this computer, and where this one connected to.
//!
//! Names and IDs are what the other side says about itself, so they help to
//! recognize a computer but prove nothing.
use std::path::Path;

use anyhow::Result;
use chrono::{DateTime, SecondsFormat, Utc};
use rusqlite::{Connection, OptionalExtension as _, params};

/// Older ones are dropped.
const KEPT: u32 = 2000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Not answered or verified yet.
    Waiting,
    Connected,
    Rejected,
    /// Someone tried a wrong password or code.
    Wrong,
    /// Whoever asked did not wait for the answer.
    Cancelled,
    Failed,
}

impl Outcome {
    const ALL: [(Self, &'static str); 6] = [
        (Self::Waiting, "waiting"),
        (Self::Connected, "connected"),
        (Self::Rejected, "rejected"),
        (Self::Wrong, "wrong"),
        (Self::Cancelled, "cancelled"),
        (Self::Failed, "failed"),
    ];

    fn text(self) -> &'static str {
        Self::ALL[self as usize].1
    }

    fn parse(text: &str) -> Self {
        let known = Self::ALL.into_iter().find(|(_, name)| *name == text);
        known.map_or(Self::Failed, |(outcome, _)| outcome)
    }
}

#[derive(Debug, Clone)]
pub struct Record {
    pub name: String,
    pub device_id: Option<String>,
    pub address: Option<String>,
    /// With the password, instead of someone confirming.
    pub by_password: Option<bool>,
    pub control: bool,
    pub file_drop: bool,
    pub began: Option<DateTime<Utc>>,
    pub connected: Option<DateTime<Utc>>,
    pub ended: Option<DateTime<Utc>>,
    /// Still going on.
    pub open: bool,
    pub outcome: Outcome,
    pub reason: String,
}

pub struct History {
    db: Connection,
}

/// Always the same length, so that the order of the texts is that of the times.
fn text(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn now() -> String {
    text(Utc::now())
}

fn time(text: Option<String>) -> Option<DateTime<Utc>> {
    let time = DateTime::parse_from_rfc3339(&text?).ok()?;
    Some(time.to_utc())
}

fn printable(text: &str) -> String {
    let text = text.chars().filter(|c| !c.is_control());
    text.take(80).collect::<String>().trim().to_owned()
}

impl History {
    /// `earlier` is the diagnostics file, the only record before this one.
    pub fn open(path: &Path, earlier: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(2))?;
        let known = db.prepare("SELECT session FROM connections").is_ok();
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS connections (
                session TEXT NOT NULL PRIMARY KEY, incoming INTEGER NOT NULL,
                name TEXT NOT NULL, device_id TEXT, address TEXT,
                by_password INTEGER, control INTEGER NOT NULL DEFAULT 0,
                began TEXT NOT NULL, connected TEXT, ended TEXT,
                open INTEGER NOT NULL DEFAULT 1, outcome TEXT NOT NULL,
                reason TEXT NOT NULL DEFAULT '');
            CREATE INDEX IF NOT EXISTS connections_by_time ON connections(incoming, began);",
        )?;
        let has_file_drop = {
            let mut columns = db.prepare("PRAGMA table_info(connections)")?;
            let names = columns.query_map([], |row| row.get::<_, String>(1))?;
            names.collect::<rusqlite::Result<Vec<_>>>()?.iter().any(|name| name == "file_drop")
        };
        if !has_file_drop {
            db.execute("ALTER TABLE connections ADD COLUMN file_drop INTEGER NOT NULL DEFAULT 0", [])?;
        }
        // What the app could not finish because it was ended itself.
        db.execute(
            "UPDATE connections SET open=0,
                outcome=CASE outcome WHEN 'waiting' THEN 'cancelled' ELSE outcome END
            WHERE open=1",
            [],
        )?;
        let history = Self { db };
        if !known {
            history.import(&std::fs::read_to_string(earlier).unwrap_or_default())?;
        }
        Ok(history)
    }

    /// The old file only names those who connected to this computer.
    fn import(&self, earlier: &str) -> Result<()> {
        let insert = self.db.unchecked_transaction()?;
        for line in earlier.lines() {
            let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else {
                continue;
            };
            let field = |name: &str| event[name].as_str();
            let (Some(session), Some(source), Some(result), Some(at)) = (
                field("session_id"),
                field("source"),
                field("result"),
                time(field("timestamp_utc").map(str::to_owned)),
            ) else {
                continue;
            };
            let control = result == "accepted_control";
            if control || result == "accepted_view_only" {
                self.db.execute(
                    "INSERT OR IGNORE INTO connections
                        (session,incoming,name,control,began,connected,open,outcome)
                    VALUES(?1,1,?2,?3,?4,?4,0,'connected')",
                    params![session, printable(source), control, text(at)],
                )?;
            } else if event["duration_seconds"].is_u64() {
                self.db.execute(
                    "UPDATE connections SET ended=?2, reason=?3 WHERE session=?1 AND ended IS NULL",
                    params![session, text(at), result],
                )?;
            }
        }
        insert.commit()?;
        Ok(())
    }

    /// Someone asks to connect, or this computer does.
    pub fn begin(
        &self,
        session: &str,
        incoming: bool,
        name: &str,
        device_id: Option<&str>,
        address: Option<&str>,
    ) -> Result<()> {
        let name = printable(name);
        // Typing the password withdraws the question and asks anew, which is one
        // attempt to connect and not two.
        let recent = text(Utc::now() - chrono::Duration::minutes(10));
        self.db.execute(
            "DELETE FROM connections WHERE outcome='cancelled' AND began>?1 AND incoming=?2
                AND CASE WHEN ?2 THEN name=?3 AND address IS ?4 ELSE device_id IS ?5 END",
            params![recent, incoming, name, address, device_id],
        )?;
        self.db.execute(
            "INSERT OR IGNORE INTO connections
                (session,incoming,name,device_id,address,began,outcome)
            VALUES(?1,?2,?3,?4,?5,?6,'waiting')",
            params![session, incoming, name, device_id, address, now()],
        )?;
        self.db.execute(
            "DELETE FROM connections WHERE rowid NOT IN
                (SELECT rowid FROM connections ORDER BY began DESC, rowid DESC LIMIT ?1)",
            [KEPT],
        )?;
        Ok(())
    }

    pub fn method(&self, session: &str, by_password: bool) -> Result<()> {
        self.db.execute(
            "UPDATE connections SET by_password=?2 WHERE session=?1",
            params![session, by_password],
        )?;
        Ok(())
    }

    pub fn file_drop(&self, session: &str) -> Result<()> {
        self.db.execute("UPDATE connections SET file_drop=1 WHERE session=?1", [session])?;
        Ok(())
    }

    pub fn address(&self, session: &str, address: &str) -> Result<()> {
        self.db.execute(
            "UPDATE connections SET address=?2 WHERE session=?1",
            params![session, address],
        )?;
        Ok(())
    }

    /// What the other side told about itself; nothing is taken back.
    pub fn identify(
        &self,
        session: &str,
        name: Option<&str>,
        device_id: Option<&str>,
    ) -> Result<()> {
        let name = name.map(printable).filter(|name| !name.is_empty());
        self.db.execute(
            "UPDATE connections SET name=COALESCE(?2,name), device_id=COALESCE(?3,device_id)
            WHERE session=?1",
            params![session, name, device_id],
        )?;
        Ok(())
    }

    pub fn connected(&self, session: &str, control: bool) -> Result<()> {
        self.db.execute(
            "UPDATE connections SET connected=?2, control=?3, outcome='connected'
            WHERE session=?1 AND open=1",
            params![session, now(), control],
        )?;
        Ok(())
    }

    /// The first reason counts. `outcome` is for those that never connected.
    pub fn end(&self, session: &str, outcome: Outcome, reason: &str) -> Result<()> {
        self.db.execute(
            "UPDATE connections SET ended=?2, open=0, reason=?4,
                outcome=CASE WHEN connected IS NULL THEN ?3 ELSE 'connected' END
            WHERE session=?1 AND open=1",
            params![session, now(), outcome.text(), printable(reason)],
        )?;
        Ok(())
    }

    /// The latest come first.
    pub fn list(&self, incoming: bool, limit: u32) -> Result<Vec<Record>> {
        let mut query = self.db.prepare(
            "SELECT name,device_id,address,by_password,control,began,connected,ended,open,
                outcome,reason,file_drop
            FROM connections WHERE incoming=?1 ORDER BY began DESC, rowid DESC LIMIT ?2",
        )?;
        Ok(query
            .query_map(params![incoming, limit], |row| {
                Ok(Record {
                    name: row.get(0)?,
                    device_id: row.get(1)?,
                    address: row.get(2)?,
                    by_password: row.get(3)?,
                    control: row.get(4)?,
                    began: time(row.get(5)?),
                    connected: time(row.get(6)?),
                    ended: time(row.get(7)?),
                    open: row.get(8)?,
                    outcome: Outcome::parse(&row.get::<_, String>(9)?),
                    reason: row.get(10)?,
                    file_drop: row.get(11)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// How often someone tried a wrong password or code on this computer.
    pub fn wrong_attempts(&self, days: i64) -> Result<u32> {
        let since = text(Utc::now() - chrono::Duration::days(days));
        let count = self
            .db
            .query_row(
                "SELECT COUNT(*) FROM connections
                WHERE incoming=1 AND outcome='wrong' AND began>?1",
                [since],
                |row| row.get(0),
            )
            .optional()?;
        Ok(count.unwrap_or(0))
    }

    /// Keeps what is still going on.
    pub fn clear(&self, incoming: bool) -> Result<()> {
        self.db.execute(
            "DELETE FROM connections WHERE incoming=?1 AND open=0",
            [incoming],
        )?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn empty() -> History {
        History::open(Path::new(":memory:"), Path::new("")).unwrap()
    }

    #[test]
    fn a_connection_is_recorded_from_question_to_end() {
        let history = empty();
        let ip = Some("192.168.1.20");
        // Asked first, then typed the password: one entry.
        history.begin("a", true, "LAPTOP", None, ip).unwrap();
        history.end("a", Outcome::Cancelled, "").unwrap();
        history.begin("b", true, "LAPTOP", None, ip).unwrap();
        history.method("b", true).unwrap();
        assert!(history.list(true, 10).unwrap()[0].open);
        history.connected("b", true).unwrap();
        let id = Some("ABCD1234EF56");
        history.identify("b", None, id).unwrap();
        history.end("b", Outcome::Cancelled, "控制端中斷").unwrap();
        history.end("b", Outcome::Failed, "later").unwrap();

        let records = history.list(true, 10).unwrap();
        assert_eq!(records.len(), 1);
        let record = &records[0];
        assert_eq!(record.outcome, Outcome::Connected);
        assert_eq!(
            (record.name.as_str(), record.reason.as_str()),
            ("LAPTOP", "控制端中斷")
        );
        assert_eq!(
            (record.address.as_deref(), record.device_id.as_deref()),
            (ip, id)
        );
        assert_eq!((record.by_password, record.control), (Some(true), true));
        assert!(!record.open && record.connected <= record.ended);
        assert!(history.list(false, 10).unwrap().is_empty());
    }

    #[test]
    fn wrong_passwords_are_counted_and_both_lists_are_cleared_alone() {
        let history = empty();
        for session in ["a", "b"] {
            history.begin(session, true, "X\n", None, None).unwrap();
            history.end(session, Outcome::Wrong, "").unwrap();
        }
        history
            .begin("c", false, "", Some("ABCD1234EF56"), None)
            .unwrap();
        assert_eq!(history.wrong_attempts(30).unwrap(), 2);
        assert_eq!(history.list(true, 10).unwrap()[0].name, "X");
        history.clear(true).unwrap();
        history.clear(false).unwrap();
        assert!(history.list(true, 10).unwrap().is_empty());
        assert_eq!(history.list(false, 10).unwrap().len(), 1);
    }

    #[test]
    fn earlier_connections_come_from_the_diagnostics_once() {
        let folder = std::env::temp_dir().join(format!("history-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&folder).unwrap();
        let (path, earlier) = (folder.join("db"), folder.join("events.jsonl"));
        let event = |at: &str, source: &str, result: &str, duration: &str| {
            format!(
                r#"{{"timestamp_utc":"2026-12-12T0{at}:00.123456789+00:00","device_id":null,"session_id":"s","source":"{source}","result":"{result}","duration_seconds":{duration}}}"#
            )
        };
        let lines = [
            event("1:00", "LAPTOP", "accepted_control", "null"),
            event("1:05", "LAPTOP", "控制端中斷", "300"),
            "damaged".to_owned(),
            event("2:00", "本機使用者", "connection_requested", "null"),
        ];
        std::fs::write(&earlier, lines.join("\n")).unwrap();
        for _ in 0..2 {
            let history = History::open(&path, &earlier).unwrap();
            let records = history.list(true, 10).unwrap();
            assert_eq!(records.len(), 1);
            let length = records[0].ended.unwrap() - records[0].connected.unwrap();
            assert_eq!(length.num_seconds(), 300);
            assert!(!records[0].open);
        }
        // Not finished before the app ended.
        let history = History::open(&path, &earlier).unwrap();
        history.begin("t", true, "PC", None, None).unwrap();
        drop(history);
        let history = History::open(&path, &earlier).unwrap();
        let record = &history.list(true, 10).unwrap()[0];
        assert!(!record.open && record.outcome == Outcome::Cancelled);
        drop(history);
        let _ = std::fs::remove_dir_all(folder);
    }
}
