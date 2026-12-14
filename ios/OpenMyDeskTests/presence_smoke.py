#!/usr/bin/env python3
import base64, hashlib, json, pathlib, socket, subprocess, tempfile, threading
listener=socket.socket(); listener.bind(('127.0.0.1',0)); listener.listen(1)
port=listener.getsockname()[1]; errors=[]
def exact(c,n):
    result=b''
    while len(result)<n:
        chunk=c.recv(n-len(result))
        if not chunk: raise EOFError('socket closed')
        result+=chunk
    return result
def serve():
    try:
        c,_=listener.accept()
        with c:
            c.settimeout(10); request=b''
            while b'\r\n\r\n' not in request: request+=exact(c,1)
            assert request.startswith(b'GET /secret-key/ws ')
            headers=dict(line.split(b':',1) for line in request.split(b'\r\n')[1:] if b':' in line)
            key=next(v.strip() for k,v in headers.items() if k.lower()==b'sec-websocket-key')
            accept=base64.b64encode(hashlib.sha1(key+b'258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest())
            c.sendall(b'HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: '+accept+b'\r\n\r\n')
            for _ in range(2):
                head=exact(c,2); length=head[1]&127
                if length==126: length=int.from_bytes(exact(c,2),'big')
                mask=exact(c,4); raw=exact(c,length)
                msg=json.loads(bytes(b^mask[i%4] for i,b in enumerate(raw)))
                assert msg['type']=='status_request'
                device=msg['data']['device_id']
                body=json.dumps({'type':'device_status','data':{'device_id':device,'online':True,'busy':device.startswith('D'),'last_seen_utc':None}},separators=(',',':')).encode()
                c.sendall(bytes([0x81,len(body)])+body)
    except Exception as error: errors.append(error)
    finally: listener.close()
thread=threading.Thread(target=serve,daemon=True); thread.start()
root=pathlib.Path(__file__).resolve().parents[1]
with tempfile.TemporaryDirectory() as temp:
    exe=pathlib.Path(temp)/'presence'
    subprocess.run(['swiftc',str(root/'OpenMyDesk/Signaling.swift'),str(root/'OpenMyDesk/PresenceModel.swift'),str(root/'OpenMyDeskTests/PresenceSmoke.swift'),'-o',str(exe)],check=True)
    subprocess.run([str(exe),f'ws://127.0.0.1:{port}'],check=True,timeout=25)
thread.join(3)
if errors: raise errors[0]
