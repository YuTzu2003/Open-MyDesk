# src/client.rs

- NetEvent · enum · L11-L18 — pub enum NetEvent
- Outbound · enum · L21-L25 — pub enum Outbound
- ClientHandle · struct · L27-L30 — pub struct ClientHandle
- ClientRole · enum · L33-L43 — enum ClientRole
- spawn_monitor · function · L45-L47 — pub fn spawn_monitor(server_url: String) -> ClientHandle
- spawn_host · function · L49-L55 — pub fn spawn_host(
- spawn_controller · function · L57-L69 — pub fn spawn_controller(
- spawn_lan_controller · function · L71-L79 — pub fn spawn_lan_controller(target_device_id: String, controller_name: String) -> ClientHandle
- spawn_client · function · L81-L118 — fn spawn_client(server_url: String, role: ClientRole) -> ClientHandle
- client_loop · function · L120-L343 — async fn client_loop(
- send_text · function · L345-L353 — async fn send_text<S>(socket: &mut S, message: ClientMessage) -> Result<()>
- websocket_url · function · L355-L367 — fn websocket_url(server_url: &str) -> String
- tests · module · L370-L569 — mod tests
- wait · function · L377-L393 — async fn wait(client: &ClientHandle, predicate: impl Fn(&NetEvent) -> bool) -> NetEvent
- id_lookup_approval_presence_and_direct_encrypted_session_work_together · function · L396-L405 — async fn id_lookup_approval_presence_and_direct_encrypted_session_work_together()
- deployed_coordination_service_supports_a_full_session · function · L411-L414 — async fn deployed_coordination_service_supports_a_full_session()
- full_session · function · L416-L568 — async fn full_session(url: String)
