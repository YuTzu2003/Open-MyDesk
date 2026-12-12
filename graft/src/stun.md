# src/stun.rs

- COOKIE · constant · L11-L11 — const COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];
- discover · function · L16-L60 — pub async fn discover(socket: &UdpSocket, servers: &[SocketAddr]) -> Vec<SocketAddr>
- parse_response · function · L62-L116 — fn parse_response(bytes: &[u8], transaction: &[u8; 12]) -> Result<SocketAddr>
- tests · module · L119-L158 — mod tests
- discovery_uses_same_socket_and_ignores_silent_servers · function · L123-L147 — async fn discovery_uses_same_socket_and_ignores_silent_servers()
- rejects_truncated_and_wrong_transaction · function · L150-L157 — fn rejects_truncated_and_wrong_transaction()
