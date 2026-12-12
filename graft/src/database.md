# src/database.rs

- DeviceRecord · struct · L9-L12 — pub struct DeviceRecord
- Database · struct · L14-L16 — pub struct Database
- LegacyRegistry · struct · L19-L22 — struct LegacyRegistry
- LegacyDeviceRecord · struct · L25-L28 — struct LegacyDeviceRecord
- open · function · L31-L69 — pub fn open(path: &Path) -> Result<Self>
- import_legacy_registry · function · L72-L105 — pub fn import_legacy_registry(&mut self, path: &Path) -> Result<()>
- load_devices · function · L107-L129 — pub fn load_devices(&self) -> Result<HashMap<String, DeviceRecord>>
- register_device · function · L131-L141 — pub fn register_device(&self, device_id: &str, token_sha256: &str, now: &str) -> Result<()>
- update_last_seen · function · L143-L151 — pub fn update_last_seen(&self, device_id: &str, now: &str) -> Result<()>
- record_attempt · function · L153-L176 — pub fn record_attempt(
- mark_accepted · function · L178-L192 — pub fn mark_accepted(&self, session_id: &str, allow_control: bool) -> Result<()>
- mark_connected · function · L194-L204 — pub fn mark_connected(&self, session_id: &str, connected_at_utc: &str) -> Result<()>
- finish_session · function · L206-L223 — pub fn finish_session(
