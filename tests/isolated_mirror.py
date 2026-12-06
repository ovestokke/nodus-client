"""Small HTTPS peer for testing client failure boundaries, not a canonical server."""
import json
import socket
import ssl
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit


root = Path(sys.argv[1])


class Handler(BaseHTTPRequestHandler):
    first_pair = None
    bearer = None
    caps_calls = 0
    reads = 0

    def log_message(self, *_):
        pass

    def reply(self, body, status=200):
        encoded = json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(encoded)))
        self.end_headers()
        self.wfile.write(encoded)

    def do_POST(self):
        if (self.path != "/auth/pairings/redeem" or self.headers.get("Authorization")
                or self.headers.get("Cookie")):
            return self.reply({}, 400)
        body = self.rfile.read(int(self.headers["content-length"]))
        previous = Handler.first_pair
        if previous is None:
            Handler.first_pair = body
            self.connection.shutdown(socket.SHUT_RDWR)
            self.close_connection = True
            return
        if body != previous:
            return self.reply({}, 409)
        request = json.loads(body)
        if set(request) != {"code", "deviceId", "requestId", "credentialSecret"}:
            return self.reply({}, 400)
        credential = "synthetic-token." + request["credentialSecret"]
        Handler.bearer = "Bearer " + credential
        self.reply({"credential": credential, "tokenId": "synthetic-token"})

    def do_GET(self):
        if Handler.bearer is None or self.headers.get("Authorization") != Handler.bearer:
            return self.reply({}, 401)
        url = urlsplit(self.path)
        if url.path == "/api/v2/capabilities":
            Handler.caps_calls += 1
            realm = "first_realm" if Handler.caps_calls <= 2 else "replacement_realm"
            return self.reply({"contractVersion": "2.0", "realmId": realm,
                               "limits": {"feedPageMaximum": 1}})
        if url.path != "/api/v2/changes":
            return self.reply({}, 400)
        query = parse_qs(url.query)
        Handler.reads += 1
        if Handler.reads == 1 and query == {"after": ["0"], "limit": ["1"]}:
            return self.page("2", True, "first", "\ufeffÅlesund\r\nSynthetic source\rTail  ")
        if Handler.reads == 2 and query == {"after": ["2"], "until": ["9"], "limit": ["1"]}:
            return self.page("9", False, "second", "Offline lookup works.\n", "7")
        return self.reply({}, 400)

    def page(self, cursor, more, key, source, revision="2"):
        self.reply({"cursor": cursor, "until": "9", "hasMore": more, "events": [{
            "revision": revision, "resourceType": "note", "resource": {
                "id": key, "revision": revision, "title": "Synthetic " + key,
                "kind": "text", "state": "live", "text": source, "markdownEnabled": True,
                "items": [], "attachments": [], "reminders": [],
            },
        }]})


with HTTPServer(("127.0.0.1", 0), Handler) as server:
    ctx = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    ctx.load_cert_chain(root / "leaf.pem", root / "leaf.key")
    server.socket = ctx.wrap_socket(server.socket, server_side=True)
    (root / "origin").write_text(f"https://127.0.0.1:{server.server_port}")
    server.serve_forever()
