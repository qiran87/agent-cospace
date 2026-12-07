# Company server backup and isolated recovery

These commands apply to the development server (protocol `0–0`, schema 8). Run
them on the server host with the company server stopped. Keep PostgreSQL, the
object root, the safety root, and backup output on separately managed storage.
The safety root must survive rollback of the database and object root; restoring
an old copy of it can reopen withdrawn or revoked access.

## Back up

```sh
agent-cospace-server backup --config server.toml --output /backups/cospace-2026-12-02
```

The backup contains a PostgreSQL custom-format dump, object files and a
checksum manifest. It records a checkpoint of each independent safety journal.
`pg_dump` must be installed on the host. The server's writer lease prevents a
backup while the HTTP process is running. Protect the resulting backup because
it contains conversation content and password hashes. Preserve the live safety
root independently for as long as a backup may be restored.

## Restore, inspect, replay, release

Prepare an **empty** PostgreSQL database and an **empty** object root. Point
`server.toml` to those targets and to the surviving safety root. Keep the
original server stopped. Then run:

```sh
agent-cospace-server restore --config server.toml --backup /backups/cospace-2026-12-02
agent-cospace-server recovery-status --config server.toml --backup /backups/cospace-2026-12-02
agent-cospace-server recovery-replay --config server.toml --backup /backups/cospace-2026-12-02
agent-cospace-server recovery-release --config server.toml --backup /backups/cospace-2026-12-02
agent-cospace-server doctor --config server.toml
agent-cospace-server serve --config server.toml
```

`restore` writes a synced isolation marker before recovered SQL or objects,
checks backup hashes and the safety journal checkpoint, changes `restore_epoch`,
revokes old login sessions, and pauses old sharing bindings with a new generation.
While isolated, `/health/live` and `/api/v1/info` remain available;
`/health/ready` is unavailable and all normal API actions, including login,
search, object download, export access and publishing, return 503.

`recovery-status` reports the pending journal count and coverage gap. `replay`
applies post-backup withdrawal, membership reduction/removal, project archive,
account disable, device revoke and credential-change records. An account with
a post-backup credential change stays disabled because the old backup cannot
recover its safe credential state. The server refuses to enable it until a
company admin calls `POST /api/v1/admin/users/{id}/reset-password` with an
`operation_id`; the response returns a one-time initial password. The admin
then calls `POST /api/v1/admin/users/{id}/state` to enable it, and the user must
change that initial password at first login. Replay does **not** open content.
`release` checks
that replay covered the current safety journal head, verifies referenced
objects and authorization records, and requires a usable company admin. New
safety records after replay require another replay. Missing or incomplete
records keep the instance isolated; do not replace the safety root with a
backup snapshot to force release.

If all company admin credentials are unavailable, the local-only recovery
command may reset an admin password while isolated:

```sh
agent-cospace-server recovery-reset-admin --config server.toml --admin-user admin --admin-password-file /private/new-admin-password --confirm-isolated-reset
```

The operation writes an audit record and revokes that account's old sessions.
Use an owner-only password file. After release, clients must sign in again and
publishers must explicitly confirm new sharing bindings. A withdrawn
publication remains terminal; a deliberate new share uses a new publication ID.

The same backup can be retried only after an interrupted target is cleared.
Keep the isolation marker and safety root while doing so. Never run the
original and restored company servers against the same instance at once.
