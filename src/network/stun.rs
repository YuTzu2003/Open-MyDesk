//! STUN binding discovery (RFC 8489). The caller retains the same UDP socket
//! for subsequent connectivity checks so the observed NAT mapping is useful.
use anyhow::{Result, anyhow, bail};
use std::{
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr},
    time::Duration,
};
use tokio::{net::UdpSocket, time::Instant};
use uuid::Uuid;

const COOKIE: [u8; 4] = [0x21, 0x12, 0xa4, 0x42];

/// Asks every server for this socket's public address. One answer is enough to
/// continue; differing answers reveal a NAT that maps each destination
/// separately. Requests are repeated because UDP may drop any of them.
pub async fn discover(socket: &UdpSocket, servers: &[SocketAddr]) -> Vec<SocketAddr> {
    let mut pending: Vec<(SocketAddr, [u8; 12])> = servers
        .iter()
        .map(|server| {
            let mut transaction = [0u8; 12];
            transaction.copy_from_slice(&Uuid::new_v4().as_bytes()[..12]);
            (*server, transaction)
        })
        .collect();
    let mut found = Vec::new();
    let mut deadline = Instant::now() + Duration::from_secs(3);
    let mut resend = tokio::time::interval(Duration::from_millis(500));
    let mut buf = [0u8; 2048];
    while !pending.is_empty() {
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => break,
            _ = resend.tick() => {
                for (server, transaction) in &pending {
                    let mut request = [0u8; 20];
                    request[..2].copy_from_slice(&0x0001u16.to_be_bytes());
                    request[4..8].copy_from_slice(&COOKIE);
                    request[8..].copy_from_slice(transaction);
                    let _ = socket.send_to(&request, server).await;
                }
            }
            received = socket.recv_from(&mut buf) => {
                // Windows reports an earlier ICMP "port unreachable" here.
                let Ok((len, source)) = received else { continue };
                let Some(index) = pending.iter().position(|(server, _)| *server == source) else {
                    continue;
                };
                if let Ok(address) = parse_response(&buf[..len], &pending[index].1) {
                    pending.remove(index);
                    if found.is_empty() {
                        deadline = deadline.min(Instant::now() + Duration::from_millis(700));
                    }
                    if !found.contains(&address) {
                        found.push(address);
                    }
                }
            }
        }
    }
    found
}

fn parse_response(bytes: &[u8], transaction: &[u8; 12]) -> Result<SocketAddr> {
    if bytes.len() < 20
        || bytes[..2] != [1, 1]
        || bytes[4..8] != COOKIE
        || &bytes[8..20] != transaction
    {
        bail!("not a matching STUN binding response");
    }
    let size = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
    if size % 4 != 0 || size > bytes.len() - 20 {
        bail!("invalid STUN message length");
    }
    let end = 20 + size;
    let mut pos = 20;
    while pos + 4 <= end {
        let kind = u16::from_be_bytes([bytes[pos], bytes[pos + 1]]);
        let length = u16::from_be_bytes([bytes[pos + 2], bytes[pos + 3]]) as usize;
        pos += 4;
        if length > end - pos {
            bail!("invalid STUN attribute length");
        }
        if kind == 0x0020 {
            let value = &bytes[pos..pos + length];
            if value.len() < 4 {
                bail!("invalid XOR-MAPPED-ADDRESS");
            }
            let port = u16::from_be_bytes([value[2], value[3]])
                ^ u16::from_be_bytes([COOKIE[0], COOKIE[1]]);
            let ip = match value[1] {
                1 if value.len() == 8 => IpAddr::V4(Ipv4Addr::new(
                    value[4] ^ COOKIE[0],
                    value[5] ^ COOKIE[1],
                    value[6] ^ COOKIE[2],
                    value[7] ^ COOKIE[3],
                )),
                2 if value.len() == 20 => {
                    let mut mask = [0u8; 16];
                    mask[..4].copy_from_slice(&COOKIE);
                    mask[4..].copy_from_slice(transaction);
                    let mut addr = [0u8; 16];
                    for i in 0..16 {
                        addr[i] = value[i + 4] ^ mask[i];
                    }
                    IpAddr::V6(Ipv6Addr::from(addr))
                }
                _ => bail!("unsupported STUN address family"),
            };
            return Ok(SocketAddr::new(ip, port));
        }
        pos = pos
            .checked_add((length + 3) & !3)
            .ok_or_else(|| anyhow!("STUN attribute overflow"))?;
    }
    Err(anyhow!("STUN response has no XOR-MAPPED-ADDRESS"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn discovery_uses_same_socket_and_ignores_silent_servers() {
        let server = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let server_addr = server.local_addr().unwrap();
        let client = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let expected = client.local_addr().unwrap();
        let responder = tokio::spawn(async move {
            let mut packet = [0u8; 512];
            let (size, peer) = server.recv_from(&mut packet).await.unwrap();
            assert_eq!(size, 20);
            let mut response = Vec::from(&packet[..20]);
            response[..2].copy_from_slice(&0x0101u16.to_be_bytes());
            response[2..4].copy_from_slice(&12u16.to_be_bytes());
            response.extend_from_slice(&[0, 0x20, 0, 8, 0, 1]);
            response.extend_from_slice(&(peer.port() ^ 0x2112).to_be_bytes());
            let IpAddr::V4(ip) = peer.ip() else {
                panic!("expected IPv4")
            };
            response.extend(ip.octets().iter().zip(COOKIE).map(|(a, b)| a ^ b));
            server.send_to(&response, peer).await.unwrap();
        });
        let silent = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let servers = [silent.local_addr().unwrap(), server_addr];
        assert_eq!(discover(&client, &servers).await, vec![expected]);
        responder.await.unwrap();
    }

    #[test]
    fn rejects_truncated_and_wrong_transaction() {
        let mut msg = [0u8; 20];
        msg[..2].copy_from_slice(&[1, 1]);
        msg[4..8].copy_from_slice(&COOKIE);
        assert!(parse_response(&msg, &[1; 12]).is_err());
        msg[2..4].copy_from_slice(&12u16.to_be_bytes());
        assert!(parse_response(&msg, &[0; 12]).is_err());
    }
}
