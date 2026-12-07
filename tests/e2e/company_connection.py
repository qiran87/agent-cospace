"""Exercise the real local daemon IPC, macOS Keychain, and PostgreSQL auth."""

import hashlib
import json
import os
import signal
import datetime
import http.server
import socket
import sqlite3
import subprocess
import sys
import time
import threading
import urllib.error
import urllib.request
import uuid
from pathlib import Path

base = sys.argv[1].rstrip("/")
password_file = Path(sys.argv[2])
client = Path(sys.argv[3])
data = Path(sys.argv[4])
fixture = Path(sys.argv[5])
capacity_mode = len(sys.argv) > 6 and sys.argv[6] == "capacity"
epoch_mode = len(sys.argv) > 6 and sys.argv[6] == "epoch_freeze"
archive_mode = len(sys.argv) > 6 and sys.argv[6] == "archive_reconfirm"
data.mkdir(mode=0o700, parents=True, exist_ok=True)
cache_base = data.parent / "company-cache"
cache_base.mkdir(mode=0o700, exist_ok=True)
os.environ["AGENT_COSPACE_TEST_CACHE_ROOT"] = str(cache_base)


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


def request(path, token, body):
    req = urllib.request.Request(
        base + "/api/v1" + path,
        data=json.dumps(body).encode(),
        headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"},
        method="POST",
    )
    with urllib.request.urlopen(req, timeout=15) as response:
        return json.loads(response.read())


def get(path, token):
    req = urllib.request.Request(base + "/api/v1" + path,
                                 headers={"Authorization": "Bearer " + token})
    with urllib.request.urlopen(req, timeout=15) as response:
        return json.loads(response.read())


def delete(path, token):
    req = urllib.request.Request(base + "/api/v1" + path,
                                 data=json.dumps({"operation_id": str(uuid.uuid4())}).encode(),
                                 headers={"Authorization": "Bearer " + token,
                                          "Content-Type": "application/json"}, method="DELETE")
    with urllib.request.urlopen(req, timeout=15) as response:
        return response.status


service = subprocess.Popen(
    [str(client), "serve-local", str(data)],
    stdout=subprocess.DEVNULL,
    stderr=subprocess.DEVNULL,
)
try:
    deadline = time.monotonic() + 10
    while True:
        try:
            send("sources")
            break
        except (OSError, RuntimeError):
            assert service.poll() is None and time.monotonic() < deadline
            time.sleep(0.05)
    initial = password_file.read_text().strip()
    new_password = "Connection-test-password-2026"
    status = send("company_login", server_url=base, username="admin",
                  password=initial, new_password=new_password)["company_status"]
    assert status["state"] == "online"
    assert status["username"] == "admin" and status["device_id"]
    assert send("company_projects")["company_projects"] == []
    with sqlite3.connect(data / "state.sqlite") as ledger:
        assert ledger.execute("SELECT count(*) FROM company_push_jobs").fetchone()[0] == 0
        serialized = ledger.execute("SELECT * FROM company_connection").fetchone()
        assert serialized and not any(new_password in str(item) or initial in str(item)
                                      for item in serialized)
    send("shutdown")
    service.wait(timeout=5)
    service = subprocess.Popen(
        [str(client), "serve-local", str(data)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    deadline = time.monotonic() + 10
    while True:
        try:
            assert send("company_status")["company_status"]["user_id"] == status["user_id"]
            break
        except (OSError, RuntimeError):
            assert service.poll() is None and time.monotonic() < deadline
            time.sleep(0.05)
    token = request("/auth/login", "", {
        "username": "admin", "password": new_password, "device_id": status["device_id"]
    })["access_token"]
    send("company_sync_now")
    presence = get("/admin/presence", token)
    assert any(device["id"] == status["device_id"] and device["online"]
               for device in presence["devices"]), presence
    project = request("/projects", token, {"name": "Company connection acceptance"})
    listed = send("company_projects")["company_projects"]
    assert len(listed) == 1 and listed[0]["id"] == project["id"]
    first_pull = send("company_validate", project_id=project["id"])
    assert first_pull["company_sync"]["resync_required"]
    assert first_pull["company_sync"]["reason"] == "initial_snapshot"
    assert first_pull["company_projects"][0]["id"] == project["id"]
    source_root = data.parent / "source"
    project_dir = data.parent / "local-project"
    project_dir.mkdir(mode=0o700)
    source = source_root / "sessions/2026/08/08" / fixture.name
    source.parent.mkdir(mode=0o700, parents=True)
    source.write_bytes(fixture.read_bytes().replace(
        b"/Users/tester/Github/wakefx", os.fsencode(project_dir)))
    send("enable", agent="codex", root=str(source_root))
    send("scan")
    preview = send("preview_share", directory=str(project_dir))["share_preview"]
    assert len(preview["candidates"]) == 1
    binding = send("company_confirm_share", input={
        "project_id": project["id"], "local_directory": str(project_dir),
        "history_mode": "all", "excluded_source_keys": [],
        "preview_snapshot_id": preview["snapshot_id"],
    })["company_bindings"]
    assert len(binding) == 1 and binding[0]["state"] == "active"
    if capacity_mode:
        deadline = time.monotonic() + 20
        while True:
            uploads = send("company_status")["company_uploads"]
            if uploads and uploads[0]["attempts"] > 0:
                break
            assert time.monotonic() < deadline, uploads
            time.sleep(0.25)
        assert uploads[0]["state"] == "pending", uploads
        assert "507" in uploads[0]["last_error"], uploads
        assert get(f"/projects/{project['id']}/publications", token) == []
        send("shutdown"); service.wait(timeout=5)
        service = subprocess.Popen([str(client), "serve-local", str(data)],
            stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        deadline = time.monotonic() + 10
        while True:
            try:
                restarted = send("company_status")["company_uploads"]
                assert restarted and restarted[0]["state"] == "pending"
                assert restarted[0]["attempts"] >= 1
                break
            except (OSError, RuntimeError):
                assert service.poll() is None and time.monotonic() < deadline
                time.sleep(0.05)
        send("shutdown"); service.wait(timeout=5)
        print("COMPANY_CAPACITY_E2E_PASSED")
        sys.exit(0)
    deadline = time.monotonic() + 20
    while True:
        uploads = send("company_status")["company_uploads"]
        if uploads and uploads[0]["state"] == "confirmed":
            break
        assert time.monotonic() < deadline, uploads
        time.sleep(0.25)
    assert uploads[0]["last_confirmed_revision_id"] == uploads[0]["revision_id"]
    assert uploads[0]["last_confirmed_at_ms"] > 0
    publication = get(f"/projects/{project['id']}/publications", token)[0]
    assert publication["title"]
    if archive_mode:
        old_binding_id = binding[0]["binding_id"]
        old_revision = publication["latest_revision_id"]
        request(f"/projects/{project['id']}/archive", token,
                {"operation_id": str(uuid.uuid4())})
        server_binding = get(f"/bindings/{old_binding_id}", token)
        assert server_binding["state"] == "paused"
        assert server_binding["generation"] == 2 and server_binding["project_archived"]
        source.write_bytes(source.read_bytes() +
                           b'{"type":"future_event","payload":{"archived":true}}\n')
        send("scan")
        send("company_sync_now")
        frozen = next(item for item in send("company_status")["company_bindings"]
                      if item["binding_id"] == old_binding_id)
        assert frozen["state"] == "suspended" and frozen["generation"] == 2
        pending = next(item for item in send("company_status")["company_uploads"]
                       if item["binding_id"] == old_binding_id)
        assert pending["state"] == "pending"
        attempts = pending["attempts"]
        send("company_sync_now")
        assert next(item for item in send("company_status")["company_uploads"]
                    if item["binding_id"] == old_binding_id)["attempts"] == attempts
        assert get(f"/publications/{publication['id']}", token)["latest_revision_id"] == old_revision
        assert send("company_projects")["company_projects"][0]["archived"]
        request(f"/projects/{project['id']}/unarchive", token,
                {"operation_id": str(uuid.uuid4())})
        assert not send("company_projects")["company_projects"][0]["archived"]
        assert next(item for item in send("company_status")["company_bindings"]
                    if item["binding_id"] == old_binding_id)["state"] == "suspended"
        reviewed = send("preview_share", directory=str(project_dir))["share_preview"]
        new_bindings = send("company_reconfirm_share", old_binding_id=old_binding_id,
                            input={"project_id": project["id"],
                                   "local_directory": str(project_dir),
                                   "history_mode": "all", "excluded_source_keys": [],
                                   "preview_snapshot_id": reviewed["snapshot_id"]})["company_bindings"]
        assert next(item for item in new_bindings if item["binding_id"] == old_binding_id)["state"] == "cancelled"
        replacement = next(item for item in new_bindings if item["binding_id"] != old_binding_id)
        assert replacement["state"] == "active"
        deadline = time.monotonic() + 20
        while True:
            uploads = [item for item in send("company_status")["company_uploads"]
                       if item["binding_id"] == replacement["binding_id"]]
            if uploads and uploads[0]["state"] == "confirmed":
                break
            assert time.monotonic() < deadline, uploads
            time.sleep(0.25)
        updated = get(f"/publications/{publication['id']}", token)
        assert updated["latest_revision_id"] != old_revision
        assert updated["manifest"]["source_revision_id"] == uploads[0]["revision_id"]
        assert len(get(f"/projects/{project['id']}/publications", token)) == 1
        send("company_logout")
        send("shutdown")
        service.wait(timeout=5)
        print("COMPANY_ARCHIVE_RECONFIRM_E2E_PASSED")
        sys.exit(0)
    if epoch_mode:
        server_binary, server_config, container, db_password, old_server_pid = sys.argv[7:12]
        previous_info = get("/info", "")
        original_revision = get(f"/publications/{publication['id']}", token)["manifest"]["source_revision_id"]
        os.kill(int(old_server_pid), signal.SIGTERM)
        deadline = time.monotonic() + 10
        while True:
            try:
                urllib.request.urlopen(base + "/api/v1/info", timeout=0.3).close()
            except (OSError, urllib.error.URLError):
                break
            assert time.monotonic() < deadline
            time.sleep(0.05)
        source.write_bytes(source.read_bytes() + b'{"type":"unknown","payload":{"after_restore":true}}\n')
        send("scan")
        queued = send("company_status")["company_uploads"]
        assert queued and queued[0]["state"] == "pending"
        new_epoch = str(uuid.uuid4())
        updated = subprocess.run(["docker", "exec", "-e", "PGPASSWORD=" + db_password,
            container, "psql", "-U", "agent_cospace", "-d", "agent_cospace_dev",
            "-v", "ON_ERROR_STOP=1", "-c",
            "UPDATE instance_metadata SET value='" + new_epoch +
            "' WHERE key='restore_epoch'"], capture_output=True, text=True)
        assert updated.returncode == 0, updated.stderr
        server_log = (data.parent / "epoch-server.log").open("w")
        restarted_server = subprocess.Popen([server_binary, "serve", "--config", server_config],
            stdout=server_log, stderr=subprocess.STDOUT)
        try:
            deadline = time.monotonic() + 15
            while True:
                try:
                    current_info = get("/info", "")
                    if current_info["restore_epoch"] == new_epoch:
                        break
                except (OSError, urllib.error.URLError):
                    pass
                assert restarted_server.poll() is None and time.monotonic() < deadline
                time.sleep(0.1)
            try:
                send("company_sync_now")
                raise AssertionError("old epoch synchronized automatically")
            except RuntimeError as error:
                assert "restore epoch changed" in str(error), error
            frozen = send("company_status")
            assert frozen["company_status"]["state"] == "restore_changed", frozen
            assert frozen["company_bindings"][0]["state"] == "suspended", frozen
            assert frozen["company_uploads"][0]["state"] == "pending", frozen
            assert get(f"/publications/{publication['id']}", token)["manifest"]["source_revision_id"] == original_revision
            send("shutdown"); service.wait(timeout=5)
            service = subprocess.Popen([str(client), "serve-local", str(data)],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            deadline = time.monotonic() + 10
            while True:
                try:
                    assert send("company_status")["company_status"]["state"] == "restore_changed"
                    break
                except (OSError, RuntimeError):
                    assert service.poll() is None and time.monotonic() < deadline
                    time.sleep(0.05)
            renewed = send("company_login", server_url=base, username="admin",
                password=new_password)["company_status"]
            assert renewed["state"] == "online" and renewed["restore_epoch"] == new_epoch
            renewed_token = request("/auth/login", "", {
                "username": "admin", "password": new_password,
                "device_id": renewed["device_id"]})["access_token"]
            assert any(item["binding_id"] == binding[0]["binding_id"] and item["state"] == "suspended"
                       for item in send("company_status")["company_bindings"])
            send("company_sync_now")
            assert get(f"/publications/{publication['id']}", renewed_token)["manifest"]["source_revision_id"] == original_revision
            preview = send("preview_share", directory=str(project_dir))["share_preview"]
            new_bindings = send("company_confirm_share", input={
                "project_id": project["id"], "local_directory": str(project_dir),
                "history_mode": "all", "excluded_source_keys": [],
                "preview_snapshot_id": preview["snapshot_id"],
            })["company_bindings"]
            assert any(item["restore_epoch"] == new_epoch and item["state"] == "active"
                       for item in new_bindings), new_bindings
            deadline = time.monotonic() + 20
            while True:
                latest = get(f"/publications/{publication['id']}", renewed_token)
                if latest["manifest"]["source_revision_id"] != original_revision:
                    break
                assert time.monotonic() < deadline
                time.sleep(0.25)
            assert previous_info["server_instance_id"] == current_info["server_instance_id"]
            os.kill(restarted_server.pid, signal.SIGTERM)
            restarted_server.wait(timeout=5)
            new_database = "agent_cospace_new_instance"
            created = subprocess.run(["docker", "exec", "-e", "PGPASSWORD=" + db_password,
                container, "createdb", "-U", "agent_cospace", new_database],
                capture_output=True, text=True)
            assert created.returncode == 0, created.stderr
            replacement_config = data.parent / "new-instance.toml"
            replacement_config.write_text(Path(server_config).read_text()
                .replace('name = "agent_cospace_dev"', f'name = "{new_database}"')
                .replace(str(data.parent / "objects"), str(data.parent / "new-objects"))
                .replace(str(data.parent / "safety"), str(data.parent / "new-safety")))
            replacement_config.chmod(0o600)
            assert new_database in replacement_config.read_text()
            initialized = subprocess.run([server_binary, "init", "--config",
                str(replacement_config), "--admin-user", "admin",
                "--admin-password-file", str(password_file)], capture_output=True, text=True)
            assert initialized.returncode == 0, initialized.stderr
            restarted_server = subprocess.Popen([server_binary, "serve", "--config",
                str(replacement_config)], stdout=server_log, stderr=subprocess.STDOUT)
            deadline = time.monotonic() + 15
            while True:
                try:
                    different_info = get("/info", "")
                    if different_info["server_instance_id"] != current_info["server_instance_id"]:
                        break
                except (OSError, urllib.error.URLError):
                    pass
                assert restarted_server.poll() is None and time.monotonic() < deadline
                time.sleep(0.1)
            try:
                send("company_sync_now")
                raise AssertionError("different company instance synchronized automatically")
            except RuntimeError as error:
                assert "instance changed" in str(error), error
            different = send("company_status")
            assert different["company_status"]["state"] == "instance_changed", different
            assert all(item["state"] != "active" for item in different["company_bindings"])
            new_login = send("company_login", server_url=base, username="admin",
                password=initial, new_password="New-instance-password-2026")["company_status"]
            assert new_login["server_instance_id"] == different_info["server_instance_id"]
            assert send("company_projects")["company_projects"] == []
            send("company_logout")
            send("shutdown"); service.wait(timeout=5)
            print("COMPANY_EPOCH_FREEZE_E2E_PASSED")
            sys.exit(0)
        finally:
            if restarted_server.poll() is None:
                restarted_server.terminate(); restarted_server.wait(timeout=5)
            server_log.close()
    changed_pull = send("company_validate", project_id=project["id"])
    assert not changed_pull["company_sync"]["resync_required"]
    assert any(event["publication_id"] == publication["id"]
               and event["kind"] == "publication_committed"
               for event in changed_pull["company_sync"]["events"])
    assert changed_pull["company_publications"][0]["id"] == publication["id"]
    nested_dir = project_dir / "nested-project"
    nested_dir.mkdir()
    nested_project = request("/projects", token, {"name": "Nested directory acceptance"})
    nested_preview = send("preview_share", directory=str(nested_dir))["share_preview"]
    nested_bindings = send("company_confirm_share", input={
        "project_id": nested_project["id"], "local_directory": str(nested_dir),
        "history_mode": "all", "excluded_source_keys": [],
        "preview_snapshot_id": nested_preview["snapshot_id"],
    })["company_bindings"]
    nested_binding = next(item for item in nested_bindings
                          if item["project_id"] == nested_project["id"])
    nested_id = "bbbbbbbb-aaaa-bbbb-cccc-000000000011"
    nested_source = source.with_name(source.name.replace(
        "55555555-aaaa-bbbb-cccc-000000000005", nested_id))
    nested_source.write_bytes(fixture.read_bytes()
        .replace(b"55555555-aaaa-bbbb-cccc-000000000005", nested_id.encode())
        .replace(b"/Users/tester/Github/wakefx", os.fsencode(nested_dir)))
    send("scan")
    deadline = time.monotonic() + 20
    while not get(f"/projects/{nested_project['id']}/publications", token):
        assert time.monotonic() < deadline
        time.sleep(0.25)
    assert len(get(f"/projects/{project['id']}/publications", token)) == 1
    local_export = data.parent / "local-formal-export"
    send("export_native_session", agent="codex",
         native_session_id="55555555-aaaa-bbbb-cccc-000000000005",
         source_locator=str(source.resolve()), destination=str(local_export),
         include_history=False)
    assert json.loads((local_export / "manifest.json").read_text())["lineage_granularity"] == "native_record"
    local_rows = [json.loads(line) for line in
                  (local_export / "revision-000001/messages.jsonl").read_text().splitlines()]
    original = (local_export / "revision-000001/raw.bin").read_bytes()
    for row in local_rows:
        if row.get("role") == "unknown":
            continue
        ref = row["source_refs"][0]
        native = json.loads(original[ref["byte_start"]:ref["byte_end"]])
        assert native.get("type") == "response_item", (row["seq"], native.get("type"))
    second_export = data.parent / "local-formal-export-again"
    send("export_native_session", agent="codex",
         native_session_id="55555555-aaaa-bbbb-cccc-000000000005",
         source_locator=str(source.resolve()), destination=str(second_export),
         include_history=False)
    assert (local_export / "revision-000001/messages.jsonl").read_bytes() == \
           (second_export / "revision-000001/messages.jsonl").read_bytes()
    source.write_bytes(source.read_bytes() + b'{"type":"unknown","payload":{}}\n')
    send("scan")
    binding_id = binding[0]["binding_id"]
    deadline = time.monotonic() + 20
    while True:
        uploads = [item for item in send("company_status")["company_uploads"]
                   if item["binding_id"] == binding_id]
        if uploads and uploads[0]["state"] == "confirmed" and uploads[0]["revision_id"] != preview["candidates"][0]["archive_revision_id"]:
            break
        assert time.monotonic() < deadline, uploads
        time.sleep(0.25)
    send("company_binding_state", binding_id=binding_id, target_state="paused")
    deadline = time.monotonic() + 10
    while True:
        state = next(item["state"] for item in send("company_status")["company_bindings"]
                     if item["binding_id"] == binding_id)
        if state == "paused":
            break
        assert time.monotonic() < deadline, state
        time.sleep(0.25)
    before_pause = get(f"/projects/{project['id']}/publications", token)[0]["latest_revision_id"]
    source.write_bytes(source.read_bytes() + b'{"type":"unknown","payload":{"paused":true}}\n')
    send("scan")
    assert get(f"/projects/{project['id']}/publications", token)[0]["latest_revision_id"] == before_pause
    send("company_binding_state", binding_id=binding_id, target_state="active")
    deadline = time.monotonic() + 20
    while True:
        items = [item for item in send("company_status")["company_uploads"]
                 if item["binding_id"] == binding_id]
        if items and items[0]["state"] == "confirmed" and items[0]["revision_id"] != before_pause:
            break
        assert time.monotonic() < deadline, items
        time.sleep(0.25)
    withdrawn_id = publication["id"]
    withdrawn_response = send("company_withdraw", publication_id=withdrawn_id)
    assert withdrawn_response["company_publications"] == [], withdrawn_response["company_publications"]
    assert len(withdrawn_response["company_suppressed"]) == 1
    assert next(item for item in withdrawn_response["company_uploads"]
                if item["binding_id"] == binding_id)["state"] == "blocked"
    nested_publication = get(f"/projects/{nested_project['id']}/publications", token)[0]
    nested_key = nested_publication["source_key"]
    nested_revision = nested_publication["latest_revision_id"]
    send("local_hide", source_key=nested_key)
    assert next(item for item in send("local_sessions")["local_session_states"]
                if item["source_key"] == nested_key)["state"] == "hidden"
    nested_source.write_bytes(nested_source.read_bytes() +
                              b'{"type":"unknown","payload":{"while_hidden":true}}\n')
    send("scan")
    deadline = time.monotonic() + 20
    while get(f"/publications/{nested_publication['id']}", token)["latest_revision_id"] == nested_revision:
        assert time.monotonic() < deadline, "local hiding stopped an active company binding"
        time.sleep(0.25)
    send("local_unhide", source_key=nested_key)
    cancelled = send("company_binding_state", binding_id=nested_binding["binding_id"],
                     target_state="cancelled")
    assert next(item for item in cancelled["company_bindings"]
                if item["binding_id"] == nested_binding["binding_id"])["state"] == "cancelled"
    assert get(f"/publications/{nested_publication['id']}", token)["id"] == nested_publication["id"]
    try:
        request("/uploads", token, {"binding_id": nested_binding["binding_id"],
                                     "generation": nested_binding["generation"],
                                     "source_key": nested_publication["source_key"]})
        raise AssertionError("cancelled binding admitted an old-generation upload")
    except urllib.error.HTTPError as error:
        assert error.code in (403, 409), error.code
    moved_project = request("/projects", token, {"name": "Explicit cross-project publication"})
    moved_preview = send("preview_share", directory=str(nested_dir))["share_preview"]
    assert any(item["source_key"] == nested_key for item in moved_preview["candidates"])
    try:
        send("company_confirm_share", input={
            "project_id": moved_project["id"], "local_directory": str(nested_dir),
            "history_mode": "all", "excluded_source_keys": [],
            "preview_snapshot_id": moved_preview["snapshot_id"],
        })
        raise AssertionError("a prior company copy was automatically republished to a new project")
    except RuntimeError as error:
        assert "prior publication" in str(error), error
    send("company_confirm_share", input={
        "project_id": moved_project["id"], "local_directory": str(nested_dir),
        "history_mode": "new", "excluded_source_keys": [],
        "preview_snapshot_id": moved_preview["snapshot_id"],
    })
    assert get(f"/projects/{moved_project['id']}/publications", token) == []
    moved_preview = send("preview_share", directory=str(nested_dir))["share_preview"]
    send("company_manual_include", input={
        "project_id": moved_project["id"], "local_directory": str(nested_dir),
        "source_key": nested_key, "preview_snapshot_id": moved_preview["snapshot_id"],
    })
    deadline = time.monotonic() + 20
    while not get(f"/projects/{moved_project['id']}/publications", token):
        assert time.monotonic() < deadline, "explicit cross-project publication did not upload"
        time.sleep(0.25)
    moved_publication = get(f"/projects/{moved_project['id']}/publications", token)[0]
    assert moved_publication["id"] != nested_publication["id"]
    assert get(f"/publications/{nested_publication['id']}", token)["id"] == nested_publication["id"]
    send("local_delete", source_key=nested_key)
    assert nested_source.exists(), "deleting local archive changed the native log"
    send("scan")
    assert all(item["source_key"] != nested_key for item in send("local_sessions")["local_sessions"])
    assert get(f"/publications/{nested_publication['id']}", token)["id"] == nested_publication["id"]
    assert get(f"/publications/{moved_publication['id']}", token)["id"] == moved_publication["id"]
    send("shutdown")
    service.wait(timeout=5)
    service = subprocess.Popen([str(client), "serve-local", str(data)],
                               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    deadline = time.monotonic() + 10
    while True:
        try:
            assert len(send("company_status")["company_suppressed"]) == 1
            break
        except (OSError, RuntimeError):
            assert service.poll() is None and time.monotonic() < deadline
            time.sleep(0.05)
    source.write_bytes(source.read_bytes() + b'{"type":"unknown","payload":{"after_withdrawal":true}}\n')
    send("scan")
    assert next(item for item in send("company_status")["company_uploads"]
                if item["binding_id"] == binding_id)["state"] == "blocked"
    assert get(f"/projects/{project['id']}/publications", token) == []
    preview_again = send("preview_share", directory=str(project_dir))["share_preview"]
    try:
        send("company_reshare", input={
            "project_id": project["id"], "local_directory": str(project_dir),
            "source_key": preview_again["candidates"][0]["source_key"],
            "preview_snapshot_id": "stale-preview",
        })
        raise AssertionError("stale re-share preview was accepted")
    except RuntimeError:
        pass
    send("company_reshare", input={
        "project_id": project["id"], "local_directory": str(project_dir),
        "source_key": preview_again["candidates"][0]["source_key"],
        "preview_snapshot_id": preview_again["snapshot_id"],
    })
    deadline = time.monotonic() + 20
    while True:
        reshared = get(f"/projects/{project['id']}/publications", token)
        if len(reshared) == 1 and reshared[0]["id"] != withdrawn_id:
            break
        assert time.monotonic() < deadline
        time.sleep(0.25)
    assert not send("company_status")["company_suppressed"]
    try:
        get(f"/publications/{withdrawn_id}", token)
        raise AssertionError("withdrawn publication became readable")
    except urllib.error.HTTPError as error:
        assert error.code == 404
    publication = reshared[0]
    source.unlink()
    # The default new-only scope must not leak a baseline session, but must
    # admit a genuinely new Codex session with a native creation timestamp.
    new_project = request("/projects", token, {"name": "New-only acceptance"})
    new_dir = data.parent / "new-only-project"
    new_dir.mkdir(mode=0o700)
    empty_preview = send("preview_share", directory=str(new_dir))["share_preview"]
    assert not empty_preview["candidates"]
    send("company_confirm_share", input={
        "project_id": new_project["id"], "local_directory": str(new_dir),
        "history_mode": "new", "excluded_source_keys": [],
        "preview_snapshot_id": empty_preview["snapshot_id"],
    })
    native_id = "66666666-aaaa-bbbb-cccc-000000000006"
    fresh = source.parent / fixture.name.replace("55555555-aaaa-bbbb-cccc-000000000005", native_id)
    raw = fixture.read_bytes().replace(b"55555555-aaaa-bbbb-cccc-000000000005", native_id.encode())
    raw = raw.replace(b"/Users/tester/Github/wakefx", os.fsencode(new_dir))
    created = datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="milliseconds").replace("+00:00", "Z")
    raw = raw.replace(b"2026-08-08T09:00:00.000Z", created.encode(), 1)
    fresh.write_bytes(raw)
    send("scan")
    deadline = time.monotonic() + 20
    while True:
        new_uploads = [item for item in send("company_status")["company_uploads"]
                       if item["source_key"].endswith(native_id)]
        if new_uploads and new_uploads[0]["state"] == "confirmed":
            break
        assert time.monotonic() < deadline, new_uploads
        time.sleep(0.25)
    assert len(get(f"/projects/{new_project['id']}/publications", token)) == 1
    fresh.unlink()
    manual_project = request("/projects", token, {"name": "Manual inclusion acceptance"})
    manual_dir = data.parent / "manual-project"
    manual_dir.mkdir(mode=0o700)
    manual_id = "77777777-aaaa-bbbb-cccc-000000000007"
    legacy = source.parent / fixture.name.replace("55555555-aaaa-bbbb-cccc-000000000005", manual_id)
    legacy.write_bytes(fixture.read_bytes()
        .replace(b"55555555-aaaa-bbbb-cccc-000000000005", manual_id.encode())
        .replace(b"/Users/tester/Github/wakefx", os.fsencode(manual_dir)))
    send("scan")
    manual_preview = send("preview_share", directory=str(manual_dir))["share_preview"]
    assert len(manual_preview["candidates"]) == 1
    manual_key = manual_preview["candidates"][0]["source_key"]
    send("company_confirm_share", input={
        "project_id": manual_project["id"], "local_directory": str(manual_dir),
        "history_mode": "new", "excluded_source_keys": [],
        "preview_snapshot_id": manual_preview["snapshot_id"],
    })
    assert get(f"/projects/{manual_project['id']}/publications", token) == []
    try:
        send("company_manual_include", input={
            "project_id": manual_project["id"], "local_directory": str(manual_dir),
            "source_key": manual_key, "preview_snapshot_id": "stale-preview",
        })
        raise AssertionError("stale manual inclusion preview was accepted")
    except RuntimeError:
        pass
    send("company_manual_include", input={
        "project_id": manual_project["id"], "local_directory": str(manual_dir),
        "source_key": manual_key, "preview_snapshot_id": manual_preview["snapshot_id"],
    })
    deadline = time.monotonic() + 20
    while True:
        manual_publications = get(f"/projects/{manual_project['id']}/publications", token)
        if len(manual_publications) == 1:
            break
        assert time.monotonic() < deadline
        time.sleep(0.25)
    manual_publication = manual_publications[0]
    manual_detail = send("company_detail", publication_id=manual_publication["id"])["company_detail"]
    assert len(manual_detail["mainline"]) >= 2
    legacy.write_bytes(legacy.read_bytes() + b'{"type":"future_event","payload":{"manual_followup":true}}\n')
    send("scan")
    deadline = time.monotonic() + 20
    while True:
        later = get(f"/projects/{manual_project['id']}/publications", token)
        if later[0]["latest_revision_id"] != manual_publication["latest_revision_id"]:
            break
        assert time.monotonic() < deadline
        time.sleep(0.25)
    legacy.unlink()
    exclusion_project = request("/projects", token, {"name": "Exclusion acceptance"})
    exclusion_dir = data.parent / "exclusion-project"
    exclusion_dir.mkdir(mode=0o700)
    def make_exclusion_source(native_id):
        path = source.parent / fixture.name.replace(
            "55555555-aaaa-bbbb-cccc-000000000005", native_id)
        path.write_bytes(fixture.read_bytes()
            .replace(b"55555555-aaaa-bbbb-cccc-000000000005", native_id.encode())
            .replace(b"/Users/tester/Github/wakefx", os.fsencode(exclusion_dir)))
        return path
    included_id = "88888888-aaaa-bbbb-cccc-000000000008"
    excluded_id = "99999999-aaaa-bbbb-cccc-000000000009"
    included_source = make_exclusion_source(included_id)
    excluded_source = make_exclusion_source(excluded_id)
    send("scan")
    exclusion_preview = send("preview_share", directory=str(exclusion_dir))["share_preview"]
    assert len(exclusion_preview["candidates"]) == 2
    excluded_key = next(item["source_key"] for item in exclusion_preview["candidates"]
                        if item["source_key"].endswith(excluded_id))
    send("company_confirm_share", input={
        "project_id": exclusion_project["id"], "local_directory": str(exclusion_dir),
        "history_mode": "all", "excluded_source_keys": [excluded_key],
        "preview_snapshot_id": exclusion_preview["snapshot_id"],
    })
    deadline = time.monotonic() + 20
    while True:
        exclusion_publications = get(f"/projects/{exclusion_project['id']}/publications", token)
        if len(exclusion_publications) == 1:
            break
        assert time.monotonic() < deadline
        time.sleep(0.25)
    exclusion_uploads = [item for item in send("company_status")["company_uploads"]
                         if item["source_key"].endswith((included_id, excluded_id))]
    assert len(exclusion_uploads) == 1 and exclusion_uploads[0]["source_key"].endswith(included_id)
    excluded_source.write_bytes(excluded_source.read_bytes() + b'{"type":"excluded_followup","payload":{}}\n')
    send("scan")
    assert len(get(f"/projects/{exclusion_project['id']}/publications", token)) == 1
    assert not any(item["source_key"].endswith(excluded_id)
                   for item in send("company_status")["company_uploads"])
    late_id = "aaaaaaaa-aaaa-bbbb-cccc-000000000010"
    late_source = make_exclusion_source(late_id)
    send("scan")
    deadline = time.monotonic() + 20
    while len(get(f"/projects/{exclusion_project['id']}/publications", token)) != 2:
        assert time.monotonic() < deadline
        time.sleep(0.25)
    before_dynamic = {item["id"]: item["latest_revision_id"] for item in
                      get(f"/projects/{exclusion_project['id']}/publications", token)}
    exclusion_binding = next(item for item in send("company_status")["company_bindings"]
                             if item["project_id"] == exclusion_project["id"])
    dynamic_preview = send("preview_share", directory=str(exclusion_dir))["share_preview"]
    included_key = next(item["source_key"] for item in dynamic_preview["candidates"]
                        if item["source_key"].endswith(included_id))
    send("company_exclude", input={
        "project_id": exclusion_project["id"], "local_directory": str(exclusion_dir),
        "source_key": included_key, "preview_snapshot_id": dynamic_preview["snapshot_id"],
    })
    deadline = time.monotonic() + 20
    while True:
        exclusion_status = send("company_status")
        active = next(item for item in exclusion_status["company_bindings"]
                      if item["binding_id"] == exclusion_binding["binding_id"])
        if active["state"] == "active" and active["generation"] >= exclusion_binding["generation"] + 2:
            break
        assert time.monotonic() < deadline, active
        time.sleep(0.25)
    assert any(item["source_key"] == included_key for item in exclusion_status["company_exclusions"])
    assert next(item for item in exclusion_status["company_uploads"]
                if item["source_key"] == included_key)["state"] == "blocked"
    included_source.write_bytes(included_source.read_bytes() + b'{"type":"excluded_after_binding","payload":{}}\n')
    send("scan")
    assert {item["id"]: item["latest_revision_id"] for item in
            get(f"/projects/{exclusion_project['id']}/publications", token)} == before_dynamic
    late_source.write_bytes(late_source.read_bytes() + b'{"type":"other_session_followup","payload":{}}\n')
    send("scan")
    deadline = time.monotonic() + 20
    while True:
        after_dynamic = {item["id"]: item["latest_revision_id"] for item in
                         get(f"/projects/{exclusion_project['id']}/publications", token)}
        if after_dynamic != before_dynamic:
            assert len(after_dynamic) == 2
            assert sum(after_dynamic[key] != value for key, value in before_dynamic.items()) == 1
            break
        assert time.monotonic() < deadline
        time.sleep(0.25)
    included_source.unlink()
    excluded_source.unlink()
    late_source.unlink()
    reader = request("/admin/users", token, {"username": "reader"})
    request(f"/projects/{project['id']}/members", token, {"username": "reader", "role": "viewer"})
    reader_data = data.parent / "reader-client"
    reader_data.mkdir(mode=0o700)
    reader_service = subprocess.Popen(
        [str(client), "serve-local", str(reader_data)],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )
    admin_data = data
    try:
        data = reader_data
        deadline = time.monotonic() + 10
        while True:
            try:
                send("sources")
                break
            except (OSError, RuntimeError):
                assert reader_service.poll() is None and time.monotonic() < deadline
                time.sleep(0.05)
        reader_status = send("company_login", server_url=base, username="reader",
                             password=reader["initial_password"],
                             new_password="Reader-connection-test-2026")["company_status"]
        visible = send("company_projects")["company_projects"]
        assert len(visible) == 1 and visible[0]["id"] == project["id"]
        shared = send("company_publications", project_id=project["id"])["company_publications"]
        assert len(shared) == 1 and shared[0]["id"] == publication["id"]
        detail = send("company_detail", publication_id=publication["id"])["company_detail"]
        assert detail["mainline"] and detail["unknown_line_count"] == 3
        cache_objects = (cache_base / "company" / reader_status["server_instance_id"] /
                         reader_status["user_id"] / reader_status["restore_epoch"] / "objects")
        cached = list(cache_objects.iterdir())
        assert cached and all(path.stat().st_mode & 0o077 == 0 for path in cached)
        assert all(hashlib.sha256(path.read_bytes()).hexdigest() == path.name for path in cached)
        mtimes = {path.name: path.stat().st_mtime_ns for path in cached}
        assert send("company_detail", publication_id=publication["id"])["company_detail"] == detail
        assert {path.name: path.stat().st_mtime_ns for path in cache_objects.iterdir()} == mtimes
        corrupted = cached[0]
        original = corrupted.read_bytes()
        corrupted.write_bytes(b"invalid cached object")
        assert send("company_detail", publication_id=publication["id"])["company_detail"] == detail
        assert corrupted.read_bytes() == original
        online_export = data.parent / "company-formal-export"
        send("company_export", project_id=project["id"],
             publication_id=publication["id"], destination=str(online_export))
        online_manifest = json.loads((online_export / "manifest.json").read_text())
        assert online_manifest["lineage_granularity"] == "native_record"
        assert online_manifest["revisions"][0]["archive_revision_id"] == \
               get(f"/publications/{publication['id']}", token)["manifest"]["source_revision_id"]
        class RevokeDuringDownload(http.server.BaseHTTPRequestHandler):
            armed = False
            fired = False

            def log_message(self, *_):
                pass

            def do_GET(self):
                self.forward()

            def do_POST(self):
                self.forward()

            def forward(self):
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
                if "/objects/" in self.path and self.server.armed:
                    self.server.armed = False
                    self.server.fired = True
                    delete(f"/projects/{project['id']}/members/{reader['id']}", token)
                self.send_response(status)
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

        proxy = http.server.ThreadingHTTPServer(("127.0.0.1", 0), RevokeDuringDownload)
        proxy.armed = False
        proxy.fired = False
        proxy_thread = threading.Thread(target=proxy.serve_forever, daemon=True)
        proxy_thread.start()
        try:
            proxy_base = f"http://127.0.0.1:{proxy.server_address[1]}"
            send("company_login", server_url=proxy_base, username="reader",
                 password="Reader-connection-test-2026")
            assert send("company_detail", publication_id=publication["id"])["company_detail"] == detail
            assert list(cache_objects.iterdir())
            proxy.shutdown()
            proxy_thread.join(timeout=5)
            try:
                send("company_detail", publication_id=publication["id"])
                raise AssertionError("offline reader used cached company detail")
            except RuntimeError:
                assert not cache_objects.parent.exists()
            proxy_thread = threading.Thread(target=proxy.serve_forever, daemon=True)
            proxy_thread.start()
            proxy.armed = True
            interrupted = data.parent / "interrupted-company-export"
            try:
                send("company_export", project_id=project["id"],
                     publication_id=publication["id"], destination=str(interrupted))
                raise AssertionError("export finished after permission was revoked mid-download")
            except RuntimeError:
                assert proxy.fired and not interrupted.exists()
            request(f"/projects/{project['id']}/members", token,
                    {"username": "reader", "role": "viewer"})
            send("company_login", server_url=base, username="reader",
                 password="Reader-connection-test-2026")
        finally:
            proxy.shutdown()
            proxy.server_close()
            proxy_thread.join(timeout=5)
        refreshed = send("company_validate", project_id=project["id"],
                         publication_id=publication["id"])
        assert refreshed["company_publications"][0]["id"] == publication["id"]
        assert refreshed["company_detail"]["mainline"] == detail["mainline"]
        assert list(cache_objects.iterdir())
        hits = send("company_search", project_id=project["id"], query="primary")["company_search_results"]
        assert any(hit["publication_id"] == publication["id"] for hit in hits)
        delete(f"/projects/{project['id']}/members/{reader['id']}", token)
        denied_export = data.parent / "revoked-company-export"
        try:
            send("company_export", project_id=project["id"],
                 publication_id=publication["id"], destination=str(denied_export))
            raise AssertionError("revoked reader exported company data")
        except RuntimeError:
            assert not denied_export.exists()
        try:
            send("company_detail", publication_id=publication["id"])
            raise AssertionError("revoked reader still sees company detail")
        except RuntimeError:
            pass
        assert not cache_objects.parent.exists()
        try:
            send("company_validate", project_id=project["id"],
                 publication_id=publication["id"])
            raise AssertionError("revoked reader passed active-detail validation")
        except RuntimeError:
            pass
        assert send("company_projects")["company_projects"] == []
        send("company_logout")
        send("shutdown")
        reader_service.wait(timeout=5)
    finally:
        data = admin_data
        if reader_service.poll() is None:
            reader_service.terminate()
            reader_service.wait(timeout=5)
    switched = send("company_login", server_url=base, username="reader",
                    password="Reader-connection-test-2026")["company_status"]
    assert switched["user_id"] != status["user_id"]
    old = [item for item in send("company_status")["company_bindings"]
           if item["binding_id"] == binding_id]
    assert len(old) == 1 and old[0]["state"] == "suspended"
    assert send("company_projects")["company_projects"] == []
    reader_preview = send("preview_share", directory=str(project_dir))["share_preview"]
    try:
        send("company_reconfirm_share", old_binding_id=binding_id, input={
            "project_id": project["id"], "local_directory": str(project_dir),
            "history_mode": "new", "excluded_source_keys": [],
            "preview_snapshot_id": reader_preview["snapshot_id"],
        })
        raise AssertionError("another account reconfirmed the old binding")
    except RuntimeError:
        pass
    send("company_logout")
    assert send("company_status")["company_status"] is None
    try:
        send("company_projects")
        raise AssertionError("signed-out company project access succeeded")
    except RuntimeError as error:
        assert "login is required" in str(error)
    send("shutdown")
    service.wait(timeout=5)
    service = subprocess.Popen(
        [str(client), "serve-local", str(data)],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    deadline = time.monotonic() + 10
    while True:
        try:
            send("sources")
            break
        except (OSError, RuntimeError):
            assert service.poll() is None and time.monotonic() < deadline
            time.sleep(0.05)
    relogged = send("company_login", server_url=base, username="admin",
                    password=new_password)["company_status"]
    assert relogged["device_id"] == status["device_id"]
    assert next(item for item in send("company_status")["company_bindings"]
                if item["binding_id"] == binding_id)["state"] == "suspended"
    send("company_sync_now")
    assert next(item for item in send("company_status")["company_bindings"]
                if item["binding_id"] == binding_id)["state"] == "suspended"
    reconnect_preview = send("preview_share", directory=str(project_dir))["share_preview"]
    scope = {"project_id": project["id"], "local_directory": str(project_dir),
             "history_mode": "new", "excluded_source_keys": [],
             "preview_snapshot_id": "stale-preview"}
    try:
        send("company_reconfirm_share", old_binding_id=binding_id, input=scope)
        raise AssertionError("stale scope reconfirmed the old binding")
    except RuntimeError:
        pass
    assert next(item for item in send("company_status")["company_bindings"]
                if item["binding_id"] == binding_id)["state"] == "suspended"
    scope["preview_snapshot_id"] = reconnect_preview["snapshot_id"]
    reconfirmed = send("company_reconfirm_share", old_binding_id=binding_id,
                       input=scope)["company_bindings"]
    assert next(item for item in reconfirmed if item["binding_id"] == binding_id)["state"] == "cancelled"
    replacement = next(item for item in reconfirmed
                       if item["binding_id"] != binding_id
                       and item["project_id"] == project["id"]
                       and item["local_directory"] == old[0]["local_directory"]
                       and item["state"] == "active")
    assert replacement["binding_id"] != binding_id
    reconfirmed_id = "aaaaaaaa-aaaa-bbbb-cccc-00000000000a"
    reconfirmed_source = source.parent / fixture.name.replace(
        "55555555-aaaa-bbbb-cccc-000000000005", reconfirmed_id)
    raw = fixture.read_bytes().replace(
        b"55555555-aaaa-bbbb-cccc-000000000005", reconfirmed_id.encode())
    raw = raw.replace(b"/Users/tester/Github/wakefx", os.fsencode(project_dir))
    created = datetime.datetime.now(datetime.timezone.utc).isoformat(
        timespec="milliseconds").replace("+00:00", "Z")
    reconfirmed_source.write_bytes(raw.replace(b"2026-08-08T09:00:00.000Z", created.encode(), 1))
    send("scan")
    deadline = time.monotonic() + 20
    while True:
        uploads = [item for item in send("company_status")["company_uploads"]
                   if item["source_key"].endswith(reconfirmed_id)]
        if uploads and uploads[0]["state"] == "confirmed":
            assert uploads[0]["binding_id"] == replacement["binding_id"]
            break
        assert time.monotonic() < deadline, uploads
        time.sleep(0.25)
    assert any(item["source_key"].endswith(reconfirmed_id)
               for item in get(f"/projects/{project['id']}/publications", token))
    send("company_logout")
    send("shutdown")
    service.wait(timeout=5)
    print("COMPANY_CONNECTION_E2E_PASSED")
finally:
    if service.poll() is None:
        service.terminate()
        service.wait(timeout=5)
