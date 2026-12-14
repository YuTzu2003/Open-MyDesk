#!/usr/bin/env python3
"""Exercise the actual Swift server check against a keyed local WebSocket."""
import base64, hashlib, pathlib, socket, subprocess, tempfile, threading

listener = socket.socket()
listener.bind(('127.0.0.1', 0))
listener.listen(1)
port = listener.getsockname()[1]
errors = []
def serve():
    try:
        conn, _ = listener.accept()
        with conn:
            conn.settimeout(10)
            data = b''
            while b'\r\n\r\n' not in data:
                data += conn.recv(4096)
            head, remainder = data.split(b'\r\n\r\n', 1)
            assert head.split(b'\r\n', 1)[0].startswith(b'GET /secret-key/ws '), 'wrong request path'
            headers = dict(line.split(b':', 1) for line in head.split(b'\r\n')[1:] if b':' in line)
            key = next(v.strip() for k, v in headers.items() if k.lower() == b'sec-websocket-key')
            accept = base64.b64encode(hashlib.sha1(key + b'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest())
            conn.sendall(b'HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: ' + accept + b'\r\n\r\n')
            frame = remainder or conn.recv(4096)
            assert frame and frame[0] & 0x0f == 1, 'expected JSON ping'
            payload = b'{"type":"pong"}'
            conn.sendall(bytes([0x81, len(payload)]) + payload)
    except Exception as e:
        errors.append(e)
    finally:
        listener.close()

thread = threading.Thread(target=serve, daemon=True)
thread.start()
root = pathlib.Path(__file__).resolve().parents[1]
with tempfile.TemporaryDirectory() as tmp:
    exe = pathlib.Path(tmp) / 'signaling-smoke'
    subprocess.run(['swiftc', str(root/'OpenMyDesk/Signaling.swift'), str(root/'OpenMyDeskTests/SignalingSmoke.swift'), '-o', str(exe)], check=True)
    subprocess.run([str(exe), f'ws://127.0.0.1:{port}'], check=True, timeout=25)
thread.join(timeout=5)
if errors:
    raise errors[0]
