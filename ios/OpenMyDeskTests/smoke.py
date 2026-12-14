#!/usr/bin/env python3
"""Local HTTPS contract smoke test; no desktop app or iOS simulator required."""
import hashlib, http.server, pathlib, ssl, subprocess, tempfile, threading
from urllib.parse import urlencode, quote

class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        if self.path != '/info' or self.headers.get('Authorization') != 'Bearer test-token':
            self.send_error(401); return
        body = b'{"name":"Test Mac","protocol":1,"max_file_bytes":100000,"max_total_bytes":100000,"max_files":5}'
        self.send_response(200); self.end_headers(); self.wfile.write(body)
    def do_POST(self):
        body = self.rfile.read(int(self.headers['Content-Length']))
        if self.path != '/upload' or self.headers.get('Authorization') != 'Bearer test-token' or b'filename="sample.txt"' not in body or b'Open-MyDesk smoke test' not in body:
            self.send_error(400); return
        self.send_response(200); self.end_headers(); self.wfile.write(b'1')
    def log_message(self, *args): pass

root = pathlib.Path(__file__).resolve().parents[1]
with tempfile.TemporaryDirectory() as tmp:
    d = pathlib.Path(tmp); cert = d/'cert.pem'; key = d/'key.pem'
    subprocess.run(['openssl','req','-x509','-newkey','rsa:2048','-nodes','-keyout',str(key),'-out',str(cert),'-days','1','-subj','/CN=open-mydesk.invalid'], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    der = ssl.PEM_cert_to_DER_cert(cert.read_text()); fp = hashlib.sha256(der).hexdigest()
    server = http.server.HTTPServer(('127.0.0.1', 0), Handler)
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); context.load_cert_chain(cert, key); server.socket = context.wrap_socket(server.socket, server_side=True)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    sample = d/'sample.txt'; sample.write_text('Open-MyDesk smoke test')
    uri = 'openmydesk://transfer?' + urlencode({'v':'1','mode':'lan','host':'127.0.0.1','port':server.server_port,'token':'test-token','fp':'sha256:'+fp,'name':'Test Mac'}, quote_via=quote)
    exe = d/'smoke'
    subprocess.run(['swiftc',str(root/'OpenMyDesk/DeviceID.swift'),str(root/'OpenMyDesk/Transfer.swift'),str(root/'OpenMyDeskTests/TransferSmoke.swift'),'-o',str(exe)], check=True)
    subprocess.run([str(exe),uri,str(sample)], check=True)
    server.shutdown()
