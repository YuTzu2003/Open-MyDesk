# src/lan.rs

- PORT · constant · L28-L28 — const PORT: u16 = 21119;
- DISCOVERY_PORT · constant · L29-L29 — const DISCOVERY_PORT: u16 = 21118;
- PREFIX · constant · L30-L30 — const PREFIX: &str = "REMOTEDESK-DISCOVER-1 ";
- spawn_status_probe · function · L32-L85 — pub fn spawn_status_probe(ids: Vec<String>) -> ClientHandle
- spawn_host · function · L87-L110 — pub fn spawn_host(device_id: String) -> ClientHandle
- host_loop · function · L112-L174 — async fn host_loop(
- serve_peer · function · L176-L260 — async fn serve_peer(
- send · function · L262-L270 — async fn send<S>(tx: &mut S, message: &ServerMessage) -> Result<()>
- discover · function · L272-L298 — pub async fn discover(device_id: &str) -> Result<SocketAddr>
- tests · module · L301-L418 — mod tests
- lan_discovery_and_approval_flow · function · L306-L409 — async fn lan_discovery_and_approval_flow()
- session_id_for_test · function · L411-L417 — fn session_id_for_test(waiting: &str) -> String
