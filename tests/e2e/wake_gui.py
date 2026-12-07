"""Hold a disposable company server open for a real Wake confirmation click test."""

import base64
import hashlib
import json
import os
import socket
import subprocess
import sys
import time
import uuid
import urllib.error
import urllib.request
from pathlib import Path

base = sys.argv[1].rstrip("/")
password_file = Path(sys.argv[2])
client = Path(sys.argv[3])
fixture = Path(sys.argv[4])
data = Path(sys.argv[5])
context_path = Path(sys.argv[6])
mode = sys.argv[7] if len(sys.argv) > 7 else "standard"
data.mkdir(mode=0o700, parents=True, exist_ok=True)
password = "Wake-GUI-acceptance-2026"


def post(path, body, token=""):
    req = urllib.request.Request(base + "/api/v1" + path,
        data=json.dumps(body).encode(), method="POST",
        headers={"Content-Type": "application/json", "Authorization": "Bearer " + token})
    with urllib.request.urlopen(req, timeout=15) as response:
        return json.loads(response.read() or b"{}")


def get(path, token):
    req = urllib.request.Request(base + "/api/v1" + path,
        headers={"Authorization": "Bearer " + token})
    with urllib.request.urlopen(req, timeout=15) as response:
        return json.loads(response.read())


def delete(path, body, token):
    req = urllib.request.Request(base + "/api/v1" + path,
        data=json.dumps(body).encode(), method="DELETE",
        headers={"Content-Type": "application/json", "Authorization": "Bearer " + token})
    with urllib.request.urlopen(req, timeout=15) as response:
        assert response.status == 204


def socket_path():
    preferred = data / "run/daemon.sock"
    if len(os.fsencode(preferred)) < 100:
        return preferred
    digest = hashlib.sha256(os.fsencode(data)).hexdigest()[:16]
    return Path(f"/tmp/agent-cospace-{os.geteuid()}-{digest}/daemon.sock")


def send(command, **fields):
    with socket.socket(socket.AF_UNIX) as channel:
        channel.settimeout(30)
        channel.connect(str(socket_path()))
        channel.sendall(json.dumps({"command": command, **fields}).encode() + b"\n")
        channel.shutdown(socket.SHUT_WR)
        chunks = []
        while part := channel.recv(65536):
            chunks.append(part)
    response = json.loads(b"".join(chunks))
    if not response["ok"]:
        raise RuntimeError(response["error"])
    return response


initial = password_file.read_text().strip()
first = post("/auth/login", {"username": "admin", "password": initial})
post("/auth/change-password", {"current_password": initial, "new_password": password},
     first["access_token"])
second = post("/auth/login", {"username": "admin", "password": password})
device = post("/devices", {"label": "Wake GUI acceptance"}, second["access_token"])
third = post("/auth/login", {"username": "admin", "password": password,
                             "device_id": device["device_id"]})
token = third["access_token"]
project = post("/projects", {"name": "Wake GUI acceptance"}, token)
project_dir = data.parent / "gui-project"
project_dir.mkdir(mode=0o700)
source_root = data.parent / "gui-source"
source = source_root / "sessions/2026/08/08" / fixture.name
source.parent.mkdir(mode=0o700, parents=True)
lines = fixture.read_bytes().replace(
    b"/Users/tester/Github/wakefx", os.fsencode(project_dir)).splitlines()
preview_png = (Path(__file__).resolve().parents[2] / "crates/wake/assets/brands/codex.png").read_bytes()
for index, line in enumerate(lines):
    event = json.loads(line)
    for part in event.get("payload", {}).get("content", []):
        if part.get("type") == "input_image" and part.get("image_url", "").startswith("data:image/png;base64,"):
            part["image_url"] = "data:image/png;base64," + base64.b64encode(preview_png).decode()
            lines[index] = json.dumps(event, ensure_ascii=False).encode()
            break
    if lines[index] != line:
        break
source.write_bytes(b"\n".join(lines) + b"\n")
excluded_id = "66666666-aaaa-bbbb-cccc-000000000006"
if mode == "exclude":
    excluded_source = source.with_name(source.name.replace(
        "55555555-aaaa-bbbb-cccc-000000000005", excluded_id))
    excluded_source.write_bytes(source.read_bytes()
        .replace(b"55555555-aaaa-bbbb-cccc-000000000005", excluded_id.encode())
        .replace("这个按钮颜色不对".encode(), "排除这一条会话".encode()))
cache_root = data.parent / "cache"
cache_root.mkdir(mode=0o700)
service = subprocess.Popen([str(client), "serve-local", str(data)],
                           env={**os.environ, "AGENT_COSPACE_TEST_CACHE_ROOT": str(cache_root)},
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
try:
    deadline = time.monotonic() + 10
    while True:
        try:
            send("sources")
            break
        except (OSError, RuntimeError):
            assert service.poll() is None and time.monotonic() < deadline
            time.sleep(0.05)
    send("enable", agent="codex", root=str(source_root))
    send("scan")
    assert send("preview_share", directory=str(project_dir))["share_preview"]["candidates"]
    first_publication_id = None
    if mode in ("reshare", "manual", "cancel", "local_delete", "cross_project", "archive_reconfirm", "cache_revoke"):
        send("company_login", server_url=base, username="admin", password=password)
        preview = send("preview_share", directory=str(project_dir))["share_preview"]
        send("company_confirm_share", input={
            "project_id": project["id"], "local_directory": str(project_dir),
            "history_mode": "new" if mode == "manual" else "all", "excluded_source_keys": [],
            "preview_snapshot_id": preview["snapshot_id"],
        })
        if mode == "manual":
            assert get(f"/projects/{project['id']}/publications", token) == []
        else:
            published_deadline = time.monotonic() + 20
            while True:
                published = get(f"/projects/{project['id']}/publications", token)
                if len(published) == 1:
                    first_publication_id = published[0]["id"]
                    break
                assert time.monotonic() < published_deadline
                time.sleep(0.25)
    reader = None
    if mode == "cache_revoke":
        reader = post("/admin/users", {"username": "gui-cache-reader"}, token)
        reader_first = post("/auth/login", {"username": "gui-cache-reader",
                                            "password": reader["initial_password"]})
        reader_password = "Wake-cache-reader-2026"
        post("/auth/change-password", {"current_password": reader["initial_password"],
                                      "new_password": reader_password}, reader_first["access_token"])
        post(f"/projects/{project['id']}/members",
             {"username": "gui-cache-reader", "role": "viewer"}, token)
        send("company_login", server_url=base, username="gui-cache-reader",
             password=reader_password)
    archived_binding_id = None
    archived_revision_id = None
    if mode == "archive_reconfirm":
        assert first_publication_id
        archived_revision_id = get(f"/publications/{first_publication_id}", token)["latest_revision_id"]
        archived_binding_id = next(item["binding_id"] for item in
                                   send("company_status")["company_bindings"]
                                   if item["project_id"] == project["id"])
        post(f"/projects/{project['id']}/archive",
             {"operation_id": str(uuid.uuid4())}, token)
        source.write_bytes(source.read_bytes() +
                           b'{"type":"future_event","payload":{"archived":true}}\n')
        send("scan")
        send("company_sync_now")
        assert next(item for item in send("company_status")["company_bindings"]
                    if item["binding_id"] == archived_binding_id)["state"] == "suspended"
        assert get(f"/publications/{first_publication_id}", token)["latest_revision_id"] == archived_revision_id
    cross_project_id = None
    if mode == "cross_project":
        old_binding = next(item for item in send("company_status")["company_bindings"]
                           if item["project_id"] == project["id"])
        send("company_binding_state", binding_id=old_binding["binding_id"],
             target_state="cancelled")
        cross_project = post("/projects", {"name": "Wake second project"}, token)
        cross_project_id = cross_project["id"]
    local_source_key = send("local_sessions")["local_sessions"][0]["source_key"]
    context = {"base": base, "data_root": str(data), "project_id": project["id"],
               "project_dir": str(project_dir), "username": "admin", "password": password,
               "done_path": str(data.parent / "gui-done"), "mode": mode,
               "source_key": local_source_key,
               "cross_project_id": cross_project_id,
               "unarchive_path": str(data.parent / "gui-unarchive"),
               "revoke_path": str(data.parent / "gui-revoke")}
    context_path.write_text(json.dumps(context))
    context_path.chmod(0o600)
    done = Path(context["done_path"])
    deadline = time.monotonic() + 600
    withdrawal_seen = False
    hidden_seen = False
    deleted_seen = False
    second_publication_id = None
    unarchive_seen = False
    revoke_seen = False
    while not done.exists():
        assert time.monotonic() < deadline, "GUI acceptance timed out"
        assert service.poll() is None, "local daemon stopped during GUI acceptance"
        if mode == "reshare":
            publications = get(f"/projects/{project['id']}/publications", token)
            if first_publication_id is None and len(publications) == 1:
                first_publication_id = publications[0]["id"]
            elif first_publication_id and not publications and not withdrawal_seen:
                withdrawal_seen = len(send("company_status")["company_suppressed"]) == 1
            elif withdrawal_seen and len(publications) == 1:
                assert publications[0]["id"] != first_publication_id
                second_publication_id = publications[0]["id"]
        if mode == "local_delete":
            states = send("local_sessions")["local_session_states"]
            hidden_seen |= any(item["source_key"] == local_source_key and item["state"] == "hidden"
                               for item in states)
            deleted_seen |= any(item["source_key"] == local_source_key and item["state"] == "deleted"
                                for item in states)
        if mode == "archive_reconfirm" and not unarchive_seen and Path(context["unarchive_path"]).exists():
            post(f"/projects/{project['id']}/unarchive",
                 {"operation_id": str(uuid.uuid4())}, token)
            Path(context["unarchive_path"]).unlink()
            unarchive_seen = True
        if mode == "cache_revoke" and not revoke_seen and Path(context["revoke_path"]).exists():
            delete(f"/projects/{project['id']}/members/{reader['id']}",
                   {"operation_id": str(uuid.uuid4())}, token)
            Path(context["revoke_path"]).unlink()
            revoke_seen = True
        time.sleep(0.25)
    assert done.read_text().strip() == "verify"
    if mode == "cache_revoke":
        assert revoke_seen and first_publication_id
        assert get(f"/publications/{first_publication_id}", token)["id"] == first_publication_id
        assert not send("company_projects")["company_projects"]
        try:
            send("company_detail", publication_id=first_publication_id)
            raise AssertionError("removed reader could still read the company detail")
        except RuntimeError:
            pass
        assert not list(cache_root.rglob("objects/*")), "revoked reader retained cache objects"
        print("WAKE_GUI_E2E_PASSED")
        raise SystemExit(0)
    if mode == "reshare":
        assert first_publication_id and withdrawal_seen and second_publication_id
        assert not send("company_status")["company_suppressed"]
        try:
            get(f"/publications/{first_publication_id}", token)
            raise AssertionError("withdrawn publication became readable")
        except urllib.error.HTTPError as error:
            assert error.code == 404
    if mode == "local_delete":
        assert hidden_seen and deleted_seen, (hidden_seen, deleted_seen)
        local = send("local_sessions")
        assert any(item["source_key"] == local_source_key for item in local["local_sessions"])
        assert not any(item["source_key"] == local_source_key for item in local["local_session_states"])
        assert source.exists(), "GUI local deletion changed the native source"
        assert get(f"/publications/{first_publication_id}", token)["id"] == first_publication_id
    if mode == "cross_project":
        assert first_publication_id and cross_project_id
        second_publications = get(f"/projects/{cross_project_id}/publications", token)
        assert len(second_publications) == 1, second_publications
        assert second_publications[0]["id"] != first_publication_id
        assert get(f"/publications/{first_publication_id}", token)["id"] == first_publication_id
    if mode == "archive_reconfirm":
        assert unarchive_seen and archived_binding_id and archived_revision_id
        old = next(item for item in send("company_status")["company_bindings"]
                   if item["binding_id"] == archived_binding_id)
        assert old["state"] == "cancelled"
        assert get(f"/publications/{first_publication_id}", token)["latest_revision_id"] != archived_revision_id
        assert len(get(f"/projects/{project['id']}/publications", token)) == 1
    status = send("company_status")
    if mode == "exclude":
        assert len(status["company_exclusions"]) == 1
        assert status["company_exclusions"][0]["source_key"].endswith(excluded_id)
        assert not any(item["source_key"].endswith(excluded_id)
                       for item in status["company_uploads"])
    expected_binding_state = "cancelled" if mode in ("cancel", "cross_project") else "active"
    bindings = [item for item in status["company_bindings"]
                if item["project_id"] == project["id"] and item["state"] == expected_binding_state]
    assert len(bindings) == 1, bindings
    deadline = time.monotonic() + 20
    while True:
        uploads = [item for item in send("company_status")["company_uploads"]
                   if item["binding_id"] == bindings[0]["binding_id"]]
        publications = get(f"/projects/{project['id']}/publications", token)
        if len(publications) == 1 and (mode == "local_delete" or
                                        (uploads and uploads[0]["state"] == "confirmed")):
            break
        assert time.monotonic() < deadline, (uploads, publications)
        time.sleep(0.25)
    detail = send("company_detail", publication_id=publications[0]["id"])["company_detail"]
    assert any(len(image.get("bytes", [])) == len(preview_png)
               for message in detail.get("mainline", [])
               for image in message.get("images", [])), "company detail lost the preview image"
    if mode == "cancel":
        try:
            post("/uploads", {"binding_id": bindings[0]["binding_id"],
                              "generation": 1, "source_key": publications[0]["source_key"]}, token)
            raise AssertionError("cancelled binding admitted an old-generation upload")
        except urllib.error.HTTPError as error:
            assert error.code in (403, 409), error.code
    print("WAKE_GUI_E2E_PASSED")
finally:
    context_path.unlink(missing_ok=True)
    Path(data.parent / "gui-done").unlink(missing_ok=True)
    Path(data.parent / "gui-unarchive").unlink(missing_ok=True)
    if service.poll() is None:
        try:
            send("shutdown")
        except (OSError, RuntimeError):
            service.terminate()
        service.wait(timeout=5)
