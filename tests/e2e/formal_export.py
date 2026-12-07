"""Verify formal export lineage from committed bytes for all four source adapters."""
import hashlib
import json
import shutil
import sqlite3
import subprocess
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
CLIENT = ROOT / "target/debug/agent-cospace-archive"


def run(*args):
    result = subprocess.run([str(x) for x in args], text=True, capture_output=True)
    assert result.returncode == 0, (args, result.stderr[-1000:])
    return result.stdout.strip()


def open_code_fixture(path):
    db = sqlite3.connect(path)
    db.executescript('''
        CREATE TABLE session (id TEXT PRIMARY KEY, directory TEXT, title TEXT,
            time_created INTEGER, time_updated INTEGER);
        CREATE TABLE message (id TEXT PRIMARY KEY, session_id TEXT, time_created INTEGER, data TEXT);
        CREATE TABLE part (id TEXT PRIMARY KEY, message_id TEXT, session_id TEXT, data TEXT);
        INSERT INTO session VALUES ('ses_formal','/tmp/formal','Formal fixture',1789000000000,1789000003000);
        INSERT INTO message VALUES ('m1','ses_formal',1789000001000,
            '{"role":"user","time":{"created":1789000001000}}');
        INSERT INTO part VALUES ('p1','m1','ses_formal',
            '{"type":"text","text":"Explain the first result"}');
        INSERT INTO message VALUES ('m2','ses_formal',1789000002000,
            '{"role":"assistant","time":{"created":1789000002000}}');
        INSERT INTO part VALUES ('p2','m2','ses_formal',
            '{"type":"text","text":"The result is ready."}');
        INSERT INTO part VALUES ('p3','m2','ses_formal',
            '{"type":"future-part","opaque":"keep this exact source row"}');
    ''')
    db.close()


def verify_export(folder, expected_branch=False):
    manifest = json.loads((folder / "manifest.json").read_text())
    assert manifest["format"] == "agent-cospace-dataset-v1"
    assert manifest["lineage_granularity"] == "native_record"
    revision = folder / "revision-000001"
    original = (revision / "raw.bin").read_bytes()
    objects = {hashlib.sha256(original).hexdigest(): original}
    for side in manifest["revisions"][0]["sidechain_objects"]:
        raw = (revision / side["path"]).read_bytes()
        assert hashlib.sha256(raw).hexdigest() == side["sha256"]
        objects[side["sha256"]] = raw
    rows = [json.loads(line) for line in (revision / "messages.jsonl").read_text().splitlines()]
    assert any(row.get("role") == "user" for row in rows)
    unknown = [row for row in rows if row.get("role") == "unknown"]
    assert len(unknown) == manifest["revisions"][0]["unknown_line_count"]
    if expected_branch:
        assert any(row.get("branch_id", "").startswith("sidechain:") for row in rows)
    branch_orders = {}
    for row in rows:
        order = (row["native_order"], row.get("native_suborder", 0))
        branch = row["branch_id"]
        assert order >= branch_orders.get(branch, (-1, -1)), (branch, order)
        branch_orders[branch] = order
        if row.get("role") == "unknown":
            assert row["kind"] == "unmapped_native_event"
            assert len(row["source_refs"]) == 1
        assert row["source_refs"], row.get("message_id")
        referenced_native = []
        for ref in row["source_refs"]:
            raw = objects[ref["object_id"]]
            if "byte_start" in ref:
                exact = raw[ref["byte_start"]:ref["byte_end"]]
                try:
                    event = json.loads(exact)
                except json.JSONDecodeError:
                    assert row.get("role") == "unknown" and exact.strip()
                    continue
                referenced_native.append(event)
                if ref.get("event_key"):
                    assert ref["event_key"] in (event.get("id"), event.get("uuid"),
                                                  event.get("payload", {}).get("id"))
            else:
                snapshot = json.loads(raw)
                matching = [item for item in snapshot["tables"][ref["table"]]
                            if str(item.get("id", item.get("__rowid"))) == ref["record_key"]]
                assert matching
                if row.get("role") == "unknown":
                    assert ref["record_key"] == str(matching[0].get("id", matching[0].get("__rowid")))
                referenced_native.extend(matching)
        for call in row.get("tool_calls", []):
            if call.get("id"):
                assert call["id"] in json.dumps(referenced_native)
    turns = [json.loads(line) for line in (revision / "turns.jsonl").read_text().splitlines()]
    for turn in turns:
        assert turn["feedback_interpretation"] == "unclassified"
        if turn["final_response_detection"] == "native_confirmed":
            assert turn["final_response_message_ids"]
            assert not turn["candidate_response_message_ids"]
        else:
            assert not turn["final_response_message_ids"]
    return rows, turns


with tempfile.TemporaryDirectory(prefix="agent-cospace-formal-") as temp:
    work = Path(temp)
    cases = [
        ("codex", ROOT / "crates/wake-core/tests/fixtures/codex",
         "sessions/2026/08/08/rollout-2026-08-08T09-00-00-55555555-aaaa-bbbb-cccc-000000000005.jsonl", False),
        ("claude-code", ROOT / "crates/wake-core/tests/fixtures/claude",
         "projects/-Users-tester-Github-wakefx/11111111-aaaa-bbbb-cccc-000000000001.jsonl", True),
        ("workbuddy", ROOT / "crates/wake-core/tests/fixtures/codebuddy",
         "projects/Users-fixture-src-wakefx/cb000001-aaaa-bbbb-cccc-000000000001.jsonl", True),
    ]
    for agent, fixture_root, relative, branch in cases:
        root = work / f"{agent}-source"
        shutil.copytree(fixture_root, root)
        native = root / relative
        lines = native.read_bytes().splitlines(keepends=True)
        lines.insert(1, json.dumps({"type": "future_wire_event", "payload": {"marker": agent}}).encode() + b"\n")
        if agent == "codex":
            lines.insert(2, b'{malformed complete native line}\n')
            lines = [line.replace("这个按钮颜色不对".encode(), b"archived attachment search phrase")
                     for line in lines]
            lines.insert(-1, json.dumps({
                "timestamp": "2026-08-08T09:00:55.000Z", "type": "response_item",
                "payload": {"type": "function_call", "name": "exec_command",
                            "arguments": "{}", "call_id": "call-archive-test"},
            }).encode() + b"\n")
            lines.insert(-1, json.dumps({
                "timestamp": "2026-08-08T09:00:56.000Z", "type": "response_item",
                "payload": {"type": "function_call_output", "call_id": "call-archive-test",
                            "output": "archived tool output"},
            }).encode() + b"\n")
        native.write_bytes(b"".join(lines))
        data = work / f"{agent}-data"
        key = run(CLIENT, "import", data, agent, root, root / relative).split()[0]
        shutil.rmtree(root)
        if agent == "codex":
            parsed = json.loads(run(CLIENT, "show", data, key))
            mainline = parsed["mainline"]
            assert any(message.get("images") for message in mainline)
            assert any(message.get("tool_calls") for message in mainline)
            cache = work / "codex-cache"
            assert run(CLIENT, "index", data, cache) == "indexed 1 sessions"
            assert key in run(CLIENT, "search", data, cache, "archived attachment")
        first = work / f"{agent}-export-a"
        second = work / f"{agent}-export-b"
        run(CLIENT, "export-dataset", data, key, first)
        run(CLIENT, "export-dataset", data, key, second)
        rows, turns = verify_export(first, branch)
        if agent == "codex":
            attachments = json.loads((first / "revision-000001/attachments.json").read_text())
            assert attachments
            for item in attachments:
                blob = (first / "revision-000001" / item["path"]).read_bytes()
                assert hashlib.sha256(blob).hexdigest() == item["sha256"]
            assert any(row.get("tool_calls") for row in rows)
        assert (first / "revision-000001/messages.jsonl").read_bytes() == \
               (second / "revision-000001/messages.jsonl").read_bytes()
        assert (first / "revision-000001/turns.jsonl").read_bytes() == \
               (second / "revision-000001/turns.jsonl").read_bytes()
        if agent == "workbuddy":
            assert any(turn["turn_detection"] == "native" for turn in turns)
        assert all(turn["final_response_detection"] == "unknown" for turn in turns)

    # A completed WorkBuddy message may be followed by tools and another
    # completed message in the same turn; it is not a native final marker.
    # Codex's explicit final_answer phase is a native final marker.
    final_root = work / "codex-final-source"
    final_file = final_root / "sessions/2026/12/02/rollout-final.jsonl"
    final_file.parent.mkdir(parents=True)
    final_events = [
        {"timestamp": "2026-12-02T10:00:00.000Z", "type": "session_meta",
         "payload": {"id": "77777777-aaaa-bbbb-cccc-000000000001",
                     "cwd": "/tmp/formal", "originator": "codex_cli_rs"}},
        {"timestamp": "2026-12-02T10:00:01.000Z", "type": "response_item",
         "payload": {"type": "message", "role": "user",
                     "content": [{"type": "input_text", "text": "What is the final result?"}]}},
        {"timestamp": "2026-12-02T10:00:02.000Z", "type": "response_item",
         "payload": {"type": "message", "role": "assistant", "status": "completed",
                     "phase": "final_answer",
                     "content": [{"type": "output_text", "text": "The final result is ready."}]}},
    ]
    final_file.write_text("".join(json.dumps(event) + "\n" for event in final_events))
    final_key = run(CLIENT, "import", work / "codex-final-data", "codex",
                    final_root, final_file).split()[0]
    shutil.rmtree(final_root)
    final_out = work / "codex-final-export"
    run(CLIENT, "export-dataset", work / "codex-final-data", final_key, final_out)
    _, final_turns = verify_export(final_out)
    assert any(turn["final_response_detection"] == "native_confirmed" for turn in final_turns)
    assert json.loads((final_out / "manifest.json").read_text())[
        "native_final_response_mapping"] == "codex_final_answer_phase"

    split_root = work / "workbuddy-split-source"
    shutil.copytree(ROOT / "crates/wake-core/tests/fixtures/codebuddy", split_root)
    split_file = split_root / "projects/Users-fixture-src-wakefx/cb000001-aaaa-bbbb-cccc-000000000001.jsonl"
    split_events = [json.loads(line) for line in split_file.read_text().splitlines()]
    split_events[-1]["content"][0]["text"] = (
        "<system-reminder>Repository context for this turn.</system-reminder>\n"
        "Please explain the final result in two sentences.")
    split_file.write_text("".join(json.dumps(event) + "\n" for event in split_events))
    split_key = run(CLIENT, "import", work / "workbuddy-split-data",
                    "workbuddy", split_root, split_file).split()[0]
    shutil.rmtree(split_root)
    split_out = work / "workbuddy-split-export"
    run(CLIENT, "export-dataset", work / "workbuddy-split-data",
        split_key, split_out)
    split_rows, _ = verify_export(split_out, True)
    assert any(a["kind"] == "meta" and b["kind"] == "text"
               and a["source_refs"][0] == b["source_refs"][0]
               for a, b in zip(split_rows, split_rows[1:]))

    db_path = work / "opencode.db"
    open_code_fixture(db_path)
    key = run(CLIENT, "import-opencode", work / "opencode-data", db_path, "ses_formal").split()[0]
    db_path.unlink()
    output = work / "opencode-export"
    run(CLIENT, "export-dataset", work / "opencode-data", key, output)
    rows, opencode_turns = verify_export(output)
    assert all(row["source_refs"][0]["table"] == "part" for row in rows if row.get("role") != "unknown")
    assert all(turn["final_response_detection"] == "unknown" for turn in opencode_turns)

print("FORMAL_EXPORT_E2E_PASSED")
