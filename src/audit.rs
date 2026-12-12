use std::{fs::OpenOptions, io::Write, time::Duration};

use anyhow::{Context, Result};
use chrono::Utc;
use serde::Serialize;

#[derive(Serialize)]
struct AuditEvent<'a> {
    timestamp_utc: String,
    device_id: Option<&'a str>,
    session_id: Option<&'a str>,
    source: &'a str,
    result: &'a str,
    duration_seconds: Option<u64>,
}

pub fn log_event(
    device_id: Option<&str>,
    session_id: Option<&str>,
    source: &str,
    result: &str,
    duration: Option<Duration>,
) -> Result<()> {
    let path = crate::config::AppConfig::data_dir()?.join("events.jsonl");
    let event = AuditEvent {
        timestamp_utc: Utc::now().to_rfc3339(),
        device_id,
        session_id,
        source,
        result,
        duration_seconds: duration.map(|d| d.as_secs()),
    };
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .with_context(|| format!("open audit log {}", path.display()))?;
    serde_json::to_writer(&mut file, &event)?;
    file.write_all(b"\n")?;
    Ok(())
}
