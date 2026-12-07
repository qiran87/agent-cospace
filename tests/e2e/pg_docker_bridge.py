#!/usr/bin/env python3
"""Run the host recovery CLI against a disposable Docker PostgreSQL instance."""
import os
import subprocess
import sys
from pathlib import Path

tool = Path(sys.argv[0]).name
args = sys.argv[1:]
forward = []
output = None
source = None
i = 0
while i < len(args):
    arg = args[i]
    if arg in ("--host", "--port", "--file"):
        if arg == "--file":
            output = args[i + 1]
        i += 2
        continue
    if tool == "pg_restore" and i == len(args) - 1 and not arg.startswith("-"):
        source = arg
    else:
        forward.append(arg)
    i += 1
command = ["docker", "exec"]
if tool == "pg_restore":
    command.append("-i")
command += ["-e", "PGPASSWORD=" + os.environ["PGPASSWORD"],
            os.environ["AGENT_COSPACE_PG_CONTAINER"], tool,
            "--host", "127.0.0.1", "--port", "5432", *forward]
if tool == "pg_dump":
    if not output:
        raise SystemExit("pg_dump output missing")
    with open(output, "wb") as file:
        result = subprocess.run(command, stdout=file)
else:
    if not source:
        raise SystemExit("pg_restore input missing")
    with open(source, "rb") as file:
        result = subprocess.run(command, stdin=file)
raise SystemExit(result.returncode)
