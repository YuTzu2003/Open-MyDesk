# src/peers.rs

- PeerStore · struct · L7-L9 — pub struct PeerStore
- Computer · struct · L12-L17 — pub struct Computer
- normalize_id · function · L19-L30 — pub fn normalize_id(value: &str) -> Result<String>
- open · function · L33-L45 — pub fn open(path: &Path) -> Result<Self>
- save_computer · function · L47-L58 — pub fn save_computer(&self, network: &str, id: &str, name: &str) -> Result<()>
- computers · function · L60-L75 — pub fn computers(&self, network: &str) -> Result<Vec<Computer>>
- favorite · function · L77-L83 — pub fn favorite(&self, network: &str, id: &str, value: bool) -> Result<()>
- forget · function · L85-L91 — pub fn forget(&self, network: &str, id: &str) -> Result<()>
- last_seen · function · L93-L101 — pub fn last_seen(&self, network: &str, id: &str, value: Option<&str>) -> Result<()>
- tests · module · L105-L143 — mod tests
- address_book_and_networks_remain_separate · function · L108-L120 — fn address_book_and_networks_remain_separate()
- names_and_favorites_survive_restart · function · L123-L142 — fn names_and_favorites_survive_restart()
