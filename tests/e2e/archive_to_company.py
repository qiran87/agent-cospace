"""Run against a fresh, disposable development server and PostgreSQL database."""

import json
import http.server
import sqlite3
import shutil
import socket
import subprocess
import sys
import threading
import urllib.error
import urllib.request
import urllib.parse
from pathlib import Path

base = sys.argv[1].rstrip("/")
admin_password_file = Path(sys.argv[2])
client = Path(sys.argv[3])
fixture = Path(sys.argv[4])
work = Path(sys.argv[5])
attachment_policy = len(sys.argv) > 6 and sys.argv[6] == "attachment_policy"
api = base + "/api/v1"
work.mkdir(mode=0o700, parents=True, exist_ok=True)


def request(method, path, body=None, token=None, expected=200):
    headers = {}
    if token:
        headers["Authorization"] = "Bearer " + token
    if body is not None:
        headers["Content-Type"] = "application/json"
        body = json.dumps(body).encode()
    req = urllib.request.Request(api + path, data=body, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=15) as res:
            status, data = res.status, res.read()
    except urllib.error.HTTPError as err:
        status, data = err.code, err.read()
    assert status == expected, (method, path, status, data[:200])
    return json.loads(data) if data else None


def login(username, password, device_id=None):
    return request("POST", "/auth/login", {
        "username": username, "password": password, "device_id": device_id
    })["access_token"]


def setup(username, initial_password):
    first = login(username, initial_password)
    password = "Test-password-2026-" + username
    request("POST", "/auth/change-password", {
        "current_password": initial_password, "new_password": password
    }, first, 204)
    temporary = login(username, password)
    device = request("POST", "/devices", {"label": "test-" + username}, temporary)["device_id"]
    return login(username, password, device)


def token_file(name, token):
    path = work / (name + ".token")
    path.write_text(token)
    path.chmod(0o600)
    return path


admin = setup("admin", admin_password_file.read_text().strip())
project = request("POST", "/projects", {"name": "Archive to company"}, admin, 201)["id"]
reader = request("POST", "/admin/users", {"username": "reader"}, admin, 201)
outsider = request("POST", "/admin/users", {"username": "outsider"}, admin, 201)
reader_token = setup("reader", reader["initial_password"])
outsider_token = setup("outsider", outsider["initial_password"])
admin_file = token_file("admin", admin)
reader_file = token_file("reader", reader_token)
outsider_file = token_file("outsider", outsider_token)

source_root = work / "source"
source = source_root / "sessions/2026/08/08" / fixture.name
source.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
shutil.copyfile(fixture, source)
data = work / "data"
subprocess.check_output([client, "source-enable", data, "codex", source_root], text=True)
scan = subprocess.check_output([client, "scan-once", data], text=True)
assert "created=1" in scan and "failed_sessions=0" in scan
import_result = subprocess.check_output([
    client, "import", data, "codex", source_root, source
], text=True).strip().split()
source_key, revision_id = import_result[:2]
source.unlink()
local = json.loads(subprocess.check_output([client, "show", data, source_key], text=True))
publication_id = subprocess.check_output([
    client, "push-dev", data, source_key, base, admin_file, project
], text=True).strip()
assert publication_id
assert subprocess.check_output([
    client, "push-dev", data, source_key, base, admin_file, project
], text=True).strip() == publication_id

# Drop the HTTP response after PostgreSQL has committed a later revision.
# The next client process must retry the persisted event and receive its
# original receipt rather than create a duplicate effect.
source.write_bytes(fixture.read_bytes() + b'{"type":"unknown","payload":{}}\n')
scan = subprocess.check_output([client, "scan-once", data], text=True)
assert "created=1" in scan and "failed_sessions=0" in scan
second_import = subprocess.check_output([
    client, "import", data, "codex", source_root, source
], text=True).strip().split()
assert second_import[0] == source_key and second_import[1] != revision_id
source.unlink()

class DropCommitResponse(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass
    def do_GET(self):
        self.forward()
    def do_POST(self):
        self.forward()
    def do_PUT(self):
        self.forward()
    def forward(self):
        length = int(self.headers.get("Content-Length", "0"))
        body = self.rfile.read(length) if length else None
        headers = {key: value for key, value in self.headers.items()
                   if key.lower() in ("authorization", "content-type")}
        upstream = urllib.request.Request(base + self.path, data=body,
                                          headers=headers, method=self.command)
        try:
            with urllib.request.urlopen(upstream, timeout=15) as result:
                status, payload = result.status, result.read()
        except urllib.error.HTTPError as error:
            status, payload = error.code, error.read()
        if self.path == "/api/v1/publications/commit" and self.server.drop_once:
            self.server.drop_once = False
            self.connection.shutdown(socket.SHUT_RDWR)
            self.close_connection = True
            return
        self.send_response(status)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

proxy = http.server.ThreadingHTTPServer(("127.0.0.1", 0), DropCommitResponse)
proxy.drop_once = True
thread = threading.Thread(target=proxy.serve_forever, daemon=True)
thread.start()
proxy_base = "http://127.0.0.1:" + str(proxy.server_address[1])
lost = subprocess.run([
    client, "push-dev", data, source_key, proxy_base, admin_file, project
], text=True, capture_output=True)
assert lost.returncode != 0 and not proxy.drop_once
assert subprocess.check_output([
    client, "push-dev", data, source_key, proxy_base, admin_file, project
], text=True).strip() == publication_id
proxy.shutdown()
proxy.server_close()
thread.join(timeout=5)
assert request("GET", f"/publications/{publication_id}", token=admin)["manifest"]["source_revision_id"] == second_import[1]

request("GET", f"/publications/{publication_id}", token=outsider_token, expected=404)
request("GET", f"/projects/{project}/publications", token=outsider_token, expected=403)
request("POST", f"/projects/{project}/members", {
    "username": "reader", "role": "viewer"
}, admin, 201)

detail = request("GET", f"/publications/{publication_id}", token=reader_token)
assert detail["manifest"]["source_revision_id"] == second_import[1]
assert detail["manifest"]["raw"]["chunks"]
assert detail["manifest"]["parsed"]["chunks"]
local = json.loads(subprocess.check_output([client, "show", data, source_key], text=True))
remote = json.loads(subprocess.check_output([
    client, "fetch-dev", base, reader_file, publication_id
], text=True))
if attachment_policy:
    local_images = sum(len(row.get("images", [])) for row in local.get("mainline", []))
    remote_images = sum(len(row.get("images", [])) for row in remote.get("mainline", []))
    assert local_images > 0 and remote_images == 0
    assert remote["attachment_diagnostics"]["policy_excluded"] == local_images
    expected_raw = fixture.read_bytes() + b'{"type":"unknown","payload":{}}\n'
    assert detail["manifest"]["raw"]["sha256"] == __import__("hashlib").sha256(expected_raw).hexdigest()
else:
    assert remote == local, "company readback differs from archived transcript"
search_path = "/search?" + urllib.parse.urlencode({"project_id": project, "q": "primary"})
assert any(hit["publication_id"] == publication_id for hit in request("GET", search_path, token=reader_token))
assert request("GET", search_path, token=outsider_token) == []
denied = subprocess.run([
    client, "fetch-dev", base, outsider_file, publication_id
], text=True, capture_output=True)
assert denied.returncode != 0

# A later revision must reuse the original binding. Pausing that binding must
# block fresh uploads instead of letting the client create a new one.
with sqlite3.connect(data / "state.sqlite") as ledger:
    bindings = ledger.execute(
        "SELECT DISTINCT binding_id,binding_generation FROM company_push_jobs "
        "WHERE source_key=? AND binding_id IS NOT NULL", (source_key,)
    ).fetchall()
assert len(bindings) == 1 and bindings[0][1] == 1, bindings
binding_id = bindings[0][0]
request("POST", f"/bindings/{binding_id}/transition", {
    "operation_id": "d85faf2e-b06a-41c5-97a1-3b27594448f0",
    "expected_generation": 1,
    "target_state": "paused",
}, admin)
source.write_bytes(fixture.read_bytes() + b'{"type":"unknown","payload":{}}\n'
                   + b'{"type":"unknown","payload":{"next":true}}\n')
scan = subprocess.check_output([client, "scan-once", data], text=True)
assert "created=1" in scan and "failed_sessions=0" in scan
source.unlink()
blocked_push = subprocess.run([
    client, "push-dev", data, source_key, base, admin_file, project
], text=True, capture_output=True)
assert blocked_push.returncode != 0
assert request("GET", f"/publications/{publication_id}", token=reader_token)["manifest"]["source_revision_id"] == second_import[1]

request("POST", f"/publications/{publication_id}/withdraw", {
    "operation_id": "e6f290de-521c-4057-8a16-25b32ddf5032"
}, admin, 204)
request("GET", f"/publications/{publication_id}", token=reader_token, expected=404)
assert request("GET", search_path, token=reader_token) == []
denied_after_withdraw = subprocess.run([
    client, "fetch-dev", base, reader_file, publication_id
], text=True, capture_output=True)
assert denied_after_withdraw.returncode != 0
retry_after_withdraw = subprocess.run([
    client, "push-dev", data, source_key, base, admin_file, project
], text=True, capture_output=True)
assert retry_after_withdraw.returncode != 0
admin_file.unlink()
reader_file.unlink()
outsider_file.unlink()
print("ARCHIVE_TO_COMPANY_E2E_PASSED")
