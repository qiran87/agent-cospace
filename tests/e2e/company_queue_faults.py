"""Fault-inject the real local upload queue against disposable PostgreSQL."""

import hashlib
import http.server
import json
import os
import socket
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.request
from pathlib import Path

base = sys.argv[1].rstrip("/")
password_file = Path(sys.argv[2])
client = Path(sys.argv[3])
data = Path(sys.argv[4])
fixture = Path(sys.argv[5])
data.mkdir(mode=0o700, parents=True, exist_ok=True)


def direct(method, path, body=None, token=""):
    request = urllib.request.Request(
        base + "/api/v1" + path,
        data=json.dumps(body).encode() if body is not None else None,
        headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"},
        method=method,
    )
    with urllib.request.urlopen(request, timeout=15) as response:
        payload = response.read()
        return json.loads(payload) if payload else None


class FaultProxy(http.server.BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def do_GET(self):
        self.forward()

    def do_POST(self):
        self.forward()

    def do_PUT(self):
        self.forward()

    def forward(self):
        with self.server.fault_lock:
            offline = self.server.offline
        if offline:
            status, payload = 503, b'{"code":"test_offline"}'
        else:
            length = int(self.headers.get("Content-Length", "0"))
            body = self.rfile.read(length) if length else None
            headers = {name: value for name, value in self.headers.items()
                       if name.lower() in ("authorization", "content-type")}
            upstream = urllib.request.Request(base + self.path, data=body,
                                              headers=headers, method=self.command)
            try:
                with urllib.request.urlopen(upstream, timeout=15) as response:
                    status, payload = response.status, response.read()
            except urllib.error.HTTPError as error:
                status, payload = error.code, error.read()
            with self.server.fault_lock:
                if self.command == "PUT" and "/objects/" in self.path \
                        and self.server.fail_next_object and status in (200, 201, 204):
                    self.server.fail_next_object = False
                    self.server.fired_object = True
                    status, payload = 503, b'{"code":"test_object_reply_lost"}'
                elif self.command == "POST" and self.path.endswith("/publications/commit") \
                        and self.server.fail_next_commit and status in (200, 201):
                    self.server.fail_next_commit = False
                    self.server.fired_commit = True
                    status, payload = 503, b'{"code":"test_commit_reply_lost"}'
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


proxy = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FaultProxy)
proxy.fault_lock = threading.Lock()
proxy.offline = False
proxy.fail_next_object = True
proxy.fail_next_commit = False
proxy.fired_object = False
proxy.fired_commit = False
proxy_thread = threading.Thread(target=proxy.serve_forever, daemon=True)
proxy_thread.start()
proxy_base = f"http://127.0.0.1:{proxy.server_address[1]}"
socket_path = data / "run/daemon.sock"
if len(os.fsencode(socket_path)) >= 100:
    digest = hashlib.sha256(os.fsencode(data)).hexdigest()[:16]
    socket_path = Path(f"/tmp/agent-cospace-{os.geteuid()}-{digest}/daemon.sock")


def send(command, **fields):
    with socket.socket(socket.AF_UNIX) as channel:
        channel.settimeout(30)
        channel.connect(str(socket_path))
        channel.sendall(json.dumps({"command": command, **fields}).encode() + b"\n")
        channel.shutdown(socket.SHUT_WR)
        chunks = []
        while part := channel.recv(65536):
            chunks.append(part)
    response = json.loads(b"".join(chunks))
    if not response["ok"]:
        raise RuntimeError(response["error"])
    return response


def ready(service):
    deadline = time.monotonic() + 10
    while True:
        try:
            send("sources")
            return
        except (OSError, RuntimeError):
            assert service.poll() is None and time.monotonic() < deadline
            time.sleep(0.05)


def upload(binding_id):
    rows = [row for row in send("company_status")["company_uploads"]
            if row["binding_id"] == binding_id]
    assert len(rows) == 1, rows
    return rows[0]


def await_confirmed(binding_id, revision_id=None):
    deadline = time.monotonic() + 30
    while True:
        row = upload(binding_id)
        if row["state"] == "confirmed" and (revision_id is None or row["revision_id"] == revision_id):
            return row
        assert time.monotonic() < deadline, row
        time.sleep(0.25)


service = subprocess.Popen([str(client), "serve-local", str(data)],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    ready(service)
    password = "Queue-fault-acceptance-2026"
    status = send("company_login", server_url=proxy_base, username="admin",
                  password=password_file.read_text().strip(),
                  new_password=password)["company_status"]
    token = direct("POST", "/auth/login", {
        "username": "admin", "password": password,
        "device_id": status["device_id"],
    })["access_token"]
    project = direct("POST", "/projects", {"name": "Queue fault acceptance"}, token)
    project_dir = data.parent / "queue-project"
    project_dir.mkdir(mode=0o700)
    source_root = data.parent / "queue-source"
    source = source_root / "sessions/2026/08/08" / fixture.name
    source.parent.mkdir(mode=0o700, parents=True)
    source.write_bytes(fixture.read_bytes().replace(
        b"/Users/tester/Github/wakefx", os.fsencode(project_dir)))
    send("enable", agent="codex", root=str(source_root))
    send("scan")
    preview = send("preview_share", directory=str(project_dir))["share_preview"]
    bindings = send("company_confirm_share", input={
        "project_id": project["id"], "local_directory": str(project_dir),
        "history_mode": "all", "excluded_source_keys": [],
        "preview_snapshot_id": preview["snapshot_id"],
    })["company_bindings"]
    binding_id = bindings[0]["binding_id"]
    first = await_confirmed(binding_id)
    assert proxy.fired_object and first["attempts"] >= 1, first
    publications = direct("GET", f"/projects/{project['id']}/publications", token=token)
    assert len(publications) == 1
    publication_id = publications[0]["id"]

    with proxy.fault_lock:
        proxy.offline = True
    source.write_bytes(source.read_bytes() + b'{"type":"future_event","payload":{"offline":true}}\n')
    send("scan")
    offline_row = upload(binding_id)
    assert offline_row["state"] == "pending"
    try:
        send("company_sync_now")
    except RuntimeError:
        pass
    assert upload(binding_id)["state"] == "pending"
    send("shutdown")
    service.wait(timeout=5)
    service = subprocess.Popen([str(client), "serve-local", str(data)],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    ready(service)
    assert upload(binding_id)["revision_id"] == offline_row["revision_id"]
    assert upload(binding_id)["state"] == "pending"
    with proxy.fault_lock:
        proxy.offline = False
    send("company_sync_now")
    second = await_confirmed(binding_id, offline_row["revision_id"])
    assert second["last_confirmed_revision_id"] == offline_row["revision_id"]
    assert len(direct("GET", f"/projects/{project['id']}/publications", token=token)) == 1

    with proxy.fault_lock:
        proxy.fail_next_commit = True
    source.write_bytes(source.read_bytes() + b'{"type":"future_event","payload":{"reply_lost":true}}\n')
    send("scan")
    final_revision = upload(binding_id)["revision_id"]
    final = await_confirmed(binding_id, final_revision)
    assert proxy.fired_commit and final["attempts"] >= 1, (proxy.fired_commit, final)
    publications = direct("GET", f"/projects/{project['id']}/publications", token=token)
    assert len(publications) == 1 and publications[0]["id"] == publication_id
    detail = direct("GET", f"/publications/{publication_id}", token=token)
    assert detail["manifest"]["source_revision_id"] == final_revision

    with proxy.fault_lock:
        proxy.offline = True
    send("company_binding_state", binding_id=binding_id, target_state="paused")
    assert next(item for item in send("company_status")["company_bindings"]
                if item["binding_id"] == binding_id)["state"] == "pending_pause"
    source.write_bytes(source.read_bytes() + b'{"type":"future_event","payload":{"pause_pending":true}}\n')
    send("scan")
    assert upload(binding_id)["state"] == "confirmed"
    with proxy.fault_lock:
        proxy.offline = False
    send("company_sync_now")
    assert next(item for item in send("company_status")["company_bindings"]
                if item["binding_id"] == binding_id)["state"] == "paused"
    try:
        direct("POST", "/uploads", {"binding_id": binding_id, "generation": 1,
                                    "source_key": upload(binding_id)["source_key"]}, token)
        raise AssertionError("old binding generation uploaded after pause receipt")
    except urllib.error.HTTPError as error:
        assert error.code in (403, 409)
    source.write_bytes(source.read_bytes() + b'{"type":"future_event","payload":{"paused":true}}\n')
    send("scan")
    assert upload(binding_id)["state"] == "confirmed"
    send("company_binding_state", binding_id=binding_id, target_state="active")
    deadline = time.monotonic() + 30
    while True:
        resumed = upload(binding_id)
        if resumed["state"] == "confirmed" and resumed["revision_id"] != final_revision:
            break
        assert time.monotonic() < deadline, resumed
        time.sleep(0.25)
    assert next(item for item in send("company_status")["company_bindings"]
                if item["binding_id"] == binding_id)["state"] == "active"
    assert direct("GET", f"/publications/{publication_id}", token=token)["manifest"]["source_revision_id"] == resumed["revision_id"]
    send("company_logout")
    send("shutdown")
    service.wait(timeout=5)
    print("COMPANY_QUEUE_FAULTS_E2E_PASSED")
finally:
    if service.poll() is None:
        service.terminate()
        service.wait(timeout=5)
    proxy.shutdown()
    proxy.server_close()
    proxy_thread.join(timeout=5)
