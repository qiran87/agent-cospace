# Local server integration build

This package contains the development server. Its `/api/v1/info` response has
`development_only: true` and protocol range `0–0`; it is not a company release.
It accepts loopback HTTP and a loopback PostgreSQL connection only.

1. Prepare a separate PostgreSQL instance and an empty dedicated database.
2. Copy `config/server.toml.example` to a private config file and fill in the
   loopback connection, database name, and separate object/safety directories.
   Put the PostgreSQL and initial admin passwords in owner-only files.
3. From the unpacked package directory, run:

   ```sh
   ./bin/agent-cospace-server init --config ./server.toml --admin-user admin --admin-password-file ./admin-password
   ./bin/agent-cospace-server doctor --config ./server.toml
   ./bin/agent-cospace-server serve --config ./server.toml
   ```

The database and both storage roots persist across application restarts. Keep
the safety root separate from snapshots of the database and object root. See
`docs/recovery.md` in this package for the stopped-server backup, isolated
restore, replay and release sequence.
`init` rejects an existing instance; it does not create PostgreSQL itself.

For an existing development database at schema 4, 5, 6 or 7, stop the server, make a
database and object-root backup, then run `./bin/agent-cospace-server migrate
--config ./server.toml`. This migrates to schema 8, adding device presence,
refresh-session storage, scoped audit fields and incremental sync cursors. Existing access sessions keep their short remaining
lifetime; users must sign in again to obtain refresh credentials. The command
refuses to run while another server holds the writer lease. `doctor` and
`serve` reject an unrecognized schema version. Make a stopped-server backup
before migration. Restore through the isolated recovery workflow if needed.

To move the company database to another PostgreSQL database, stop the server,
create an empty target database and a second private config file with independent
object and safety roots. Keep both configs and the active pointer outside those
roots. Then run:

```sh
./bin/agent-cospace-server relocate-db --from-config /private/source.toml --to-config /private/target.toml --active-config /private/active-config.json --backup /private/relocation-backup --admin-user admin --admin-password-file /private/new-admin-password
./bin/agent-cospace-server doctor --active-config /private/active-config.json
./bin/agent-cospace-server serve --active-config /private/active-config.json
```

The new administrator password is set during isolated restore; all former
sessions are invalidated. If the process stops after switching the pointer,
both configs refuse normal startup. After checking the copied objects, safety
records and target state, run
`relocate-db-finalize --from-config /private/source.toml --to-config
/private/target.toml --active-config /private/active-config.json`.
Before the pointer switches, the source remains the writable target. Do not
reuse a partially populated target database or directory for another attempt.
