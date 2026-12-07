"""Run both HTTP acceptance probes against disposable PostgreSQL 17 instances.

Requires a local postgres:17-alpine image. Rebuilds development binaries so
the probe never tests stale target/debug artifacts after a source edit.
No native user log is read; the archive probe uses a repository fixture.
"""

from __future__ import annotations

import json
import os
import hashlib
import shutil
import secrets
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
import uuid
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
SERVER = Path(os.environ.get("AGENT_COSPACE_SERVER_BINARY",
                     str(ROOT / "target/debug/agent-cospace-server")))
CLIENT = ROOT / "target/debug/agent-cospace-archive"
FIXTURE = (
    ROOT
    / "crates/wake-core/tests/fixtures/codex/sessions/2026/08/08"
    / "rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl"
)


def run(*args: object) -> str:
    result = subprocess.run(
        [str(arg) for arg in args],
        text=True,
        capture_output=True,
    )
    if result.returncode:
        raise RuntimeError(
            f"{Path(str(args[0])).name} failed ({result.returncode}): "
            f"{(result.stderr or result.stdout)[-1000:]}"
        )
    return result.stdout.strip()


def private_file(path: Path, value: str) -> None:
    path.write_text(value)
    path.chmod(0o600)


def free_port() -> int:
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        return sock.getsockname()[1]


def probe(base: str) -> bool:
    try:
        with urllib.request.urlopen(base + "/api/v1/info", timeout=1) as response:
            return response.status == 200
    except (OSError, urllib.error.URLError):
        return False


def api(base: str, method: str, path: str, body=None, token=None, expected=200):
    headers = {}
    if token:
        headers["Authorization"] = "Bearer " + token
    if body is not None:
        headers["Content-Type"] = "application/json"
        body = json.dumps(body).encode()
    request = urllib.request.Request(base + "/api/v1" + path, data=body,
                                     headers=headers, method=method)
    try:
        with urllib.request.urlopen(request, timeout=12) as response:
            status, data = response.status, response.read()
    except urllib.error.HTTPError as error:
        status, data = error.code, error.read()
    assert status == expected, (method, path, status, data[:300])
    return json.loads(data) if data else None


def run_case(case: str) -> None:
    if "AGENT_COSPACE_SERVER_BINARY" not in os.environ:
        run("cargo", "build", "--locked", "-p", "agent-cospace-server",
            "-p", "agent-cospace-daemon", "--bin", "agent-cospace-server",
            "--bin", "agent-cospace-archive")
    container = "agent-cospace-e2e-" + uuid.uuid4().hex[:12]
    with tempfile.TemporaryDirectory(prefix="agent-cospace-http-e2e-") as root:
        work = Path(root)
        db_password = secrets.token_urlsafe(24)
        admin_password = secrets.token_urlsafe(24)
        env_file = work / "postgres.env"
        private_file(
            env_file,
            f"POSTGRES_USER=agent_cospace\nPOSTGRES_DB=agent_cospace_dev\nPOSTGRES_PASSWORD={db_password}\n",
        )
        db_password_file = work / "db-password"
        admin_password_file = work / "admin-password"
        private_file(db_password_file, db_password)
        private_file(admin_password_file, admin_password)
        server = None
        log = None
        try:
            run(
                "docker", "run", "--rm", "-d", "--pull", "never",
                "--name", container, "--env-file", env_file,
                "-p", "127.0.0.1::5432", "postgres:17-alpine",
            )
            port = int(run("docker", "port", container, "5432/tcp").rsplit(":", 1)[1])
            deadline = time.monotonic() + 60
            while time.monotonic() < deadline:
                ready = subprocess.run(
                    ["docker", "exec", container, "pg_isready", "-h", "127.0.0.1",
                     "-U", "agent_cospace", "-d", "agent_cospace_dev"],
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                )
                if ready.returncode == 0:
                    break
                time.sleep(0.2)
            else:
                postgres_log = subprocess.run(
                    ["docker", "logs", "--tail", "30", container],
                    capture_output=True, text=True,
                )
                raise RuntimeError(
                    "disposable PostgreSQL did not become ready: "
                    + (postgres_log.stderr or postgres_log.stdout)[-1500:]
                )

            http_port = free_port()
            config = work / "server.toml"
            config.write_text(
                f"listen = {json.dumps(f'127.0.0.1:{http_port}')}\n"
                f"[database]\nhost = \"127.0.0.1\"\nport = {port}\n"
                f"name = \"agent_cospace_dev\"\nuser = \"agent_cospace\"\n"
                f"password_file = {json.dumps(str(db_password_file))}\n"
                f"[storage]\nobjects = {json.dumps(str(work / 'objects'))}\n"
                f"safety = {json.dumps(str(work / 'safety'))}\n"
            )
            if case == "attachment_policy":
                config.write_text(config.read_text() + "max_attachment_bytes = 1\n")
            if case == "company_capacity":
                config.write_text(config.read_text() +
                    "min_free_bytes = 9223372036854775807\n")
            config.chmod(0o600)
            run(SERVER, "init", "--config", config, "--admin-user", "admin",
                "--admin-password-file", admin_password_file)
            assert run(SERVER, "doctor", "--config", config) == "ready"
            log = (work / "server.log").open("w")
            server = subprocess.Popen(
                [str(SERVER), "serve", "--config", str(config)],
                stdout=log, stderr=subprocess.STDOUT,
            )
            base = f"http://127.0.0.1:{http_port}"
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                if probe(base):
                    break
                if server.poll() is not None:
                    raise RuntimeError("development server exited before HTTP readiness")
                time.sleep(0.1)
            else:
                raise RuntimeError("development server did not become ready")

            if case in ("archive_to_company", "attachment_policy"):
                result = run(
                    sys.executable, ROOT / "tests/e2e/archive_to_company.py",
                    base, admin_password_file, CLIENT, FIXTURE, work / "client",
                    *(["attachment_policy"] if case == "attachment_policy" else []),
                )
                assert result == "ARCHIVE_TO_COMPANY_E2E_PASSED", result
                # Simulate restoring database rows from before withdrawal while
                # retaining the independently mounted recovery journal. A
                # normal startup must fail closed before serving old content.
                server.terminate()
                server.wait(timeout=5)
                server = None
                run("docker", "exec", "-e", "PGPASSWORD=" + db_password,
                    container, "psql", "-U", "agent_cospace", "-d",
                    "agent_cospace_dev", "-c",
                    "UPDATE publications SET withdrawn=FALSE")
                rejected = subprocess.run(
                    [str(SERVER), "doctor", "--config", str(config)],
                    text=True, capture_output=True,
                )
                assert rejected.returncode != 0 and "recovery isolation required" in rejected.stderr
                run("docker", "exec", "-e", "PGPASSWORD=" + db_password,
                    container, "psql", "-U", "agent_cospace", "-d",
                    "agent_cospace_dev", "-c",
                    "UPDATE publications SET withdrawn=TRUE")
                journal = work / "safety/recovery-journal/withdrawals.jsonl"
                journal.unlink()
                missing = subprocess.run(
                    [str(SERVER), "doctor", "--config", str(config)],
                    text=True, capture_output=True,
                )
                assert missing.returncode != 0 and "coverage mismatch" in missing.stderr
            elif case == "server_http":
                state_file = work / "server-http-state.json"
                try:
                    result = run(
                        sys.executable, ROOT / "tests/e2e/server_http.py",
                        base, admin_password_file, work / "safety", container, db_password,
                        state_file,
                    )
                except Exception:
                    if log is not None:
                        log.flush()
                        print((work / "server.log").read_text()[-2500:], file=sys.stderr)
                    database_log = subprocess.run(
                        ["docker", "logs", "--tail", "30", container],
                        capture_output=True, text=True,
                    )
                    print(database_log.stderr[-2500:], file=sys.stderr)
                    raise
                assert result == "SERVER_HTTP_E2E_PASSED", result
                state = json.loads(state_file.read_text())
                state_file.unlink()
                publication = state["publication_id"]
                assert api(base, "GET", f"/publications/{publication}",
                           token=state["admin_token"])["id"] == publication
                server.terminate()
                server.wait(timeout=5)
                server = subprocess.Popen(
                    [str(SERVER), "serve", "--config", str(config)],
                    stdout=log, stderr=subprocess.STDOUT,
                )
                deadline = time.monotonic() + 15
                while not probe(base):
                    assert server.poll() is None and time.monotonic() < deadline
                    time.sleep(0.1)
                assert api(base, "GET", f"/publications/{publication}",
                           token=state["admin_token"])["id"] == publication
                object_request = urllib.request.Request(
                    base + f"/api/v1/publications/{publication}/objects/"
                    + state["object_hash"],
                    headers={"Authorization": "Bearer " + state["admin_token"]},
                )
                with urllib.request.urlopen(object_request, timeout=12) as response:
                    assert response.read() == bytes.fromhex(state["object_hex"])
                api(base, "GET", f"/publications/{publication}",
                    token=state["reader_token"], expected=401)
                api(base, "GET", f"/publications/{publication}",
                    token=state["outsider_token"], expected=401)
                fresh_outsider = api(base, "POST", "/auth/login", {
                    "username": "outsider", "password": "New-password-2026-outsider",
                    "device_id": state["outsider_device"]})["access_token"]
                api(base, "GET", f"/publications/{publication}",
                    token=fresh_outsider, expected=404)
                assert run(SERVER, "doctor", "--config", config) == "ready"
                server.terminate()
                server.wait(timeout=5)
                server = None
                run("docker", "exec", "-e", "PGPASSWORD=" + db_password,
                    container, "psql", "-U", "agent_cospace", "-d",
                    "agent_cospace_dev", "-c",
                    "DELETE FROM audit_events WHERE action='member.remove'")
                rejected = subprocess.run(
                    [str(SERVER), "doctor", "--config", str(config)],
                    text=True, capture_output=True,
                )
                assert rejected.returncode != 0 and "journaled access reduction" in rejected.stderr
            elif case == "capacity":
                first = api(base, "POST", "/auth/login", {
                    "username": "admin", "password": admin_password})
                new_password = "Capacity-test-password-2026"
                api(base, "POST", "/auth/change-password", {
                    "current_password": admin_password, "new_password": new_password},
                    first["access_token"], 204)
                signed = api(base, "POST", "/auth/login", {
                    "username": "admin", "password": new_password})
                device = api(base, "POST", "/devices", {"label": "capacity-test"},
                             signed["access_token"], 200)["device_id"]
                token = api(base, "POST", "/auth/login", {
                    "username": "admin", "password": new_password,
                    "device_id": device})["access_token"]
                project = api(base, "POST", "/projects", {"name": "Capacity test"},
                              token, 201)["id"]
                binding = api(base, "POST", "/bindings", {"project_id": project},
                              token, 201)
                def upload_bytes(upload_id: str, body: bytes) -> tuple[int, dict]:
                    digest = hashlib.sha256(body).hexdigest()
                    request = urllib.request.Request(
                        base + f"/api/v1/uploads/{upload_id}/objects/{digest}",
                        data=body, headers={"Authorization": "Bearer " + token}, method="PUT")
                    try:
                        with urllib.request.urlopen(request, timeout=12) as response:
                            return response.status, json.loads(response.read())
                    except urllib.error.HTTPError as error:
                        return error.code, json.loads(error.read())
                first_upload = api(base, "POST", "/uploads", {
                    "binding_id": binding["id"], "generation": binding["generation"],
                    "source_key": "codex:capacity"}, token, 201)["id"]
                raw = b'{"messages":[{"role":"user","text":"before shortage"}]}'
                digest = hashlib.sha256(raw).hexdigest()
                assert upload_bytes(first_upload, raw)[0] == 201
                manifest = {"version": 1, "archive_session_id": "capacity-session",
                            "source_revision_id": "capacity-1", "parser_version": "fixture",
                            "raw": {"sha256": digest, "size_bytes": len(raw), "chunks": [digest]},
                            "parsed": {"sha256": digest, "size_bytes": len(raw), "chunks": [digest]}}
                published = api(base, "POST", "/publications/commit", {
                    "upload_id": first_upload, "event_id": str(uuid.uuid4()),
                    "source_revision_id": "capacity-1", "source_seq": 1,
                    "title": "before shortage", "object_hashes": [digest],
                    "manifest": manifest}, token, 201)
                server.terminate()
                server.wait(timeout=5)
                server = None
                config.write_text(config.read_text() + "min_free_bytes = 9223372036854775807\n")
                server = subprocess.Popen([str(SERVER), "serve", "--config", str(config)],
                                          stdout=log, stderr=subprocess.STDOUT)
                deadline = time.monotonic() + 15
                while not probe(base):
                    assert server.poll() is None and time.monotonic() < deadline
                    time.sleep(0.1)
                assert api(base, "GET", "/info")["limits"]["min_free_bytes"] == 9223372036854775807
                try:
                    urllib.request.urlopen(base + "/health/ready", timeout=5)
                    raise AssertionError("low-space server claimed readiness")
                except urllib.error.HTTPError as error:
                    assert error.code == 503
                second_upload = api(base, "POST", "/uploads", {
                    "binding_id": binding["id"], "generation": binding["generation"],
                    "source_key": "codex:capacity"}, token, 201)["id"]
                blocked_status, blocked = upload_bytes(second_upload, b"new object after shortage")
                assert blocked_status == 507 and blocked["code"] == "insufficient_storage", blocked
                assert api(base, "GET", f"/publications/{published['publication_id']}",
                           token=token)["latest_revision_id"] == published["revision_id"]
                assert len(api(base, "GET", f"/projects/{project}/publications", token=token)) == 1
                server.terminate(); server.wait(timeout=5); server = None
                config.write_text(config.read_text().replace(
                    "min_free_bytes = 9223372036854775807",
                    "min_free_bytes = 1\nmax_object_bytes = 16"))
                server = subprocess.Popen([str(SERVER), "serve", "--config", str(config)],
                                          stdout=log, stderr=subprocess.STDOUT)
                deadline = time.monotonic() + 15
                while not probe(base):
                    assert server.poll() is None and time.monotonic() < deadline
                    time.sleep(0.1)
                assert api(base, "GET", "/info")["limits"]["max_object_bytes"] == 16
                too_large = b"x" * 17
                too_large_hash = hashlib.sha256(too_large).hexdigest()
                request = urllib.request.Request(
                    base + f"/api/v1/uploads/{second_upload}/objects/{too_large_hash}",
                    data=too_large,
                    headers={"Authorization": "Bearer " + token}, method="PUT")
                try:
                    urllib.request.urlopen(request, timeout=12)
                    raise AssertionError("configured object cap was ignored")
                except urllib.error.HTTPError as error:
                    assert error.code == 413
                metadata_request = urllib.request.Request(
                    base + "/api/v1/projects",
                    data=json.dumps({"name": "x" * (8 * 1024 * 1024)}).encode(),
                    headers={"Authorization": "Bearer " + token,
                             "Content-Type": "application/json"},
                    method="POST")
                try:
                    urllib.request.urlopen(metadata_request, timeout=20)
                    raise AssertionError("metadata body cap was ignored")
                except urllib.error.HTTPError as error:
                    assert error.code == 413
                server.terminate(); server.wait(timeout=5); server = None
                config.write_text(config.read_text().replace(
                    "max_object_bytes = 16",
                    "max_object_bytes = 1024\nmax_attachment_bytes = 1"))
                server = subprocess.Popen([str(SERVER), "serve", "--config", str(config)],
                                          stdout=log, stderr=subprocess.STDOUT)
                deadline = time.monotonic() + 15
                while not probe(base):
                    assert server.poll() is None and time.monotonic() < deadline
                    time.sleep(0.1)
                assert api(base, "GET", "/info")["limits"]["max_attachment_bytes"] == 1
                native = b'{"source":"attachment-policy"}'
                oversized_parsed = json.dumps({"mainline":[{"images":[
                    {"bytes":[1,2],"media_type":"image/png"}]}],
                    "attachment_diagnostics":{"unavailable":0}}).encode()
                def put(upload_id: str, content: bytes):
                    object_hash = hashlib.sha256(content).hexdigest()
                    request = urllib.request.Request(
                        base + f"/api/v1/uploads/{upload_id}/objects/{object_hash}",
                        data=content,
                        headers={"Authorization": "Bearer " + token}, method="PUT")
                    with urllib.request.urlopen(request, timeout=12) as response:
                        assert response.status in (200, 201)
                    return object_hash
                def attachment_manifest(parsed_bytes: bytes):
                    raw_hash = hashlib.sha256(native).hexdigest()
                    parsed_hash = hashlib.sha256(parsed_bytes).hexdigest()
                    return {"version":1,"archive_session_id":"attachment-policy",
                        "source_revision_id":"attachment-policy-1",
                        "parser_version":"fixture",
                        "raw":{"sha256":raw_hash,"size_bytes":len(native),
                               "chunks":[raw_hash]},
                        "parsed":{"sha256":parsed_hash,
                                  "size_bytes":len(parsed_bytes),
                                  "chunks":[parsed_hash]}}
                blocked_upload = api(base, "POST", "/uploads", {
                    "binding_id": binding["id"], "generation": binding["generation"],
                    "source_key": "codex:attachment-policy"}, token, 201)["id"]
                raw_hash = put(blocked_upload, native)
                large_parsed_hash = put(blocked_upload, oversized_parsed)
                denied = api(base, "POST", "/publications/commit", {
                    "upload_id":blocked_upload, "event_id":str(uuid.uuid4()),
                    "source_revision_id":"attachment-policy-1", "source_seq":1,
                    "title":"Attachment policy", "object_hashes":[raw_hash,large_parsed_hash],
                    "manifest":attachment_manifest(oversized_parsed)}, token, 413)
                assert denied["code"] == "attachment_too_large"
                projected = json.dumps({"mainline":[{"images":[]}],
                    "attachment_diagnostics":{"unavailable":0,
                                               "policy_excluded":1}}).encode()
                allowed_upload = api(base, "POST", "/uploads", {
                    "binding_id": binding["id"], "generation": binding["generation"],
                    "source_key": "codex:attachment-policy"}, token, 201)["id"]
                put(allowed_upload, native)
                parsed_hash = put(allowed_upload, projected)
                accepted = api(base, "POST", "/publications/commit", {
                    "upload_id":allowed_upload, "event_id":str(uuid.uuid4()),
                    "source_revision_id":"attachment-policy-1", "source_seq":1,
                    "title":"Attachment policy",
                    "object_hashes":[raw_hash,parsed_hash],
                    "manifest":attachment_manifest(projected)}, token, 201)
                readback = api(base, "GET", f"/publications/{accepted['publication_id']}/objects/{parsed_hash}",
                               token=token)
                assert readback["attachment_diagnostics"]["policy_excluded"] == 1
                assert readback["mainline"][0]["images"] == []
                result = "CAPACITY_E2E_PASSED"
            elif case in ("company_connection", "company_capacity", "company_epoch_freeze", "company_archive_reconfirm"):
                result = run(
                    sys.executable, ROOT / "tests/e2e/company_connection.py",
                    base, admin_password_file, CLIENT, work / "client", FIXTURE,
                    *(["capacity"] if case == "company_capacity" else
                      ["epoch_freeze", SERVER, config, container, db_password, server.pid]
                      if case == "company_epoch_freeze" else
                      ["archive_reconfirm"] if case == "company_archive_reconfirm" else []),
                )
                assert result == ("COMPANY_CAPACITY_E2E_PASSED"
                                  if case == "company_capacity"
                                  else "COMPANY_EPOCH_FREEZE_E2E_PASSED"
                                  if case == "company_epoch_freeze"
                                  else "COMPANY_ARCHIVE_RECONFIRM_E2E_PASSED"
                                  if case == "company_archive_reconfirm"
                                  else "COMPANY_CONNECTION_E2E_PASSED"), result
            elif case == "company_queue_faults":
                result = run(
                    sys.executable, ROOT / "tests/e2e/company_queue_faults.py",
                    base, admin_password_file, CLIENT, work / "client", FIXTURE,
                )
                assert result == "COMPANY_QUEUE_FAULTS_E2E_PASSED", result
            elif case == "relocate_db":
                initial = api(base, "POST", "/auth/login", {
                    "username": "admin", "password": admin_password})["access_token"]
                password = "Relocation-admin-password-2026"
                api(base, "POST", "/auth/change-password", {
                    "current_password": admin_password, "new_password": password}, initial, 204)
                temporary = api(base, "POST", "/auth/login", {
                    "username": "admin", "password": password})["access_token"]
                device = api(base, "POST", "/devices", {"label": "relocation-test"},
                             temporary)["device_id"]
                token = api(base, "POST", "/auth/login", {
                    "username": "admin", "password": password,
                    "device_id": device})["access_token"]
                project = api(base, "POST", "/projects", {
                    "name": "Relocation verification"}, token, 201)["id"]
                member = api(base, "POST", "/admin/users", {
                    "username": "relocation-reader"}, token, 201)
                api(base, "POST", f"/projects/{project}/members", {
                    "username": "relocation-reader", "role": "viewer"}, token, 201)
                binding = api(base, "POST", "/bindings", {
                    "project_id": project}, token, 201)
                raw = b'{"native":"relocation","text":"persisted"}'
                digest = hashlib.sha256(raw).hexdigest()
                upload = api(base, "POST", "/uploads", {
                    "binding_id": binding["id"], "generation": binding["generation"],
                    "source_key": "codex:relocation-test"}, token, 201)["id"]
                request = urllib.request.Request(
                    base + f"/api/v1/uploads/{upload}/objects/{digest}",
                    data=raw, headers={"Authorization": "Bearer " + token}, method="PUT")
                with urllib.request.urlopen(request) as response:
                    assert response.status in (200, 201)
                stream = {"sha256": digest, "size_bytes": len(raw), "chunks": [digest]}
                manifest = {"version": 1, "archive_session_id": "relocate-session",
                    "source_revision_id": "relocate-revision", "parser_version": "fixture-1",
                    "raw": stream, "parsed": stream}
                published = api(base, "POST", "/publications/commit", {
                    "upload_id": upload, "event_id": str(uuid.uuid4()),
                    "source_revision_id": "relocate-revision", "source_seq": 1,
                    "title": "Relocation fixture", "object_hashes": [digest],
                    "manifest": manifest}, token, 201)["publication_id"]
                second_upload = api(base, "POST", "/uploads", {
                    "binding_id": binding["id"], "generation": binding["generation"],
                    "source_key": "codex:relocation-active"}, token, 201)["id"]
                second_request = urllib.request.Request(
                    base + f"/api/v1/uploads/{second_upload}/objects/{digest}",
                    data=raw, headers={"Authorization": "Bearer " + token},
                    method="PUT")
                with urllib.request.urlopen(second_request) as response:
                    assert response.status in (200, 201)
                active_publication = api(base, "POST", "/publications/commit", {
                    "upload_id": second_upload, "event_id": str(uuid.uuid4()),
                    "source_revision_id": "relocate-active-revision",
                    "source_seq": 1, "title": "Active after relocation",
                    "object_hashes": [digest],
                    "manifest": {**manifest, "source_revision_id":
                        "relocate-active-revision"}}, token, 201)["publication_id"]
                api(base, "POST", f"/publications/{published}/withdraw",
                    {"operation_id": str(uuid.uuid4())}, token, 204)
                api(base, "DELETE", f"/projects/{project}/members/{member['id']}",
                    {"operation_id": str(uuid.uuid4())}, token, 204)
                old_info = api(base, "GET", "/info")
                old_cursor = api(base, "GET", "/sync/pull", token=token)["next_cursor"]
                server.terminate(); server.wait(timeout=5); server = None
                alias = work / "same-database-new-address.toml"
                alias.write_text(config.read_text().replace(
                    'host = "127.0.0.1"', 'host = "localhost"'))
                alias.chmod(0o600)
                assert run(SERVER, "doctor", "--config", alias) == "ready"
                bridge = ROOT / "tests/e2e/pg_docker_bridge.py"
                bridge.chmod(0o755)
                for name in ("pg_dump", "pg_restore"):
                    (work / name).symlink_to(bridge)
                os.environ["AGENT_COSPACE_PG_CONTAINER"] = container
                os.environ["AGENT_COSPACE_PG_DUMP"] = str(work / "pg_dump")
                os.environ["AGENT_COSPACE_PG_RESTORE"] = str(work / "pg_restore")
                pointer = work / "active-config.json"
                relocated_password = "Relocated-admin-password-2026"
                relocated_password_file = work / "relocated-admin-password"
                private_file(relocated_password_file, relocated_password)
                def target_config(name: str) -> Path:
                    run("docker", "exec", "-e", "PGPASSWORD=" + db_password,
                        container, "createdb", "-U", "agent_cospace", name)
                    path = work / f"{name}.toml"
                    path.write_text(
                        f"listen = {json.dumps(f'127.0.0.1:{free_port()}')}\n"
                        f"[database]\nhost = \"127.0.0.1\"\nport = {port}\n"
                        f"name = \"{name}\"\nuser = \"agent_cospace\"\n"
                        f"password_file = {json.dumps(str(db_password_file))}\n"
                        f"[storage]\nobjects = {json.dumps(str(work / (name + '-objects')))}\n"
                        f"safety = {json.dumps(str(work / (name + '-safety')))}\n")
                    path.chmod(0o600)
                    return path
                interrupted_target = target_config("agent_cospace_interrupted")
                empty_target = subprocess.run([str(SERVER), "doctor", "--config",
                    str(interrupted_target)], text=True, capture_output=True)
                assert empty_target.returncode != 0
                nested_target = work / "nested-target.toml"
                nested_safety = work / "safety" / "nested-target"
                nested_target.write_text(interrupted_target.read_text().replace(
                    str(work / "agent_cospace_interrupted-safety"),
                    str(nested_safety)))
                nested_target.chmod(0o600)
                assert str(nested_safety) in nested_target.read_text()
                nested_attempt = subprocess.run([str(SERVER), "relocate-db",
                    "--from-config", str(config), "--to-config", str(nested_target),
                    "--active-config", str(pointer), "--backup",
                    str(work / "nested-backup"), "--admin-user", "admin",
                    "--admin-password-file", str(relocated_password_file)],
                    text=True, capture_output=True)
                assert nested_attempt.returncode != 0
                assert "roots must be independent" in nested_attempt.stderr
                assert not nested_safety.exists() and not pointer.exists()
                args = [str(SERVER), "relocate-db", "--from-config", str(config),
                    "--to-config", str(interrupted_target), "--active-config",
                    str(pointer), "--backup", str(work / "interrupted-backup"),
                    "--admin-user", "admin", "--admin-password-file",
                    str(relocated_password_file)]
                interrupted = subprocess.run(args, env={
                    **os.environ, "AGENT_COSPACE_TEST_DB_RELOCATE_EXIT_AT": "fenced"},
                    text=True, capture_output=True)
                assert interrupted.returncode == 91, interrupted.stderr
                assert Path(json.loads(pointer.read_text())["selected_config"]).resolve() == config.resolve()
                assert run(SERVER, "doctor", "--config", config) == "ready"
                target_denied = subprocess.run([str(SERVER), "doctor", "--config",
                    str(interrupted_target)], text=True, capture_output=True)
                assert target_denied.returncode != 0 and "waiting for relocation" in target_denied.stderr
                target = target_config("agent_cospace_relocated")
                time.sleep(1)
                switched = subprocess.run([str(SERVER), "relocate-db",
                    "--from-config", str(config), "--to-config", str(target),
                    "--active-config", str(pointer), "--backup",
                    str(work / "relocation-backup"), "--admin-user", "admin",
                    "--admin-password-file", str(relocated_password_file)],
                    env={**os.environ, "AGENT_COSPACE_TEST_DB_RELOCATE_EXIT_AT": "switched"},
                    text=True, capture_output=True)
                assert switched.returncode == 91, switched.stderr
                assert Path(json.loads(pointer.read_text())["selected_config"]).resolve() == target.resolve()
                old_denied = subprocess.run([str(SERVER), "doctor", "--config",
                    str(config)], text=True, capture_output=True)
                assert old_denied.returncode != 0 and "fenced" in old_denied.stderr
                new_denied = subprocess.run([str(SERVER), "doctor",
                    "--active-config", str(pointer)], text=True, capture_output=True)
                assert new_denied.returncode != 0 and "finalization" in new_denied.stderr
                run(SERVER, "relocate-db-finalize", "--from-config", config,
                    "--to-config", target, "--active-config", pointer)
                assert run(SERVER, "doctor", "--active-config", pointer) == "ready"
                target_listen = target.read_text().split('listen = "')[1].split('"')[0]
                target_base = "http://" + target_listen
                server = subprocess.Popen([str(SERVER), "serve", "--active-config",
                    str(pointer)], stdout=log, stderr=subprocess.STDOUT)
                deadline = time.monotonic() + 15
                while not probe(target_base):
                    assert server.poll() is None and time.monotonic() < deadline
                    time.sleep(0.1)
                duplicate_writer = subprocess.run(
                    [str(SERVER), "serve", "--config", str(target)],
                    text=True, capture_output=True, timeout=8)
                assert duplicate_writer.returncode != 0
                assert "writer lease" in duplicate_writer.stderr
                new_info = api(target_base, "GET", "/info")
                assert new_info["server_instance_id"] == old_info["server_instance_id"]
                assert new_info["restore_epoch"] != old_info["restore_epoch"]
                api(target_base, "POST", "/auth/login", {
                    "username": "admin", "password": password}, expected=401)
                fresh = api(target_base, "POST", "/auth/login", {
                    "username": "admin", "password": relocated_password})["access_token"]
                new_device = api(target_base, "POST", "/devices", {
                    "label": "after-relocation"}, fresh)["device_id"]
                fresh = api(target_base, "POST", "/auth/login", {
                    "username": "admin", "password": relocated_password,
                    "device_id": new_device})["access_token"]
                pull = api(target_base, "GET", "/sync/pull?cursor=" + old_cursor,
                    token=fresh)
                assert pull["resync_required"] and pull["reason"] == "restore_epoch_changed"
                members = api(target_base, "GET", f"/projects/{project}/members",
                    token=fresh)
                assert all(row["user_id"] != member["id"] for row in members)
                api(target_base, "GET", f"/publications/{published}",
                    token=fresh, expected=404)
                detail = api(target_base, "GET",
                    f"/publications/{active_publication}", token=fresh)
                assert detail["title"] == "Active after relocation"
                assert len(api(target_base, "GET", f"/projects/{project}/publications",
                    token=fresh)) == 1
                receipts = run("docker", "exec", "-e", "PGPASSWORD=" + db_password,
                    container, "psql", "-U", "agent_cospace", "-d",
                    "agent_cospace_relocated", "-Atc",
                    "SELECT count(*) FROM event_receipts")
                assert int(receipts) >= 2
                result = "RELOCATE_DB_E2E_PASSED"
            elif case in ("wake_gui", "wake_gui_reshare", "wake_gui_manual", "wake_gui_exclude", "wake_gui_cancel", "wake_gui_local_delete", "wake_gui_cross_project", "wake_gui_archive_reconfirm", "wake_gui_cache_revoke"):
                context = work / "gui-context.json"
                print("GUI_CONTEXT_PATH=" + str(context), flush=True)
                result = run(
                    sys.executable, ROOT / "tests/e2e/wake_gui.py",
                    base, admin_password_file, CLIENT, FIXTURE, work / "client", context,
                    "reshare" if case == "wake_gui_reshare" else
                    "manual" if case == "wake_gui_manual" else
                    "exclude" if case == "wake_gui_exclude" else
                    "cancel" if case == "wake_gui_cancel" else
                    "local_delete" if case == "wake_gui_local_delete" else
                    "archive_reconfirm" if case == "wake_gui_archive_reconfirm" else
                    "cache_revoke" if case == "wake_gui_cache_revoke" else
                    "cross_project" if case == "wake_gui_cross_project" else "standard",
                )
                assert result == "WAKE_GUI_E2E_PASSED", result
            elif case == "recovery":
                initial = api(base, "POST", "/auth/login", {
                    "username": "admin", "password": admin_password}, expected=200)["access_token"]
                password = "Recovered-admin-password-2026"
                api(base, "POST", "/auth/change-password", {
                    "current_password": admin_password, "new_password": password}, initial, 204)
                temporary = api(base, "POST", "/auth/login", {
                    "username": "admin", "password": password})["access_token"]
                device = api(base, "POST", "/devices", {"label": "recovery-test"}, temporary)["device_id"]
                admin = api(base, "POST", "/auth/login", {
                    "username": "admin", "password": password, "device_id": device})["access_token"]
                project = api(base, "POST", "/projects", {"name": "Restore verification"}, admin, 201)["id"]
                reader = api(base, "POST", "/admin/users", {"username": "restore-reader"}, admin, 201)
                reader_initial = reader["initial_password"]
                reader_first = api(base, "POST", "/auth/login", {
                    "username": "restore-reader", "password": reader_initial})["access_token"]
                reader_password = "Restore-reader-password-2026"
                api(base, "POST", "/auth/change-password", {
                    "current_password": reader_initial, "new_password": reader_password}, reader_first, 204)
                reader_temp = api(base, "POST", "/auth/login", {
                    "username": "restore-reader", "password": reader_password})["access_token"]
                reader_device = api(base, "POST", "/devices", {"label": "reader-recovery"}, reader_temp)["device_id"]
                reader_token = api(base, "POST", "/auth/login", {
                    "username": "restore-reader", "password": reader_password,
                    "device_id": reader_device})["access_token"]
                api(base, "POST", f"/projects/{project}/members", {
                    "username": "restore-reader", "role": "viewer"}, admin, 201)
                binding = api(base, "POST", "/bindings", {"project_id": project}, admin, 201)
                raw = b'{"native":"restore","text":"secret before withdrawal"}'
                digest = hashlib.sha256(raw).hexdigest()
                upload = api(base, "POST", "/uploads", {
                    "binding_id": binding["id"], "generation": binding["generation"],
                    "source_key": "codex:recovery-test"}, admin, 201)["id"]
                request = urllib.request.Request(base + f"/api/v1/uploads/{upload}/objects/{digest}",
                    data=raw, headers={"Authorization": "Bearer " + admin}, method="PUT")
                with urllib.request.urlopen(request) as response:
                    assert response.status in (200, 201)
                stream = {"sha256": digest, "size_bytes": len(raw), "chunks": [digest]}
                manifest = {"version": 1, "archive_session_id": "restore-session",
                    "source_revision_id": "restore-revision", "parser_version": "fixture-1",
                    "raw": stream, "parsed": stream}
                commit_body = {
                    "upload_id": upload, "event_id": str(uuid.uuid4()),
                    "source_revision_id": "restore-revision", "source_seq": 1,
                    "title": "Restore fixture", "object_hashes": [digest],
                    "manifest": manifest}
                publication = api(base, "POST", "/publications/commit",
                    commit_body, admin, 201)["publication_id"]
                pre_restore_cursor = api(base, "GET", "/sync/pull", token=admin)["next_cursor"]
                server.terminate(); server.wait(timeout=5); server = None
                bridge = ROOT / "tests/e2e/pg_docker_bridge.py"
                bridge.chmod(0o755)
                for name in ("pg_dump", "pg_restore"):
                    (work / name).symlink_to(bridge)
                os.environ["AGENT_COSPACE_PG_CONTAINER"] = container
                os.environ["AGENT_COSPACE_PG_DUMP"] = str(work / "pg_dump")
                os.environ["AGENT_COSPACE_PG_RESTORE"] = str(work / "pg_restore")
                backup = work / "backup"
                run(SERVER, "backup", "--config", config, "--output", backup)
                server = subprocess.Popen([str(SERVER), "serve", "--config", str(config)],
                    stdout=log, stderr=subprocess.STDOUT)
                deadline = time.monotonic() + 15
                while not probe(base):
                    assert server.poll() is None, "server failed to restart after backup"
                    assert time.monotonic() < deadline, "server restart timed out"
                    time.sleep(0.1)
                api(base, "POST", f"/publications/{publication}/withdraw",
                    {"operation_id": str(uuid.uuid4())}, admin, 204)
                api(base, "DELETE", f"/projects/{project}/members/{reader['id']}",
                    {"operation_id": str(uuid.uuid4())}, admin, 204)
                reader_new_password = "Restore-reader-rotated-2026"
                api(base, "POST", "/auth/change-password", {
                    "current_password": reader_password, "new_password": reader_new_password},
                    reader_token, 204)
                api(base, "POST", f"/devices/{device}/revoke", token=admin, expected=204)
                server.terminate(); server.wait(timeout=5); server = None
                run("docker", "exec", "-e", "PGPASSWORD=" + db_password, container,
                    "createdb", "-U", "agent_cospace", "agent_cospace_restore")
                restore_port = free_port()
                restore_config = work / "restore.toml"
                restore_config.write_text(
                    f"listen = {json.dumps(f'127.0.0.1:{restore_port}')}\n"
                    f"[database]\nhost = \"127.0.0.1\"\nport = {port}\n"
                    f"name = \"agent_cospace_restore\"\nuser = \"agent_cospace\"\n"
                    f"password_file = {json.dumps(str(db_password_file))}\n"
                    f"[storage]\nobjects = {json.dumps(str(work / 'restored-objects'))}\n"
                    f"safety = {json.dumps(str(work / 'safety'))}\n")
                restore_config.chmod(0o600)
                gap_safety = work / "gap-safety"
                shutil.copytree(work / "safety", gap_safety)
                (gap_safety / "recovery-journal/withdrawals.jsonl").unlink()
                gap_config = work / "gap-restore.toml"
                gap_config.write_text(restore_config.read_text().replace(
                    str(work / "safety"), str(gap_safety)))
                gap_config.chmod(0o600)
                gap = subprocess.run([str(SERVER), "restore", "--config", str(gap_config),
                    "--backup", str(backup)], text=True, capture_output=True)
                assert gap.returncode != 0 and "coverage mismatch" in gap.stderr
                assert not (gap_safety / "restore-quarantine.json").exists()
                run(SERVER, "restore", "--config", restore_config, "--backup", backup)
                status = json.loads(run(SERVER, "recovery-status", "--config", restore_config,
                    "--backup", backup))
                assert status["recovery_isolated"] and status["pending_safety_records"] == 4
                isolated = subprocess.Popen([str(SERVER), "serve", "--config", str(restore_config)],
                    stdout=log, stderr=subprocess.STDOUT)
                restore_base = f"http://127.0.0.1:{restore_port}"
                deadline = time.monotonic() + 15
                while not probe(restore_base):
                    assert isolated.poll() is None, "isolated server failed to start"
                    assert time.monotonic() < deadline, "isolated server start timed out"
                    time.sleep(0.1)
                assert api(restore_base, "GET", "/info")["recovery_isolated"]
                api(restore_base, "GET", f"/publications/{publication}", expected=503)
                api(restore_base, "POST", "/auth/login", {
                    "username": "admin", "password": password}, expected=503)
                isolated.terminate(); isolated.wait(timeout=5)
                rejected = subprocess.run([str(SERVER), "recovery-release", "--config",
                    str(restore_config), "--backup", str(backup)], text=True, capture_output=True)
                assert rejected.returncode != 0 and "replay" in rejected.stderr
                run(SERVER, "recovery-replay", "--config", restore_config, "--backup", backup)
                reset_password = "Locally-reset-admin-password-2026"
                reset_file = work / "reset-admin-password"
                reset_file.write_text(reset_password)
                reset_file.chmod(0o600)
                reset_args = [str(SERVER), "recovery-reset-admin", "--config",
                    str(restore_config), "--admin-user", "admin",
                    "--admin-password-file", str(reset_file)]
                missing_confirmation = subprocess.run(reset_args,
                    text=True, capture_output=True)
                assert missing_confirmation.returncode != 0 and \
                    "--confirm-isolated-reset" in missing_confirmation.stderr
                run(*(reset_args + ["--confirm-isolated-reset"]))
                run(SERVER, "recovery-release", "--config", restore_config, "--backup", backup)
                assert run(SERVER, "doctor", "--config", restore_config) == "ready"
                server = subprocess.Popen([str(SERVER), "serve", "--config", str(restore_config)],
                    stdout=log, stderr=subprocess.STDOUT)
                deadline = time.monotonic() + 15
                while not probe(restore_base):
                    assert server.poll() is None, "released server failed to start"
                    assert time.monotonic() < deadline, "released server start timed out"
                    time.sleep(0.1)
                assert not api(restore_base, "GET", "/info")["recovery_isolated"]
                api(restore_base, "GET", "/projects", token=admin, expected=401)
                api(restore_base, "POST", "/auth/login", {
                    "username": "admin", "password": password}, expected=401)
                fresh = api(restore_base, "POST", "/auth/login", {
                    "username": "admin", "password": reset_password})["access_token"]
                new_device = api(restore_base, "POST", "/devices", {
                    "label": "after recovery"}, fresh)["device_id"]
                fresh = api(restore_base, "POST", "/auth/login", {
                    "username": "admin", "password": reset_password,
                    "device_id": new_device})["access_token"]
                restored_pull = api(restore_base, "GET",
                    "/sync/pull?cursor=" + pre_restore_cursor, token=fresh)
                assert restored_pull["resync_required"] and \
                    restored_pull["reason"] == "restore_epoch_changed"
                api(restore_base, "GET", f"/publications/{publication}", token=fresh, expected=404)
                api(restore_base, "POST", "/publications/commit", commit_body,
                    fresh, expected=409)
                api(restore_base, "POST", "/uploads", {
                    "binding_id": binding["id"], "generation": binding["generation"],
                    "source_key": "codex:recovery-test"}, fresh, expected=403)
                new_binding = api(restore_base, "POST", "/bindings", {
                    "project_id": project}, fresh, 201)
                new_upload = api(restore_base, "POST", "/uploads", {
                    "binding_id": new_binding["id"],
                    "generation": new_binding["generation"],
                    "source_key": "codex:recovery-test"}, fresh, 201)["id"]
                new_request = urllib.request.Request(
                    restore_base + f"/api/v1/uploads/{new_upload}/objects/{digest}",
                    data=raw, headers={"Authorization": "Bearer " + fresh}, method="PUT")
                with urllib.request.urlopen(new_request) as response:
                    assert response.status in (200, 201)
                reshared = api(restore_base, "POST", "/publications/commit", {
                    **commit_body, "upload_id": new_upload,
                    "event_id": str(uuid.uuid4()),
                    "source_revision_id": "restore-revision-2", "source_seq": 2,
                    "manifest": {**manifest, "source_revision_id": "restore-revision-2"},
                    "reshare_confirmed": True}, fresh, 201)["publication_id"]
                assert reshared != publication
                members = api(restore_base, "GET", f"/projects/{project}/members", token=fresh)
                assert all(item["user_id"] != reader["id"] for item in members)
                api(restore_base, "POST", "/auth/login", {
                    "username": "restore-reader", "password": reader_new_password}, expected=401)
                api(restore_base, "POST", f"/admin/users/{reader['id']}/state", {
                    "enabled": True, "operation_id": str(uuid.uuid4())}, fresh, 409)
                reset_reader = api(restore_base, "POST",
                    f"/admin/users/{reader['id']}/reset-password", {
                        "operation_id": str(uuid.uuid4())}, fresh)["initial_password"]
                api(restore_base, "POST", f"/admin/users/{reader['id']}/state", {
                    "enabled": True, "operation_id": str(uuid.uuid4())}, fresh)
                api(restore_base, "POST", "/auth/login", {
                    "username": "restore-reader", "password": reader_password}, expected=401)
                reader_reset_login = api(restore_base, "POST", "/auth/login", {
                    "username": "restore-reader", "password": reset_reader})
                assert reader_reset_login["must_change_password"]
                api(restore_base, "POST", "/auth/change-password", {
                    "current_password": reset_reader,
                    "new_password": "Reader-after-safe-reset-2026"},
                    reader_reset_login["access_token"], 204)
                old = api(restore_base, "POST", "/auth/login", {
                    "username": "admin", "password": reset_password, "device_id": device}, expected=401)
                assert old is not None
                result = "RECOVERY_E2E_PASSED"
            else:
                raise ValueError(case)
            print(result)
        finally:
            if server is not None:
                server.terminate()
                try:
                    server.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    server.kill()
                    server.wait(timeout=5)
            if log is not None:
                log.close()
            subprocess.run(
                ["docker", "rm", "-f", container],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            )


if __name__ == "__main__":
    if not (SERVER.is_file() and CLIENT.is_file() and FIXTURE.is_file()):
        raise SystemExit("build the server and archive client before running")
    for selected in sys.argv[1:] or ("archive_to_company", "server_http"):
        run_case(selected)
