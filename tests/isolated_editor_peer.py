"""Test-only loopback peer for one guarded LF edit. No real Nodus Server."""
import json
import socket
import ssl
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path

root = Path(sys.argv[1])
reviewed = "\ufeffaOLDz\n\tÅlesund 🧭  \nLast line  "
path = "/api/v2/notes/lf-note"
web_preflight = (root / "web-preflight").exists()
prefix = "Native offline edit — Ålesund\n\tField notes  \n\n" if web_preflight else "First native LF edit\n"


def event(note_id, revision, title, text):
    return {"revision": revision, "resourceType": "note", "resource": {
        "id": note_id, "revision": revision, "kind": "text", "state": "live",
        "title": title, "text": text, "items": [], "markdownEnabled": True,
    }}


class Peer(BaseHTTPRequestHandler):
    bearer = None
    pair_device = None
    frozen = None
    attempts = 0
    calls = 0

    def log_message(self, *_):
        pass

    def reply(self, value, status=200):
        payload = json.dumps(value).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def online(self):
        Peer.calls += 1
        (root / "http-count").write_text(str(Peer.calls))
        if not (root / "peer-offline").exists():
            return True
        (root / "offline-hit").touch()
        self.connection.shutdown(socket.SHUT_RDWR)
        self.close_connection = True
        return False

    def do_POST(self):
        if not self.online():
            return
        if self.path != "/auth/pairings/redeem" or self.headers.get("Authorization") or Peer.bearer:
            return self.reply({}, 400)
        data = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if data["code"] != "ABCDE-FGHJK" or not data["deviceId"] or not data["requestId"]:
            return self.reply({}, 401)
        credential = "isolated-editor." + data["credentialSecret"]
        Peer.bearer = "Bearer " + credential
        Peer.pair_device = data["deviceId"]
        self.reply({"credential": credential, "tokenId": "isolated-editor"})

    def authenticated(self):
        return Peer.bearer and self.headers.get("Authorization") == Peer.bearer

    def do_GET(self):
        if not self.online():
            return
        if not self.authenticated():
            return self.reply({}, 401)
        if self.path == "/api/v2/capabilities":
            realm = "replacement_realm" if (root / "other-realm").exists() else "editor_fixture"
            return self.reply({"contractVersion": "2.0", "realmId": realm, "limits": {"feedPageMaximum": 5}})
        if self.path == "/api/v2/changes?after=0&limit=5":
            return self.reply({"cursor": "2", "until": "2", "hasMore": False, "events": [
                event("cr-note", "1", "Read-only control", "Mixed\r\nline\rending"),
                event("lf-note", "2", "Synthetic LF journal note", reviewed),
            ]})
        return self.reply({}, 404)

    def do_PATCH(self):
        if not self.online():
            return
        Peer.attempts += 1
        (root / "attempts").write_text(str(Peer.attempts))
        if self.path != path or self.headers.get("Content-Type") != "application/json" or not self.authenticated():
            return self.reply({}, 400)
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        if Peer.frozen is None:
            data = json.loads(raw)
            identity = (data.pop("deviceId", None), data.pop("requestId", None))
            if identity[0] != Peer.pair_device or not identity[1] or data != {"expectedRevision": "2", "text": prefix + reviewed}:
                return self.reply({}, 400)
            Peer.frozen = raw
            (root / "peer-source").write_bytes(data["text"].encode())
            (root / "mutations").write_text("1")
            (root / "revision").write_text("3")
        elif raw != Peer.frozen:
            return self.reply({"code": "idempotency_key_reuse", "error": "not exact"}, 409)
        self.reply({"resourceType": "note", "resourceId": "lf-note", "revision": "3"})


with HTTPServer(("127.0.0.1", 0), Peer) as server:
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(root / "leaf.pem", root / "leaf.key")
    server.socket = tls.wrap_socket(server.socket, server_side=True)
    (root / "origin").write_text(f"https://127.0.0.1:{server.server_port}")
    server.serve_forever()
