"""Synthetic save peer. It does not run Nodus Server or access any existing state."""
import json
import socket
import ssl
import sys
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
from urllib.parse import parse_qs, urlsplit

root = Path(sys.argv[1])
body = "\ufeffÅlesund\r\nSketch\rTail\t  "
note_path = "/api/v2/notes/existing"
conflict_path = "/api/v2/conflicts/save_conflict"


def note(revision, title, text):
    return {"id": "existing", "revision": str(revision), "title": title, "text": text,
            "kind": "text", "state": "live", "markdownEnabled": True, "items": [],
            "attachments": [{"id": "available-file", "blobId": "synthetic",
                             "kind": "generic", "fileName": "example", "description": "",
                             "position": 0, "deleted": False}]}


class Peer(BaseHTTPRequestHandler):
    patches = 0
    accepted = 0
    current = note(2, "Initial", "Initial source")
    first = None
    conflict = None
    evidence_reads = 0
    ids = set()
    child = None
    recent_reads = 0
    resolutions = 0
    held_resolution = None
    committed_resolution = None

    def count_reads(self):
        Peer.recent_reads += 1
        (root / "resolution-reads").write_text(str(Peer.recent_reads))

    def log_message(self, *_):
        pass

    def reply(self, value, status=200, retry_after=None):
        payload = json.dumps(value, separators=(",", ":")).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(payload)))
        if retry_after is not None:
            self.send_header("Retry-After", str(retry_after))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        if self.headers.get("Authorization") not in {
            "Bearer original.synthetic-only", "Bearer replacement.synthetic-only",
        }:
            return self.reply({}, 401)
        if Peer.child:
            self.count_reads()
        url = urlsplit(self.path)
        if url.path == "/api/v2/capabilities":
            realm = "replacement_realm" if (root / "replacement-realm").exists() else "first_realm"
            return self.reply({"contractVersion": "2.0", "realmId": realm,
                               "limits": {"feedPageMaximum": 5, "mutationBytes": "1048576"}})
        if url.path == "/api/v2/changes":
            revision = Peer.current["revision"]
            if parse_qs(url.query)["after"] not in [["0"], ["2"]] or revision not in ["2", "3"]:
                return self.reply({}, 400)
            return self.reply({"cursor": revision, "until": revision, "hasMore": False,
                               "events": [{"revision": revision, "resourceType": "note",
                                           "resource": Peer.current}]})
        if self.path == conflict_path and Peer.conflict:
            Peer.evidence_reads += 1
            if Peer.evidence_reads == 1:
                return self.reply({"error": "synthetic interruption"}, 503)
            return self.reply(Peer.conflict)
        if self.path == "/api/v2/conflicts/child" and Peer.child:
            return self.reply(Peer.child)
        if self.path == note_path:
            if Peer.child and not (root / "note-rate-limited").exists():
                (root / "note-rate-limited").touch()
                return self.reply({}, 429, retry_after=1)
            return self.reply(Peer.current)
        return self.reply({}, 404)

    def do_POST(self):
        Peer.resolutions += 1
        (root / "resolutions").write_text(str(Peer.resolutions))
        if self.path != conflict_path + "/apply" or self.headers.get("Authorization") != "Bearer original.synthetic-only":
            return self.reply({}, 400)
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        apply = json.loads(raw)
        expected = apply.get("expectedRevision")
        if not Peer.child and expected == "7":
            Peer.current = note(8, "Latest server title", "Latest server body")
            operation = Peer.conflict["operation"].copy()
            operation["input"] = operation["input"] | apply
            operation["submittedBody"] = raw.decode()
            Peer.child = {"id":"child", "parent":"save_conflict", "state":"pending", "reason":"revision_conflict", "operation":operation, "snapshot":Peer.current}
            return self.reply({"error":"conflict", "code":"durable_conflict", "conflictId":"child", "revision":"9"}, 409)
        if Peer.child and expected == "8":
            if Peer.held_resolution is None:
                Peer.held_resolution = raw
                return self.reply({}, 429, retry_after=1)
            if raw != Peer.held_resolution:
                return self.reply({"error":"not exact", "code":"idempotency_key_reuse"}, 409)
            if Peer.committed_resolution is None:
                Peer.committed_resolution = raw
                Peer.current = note(10, "", "Local proposal\r\n")
                (root / "resolution-committed").write_text("10")
            return self.receipt("10")
        return self.reply({}, 400)

    def do_PATCH(self):
        Peer.patches += 1
        (root / "patch-count").write_text(str(Peer.patches))
        if (self.headers.get("Authorization") != "Bearer original.synthetic-only"
                or self.headers.get("Content-Type") != "application/json" or self.path != note_path):
            return self.reply({}, 400)
        raw = self.rfile.read(int(self.headers["Content-Length"]))
        patch = json.loads(raw)
        if Peer.patches == 2:  # Exact replay, no second application.
            if raw != Peer.first:
                return self.reply({"error": "request key reuse", "code": "idempotency_key_reuse"}, 409)
            return self.receipt("3")
        device = patch.pop("deviceId", "")
        key = patch.pop("requestId", "")
        if not device or not key or key in Peer.ids:
            return self.reply({}, 400)
        Peer.ids.add(key)
        if Peer.patches == 1 and patch == {"expectedRevision": "2", "text": body}:
            Peer.first = raw
            self.accept(note(3, "Initial", body))
            # Commit happened, but no status or body reaches the client.
            self.connection.shutdown(socket.SHUT_RDWR)
            self.close_connection = True
        elif device != json.loads(Peer.first or b"{}").get("deviceId"):
            self.reply({}, 400)
        elif Peer.patches == 3 and patch == {"expectedRevision": "3", "title": "Typed later"}:
            self.accept(note(4, "Typed later", body))
            self.receipt("4")
        elif Peer.patches == 4 and patch == {"expectedRevision": "4", "title": "", "text": "Local proposal\r\n"}:
            concurrent = note(5, "Remote title", "Remote edited")
            Peer.conflict = {"id": "save_conflict", "state": "pending", "parent": "",
                             "reason": "revision_conflict", "snapshot": concurrent, "operation": {
                                 "apiVersion": "v2", "method": "PATCH", "path": self.path,
                                 "input": json.loads(raw), "submittedBody": raw.decode(),
                             }}
            Peer.current = note(7, "Remote title", "Remote edited again")
            self.reply({"error": "conflict", "code": "durable_conflict", "conflictId": "save_conflict",
                        "revision": "6"}, 409)
        else:
            self.reply({}, 400)

    def accept(self, current):
        Peer.current = current
        Peer.accepted += 1
        (root / "accepted").write_text(str(Peer.accepted))

    def receipt(self, revision):
        self.reply({"resourceType": "note", "resourceId": "existing", "revision": revision})


with HTTPServer(("127.0.0.1", 0), Peer) as server:
    tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    tls.load_cert_chain(root / "leaf.pem", root / "leaf.key")
    server.socket = tls.wrap_socket(server.socket, server_side=True)
    (root / "origin").write_text(f"https://127.0.0.1:{server.server_port}")
    server.serve_forever()
