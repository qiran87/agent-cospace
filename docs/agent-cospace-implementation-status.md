# Agent CoSpace V2 implementation status

Status: development build, **not accepted for delivery**. The source PRD is
`../../agent-cospace-prd/AGENT_COSPACE_PRD_V2.md`. Its T01–T48 acceptance set has
not passed as a whole. The server reports protocol range `0–0` and
`development_only: true` until the V1 product contract is implemented and
accepted.
The user waived Docker image deployment verification for the current run;
T47 remains unimplemented and is recorded as an exception, not a pass.

The desktop now offers a review action for a suspended directory binding.
After a same-account login it keeps the old upload queue stopped; a reviewed
scope closes the old binding with a server receipt before opening a new one.
The real daemon, Keychain and PostgreSQL test covers account switch, daemon
restart, stale preview denial and new-binding readback. T30 remains partial
until the GUI action and a different company instance are exercised.

## 2026-12-02 recovery epoch, presence and protocol progress

- The formal client now freezes its saved company connection, active bindings
  and old upload queue when `/info` changes instance ID or restore epoch. The
  reason survives daemon restart and Wake displays separate messages. DATA
  layout 9 permits a freshly confirmed binding for the same directory in a
  new restore epoch while retaining the old record; old pending operations
  cannot run under the new epoch. A real PostgreSQL/daemon test covered
  restored-epoch revision recovery, explicit reconfirmation, and a second
  server instance at the same URL. T31 still needs a real Wake click-through
  and a combined test against an actual restore artifact.
- Device heartbeats include their send time. The server accepts only a recent
  authenticated heartbeat and records its own receive time. HTTP tests move a
  device outside the 180-second window, reject a replayed 181-second-old
  heartbeat, accept a fresh one, and verify revocation still denies requests.
  T40 still needs the desktop close/expiry display check.
- Protocol validation now checks the three V1 baseline capabilities, rejects
  unknown mandatory capabilities, ignores unknown optional info fields, and
  reports both ranges when there is no protocol intersection. The development
  connection now checks the same authorization capabilities. The server adds
  per-owner event receipt lookup, authorized paged revision history, admin-only
  user/device lists, and the documented search POST and presence aliases.
  The durable binding queue no longer inherits the old manual `push-dev`
  restriction; that V1 branch needs a real V1 server test. `server_http`
  checked the real HTTP/PostgreSQL policy and readback. This is
  an enabling slice for T20/T37; the server still advertises development `0–0`
  until the development OpenAPI is extended to a complete V1 contract and all
  V1 behavior and release gates pass.
- T23 now passes the staged-object reduction and concurrent commit cases for
  member removal, project archive, device revocation and account disabling.
  One intermittent 503 was observed during a simultaneous reduction; commit
  now locks user, device and session rows in
  the reducers' order before checking project scope. The latest packaged
  server passed four repeated HTTP/PostgreSQL rounds on a data volume and a
  final combined run with the formal client. An unrelated run on the macOS
  system temporary volume returned the expected 507 while free space was
  below the configured 1 GiB reserve.

## 2026-12-02 cursor, capacity and relocation update

- T32 focused acceptance passed. Schema 8 stores incremental sync events and
  opaque user-bound cursors. The server orders publication/withdrawal events in
  their transactions, pages visible events and orders a full online resync when
  the cursor expires, the restore epoch changes, or the project authorization
  history changes. `server_http`, `company_connection` and `recovery` exercised
  these paths against disposable PostgreSQL 17.
- T33 focused acceptance passed. The local archive reserves 1 GiB before new object
  writes, and the company server reports 503 readiness and 507 upload errors
  under an artificial low-space reserve while preserving a committed
  publication. Configured object and attachment caps are advertised. A 413
  rejection protects an oversized attachment; the client keeps raw bytes and
  publishes a parsed projection with `policy_excluded`. A disposable
  PostgreSQL and real local daemon verified HTTP 507 leaves the queue pending
  across restart, with no false publication. DATA relocation also preserved
  this pending state.
- T44 focused acceptance passed. Offline DATA relocation copies a checkpointed SQLite
  file and referenced objects, verifies hashes, and switches an atomic CONFIG
  pointer while retaining the old root. The pending queue and company profile
  survived a simulated interruption and a second move on a 512 KiB thread
  stack. A real Wake Data-settings click uncovered a stack overflow in a
  1 MiB copy buffer; a heap buffer fixed it, and a repeat click moved the
  pointer and updated the displayed root. A future-layout value was rejected
  without rewriting it, and an export interrupted after writing to its
  temporary directory left neither a destination nor temporary half-output.
- T48 focused acceptance passed through `run_local.py relocate_db`. It tests
  same-database address change, empty-target rejection, a fenced failed
  attempt before cutover, both endpoints fenced after a cutover interruption,
  explicit finalization, migrated publication readback, preserved withdrawal
  and member removal, receipt rows, new restore epoch and admin reset, and
  refusal of a second company writer. A target safety root nested inside the
  source is now rejected before copying or switching the active pointer.
- T46 local-package acceptance passed with the checksummed macOS x86_64 release
  archive. The extracted binary ran from `/tmp` with no Cargo build at runtime;
  disposable PostgreSQL and two independent clients completed different-account
  publication, readback, search and withdrawal. A separate restart check read
  the committed publication and object again, rejected revoked old credentials,
  and denied a newly signed-in nonmember. This remains a development-protocol
  package, not a V1 company release.

## 2026-12-02 binding and presence update

- Cancellation now uses a durable local operation and server generation change. Wake requires a second click after warning that existing company copies remain. A real GUI run against PostgreSQL verified the old generation can no longer publish and the prior company copy remains readable (`wake_gui_cancel`). Layout 6→7 migration permits a fresh confirmed binding for the same directory after cancellation; it preserves existing assignments and refuses unknown future layouts before altering the SQLite file.
- Nested directory bindings retain already assigned sessions, and later sessions choose the most specific directory. Resume of a parent binding cannot queue a child binding's session. `sharing_preview` and `company_connection` verified these rules, including PostgreSQL project readback.
- A confirmed publication in project P now blocks automatic history admission to project Q even after P's local binding is cancelled. Wake warns that P's existing company copy remains. `wake_gui_cross_project` used real clicks to bind Q in new-only mode, then explicitly include the old session and sync it; independent PostgreSQL readback found distinct P and Q publication IDs. The desktop mapping-change and old-copy-withdrawal branches remain open under T17.
- The client sends an authenticated heartbeat immediately and at most every 60 seconds during background sync. Wake's Company settings show admin device counts and per-device presence, with `/auth/me` providing the role. `company_connection` checked the online device state through the real server. T40 still needs the remaining GUI and expiry checks listed in the acceptance audit.
- The legacy Wake session menu could move native source logs to Trash. That action and its execution path were removed because CoSpace local archive deletion must preserve the original tool data. The Data page now offers archive hide, unhide, two-step local deletion and explicit recollection. A real Wake GUI run and PostgreSQL integration verified these independent effects; see T27 in the acceptance audit.
- The local IPC now completes a request at its newline instead of waiting for client write shutdown. An independent process test keeps the writer open while reading the response and passes. One concurrent run had returned a transient macOS `Resource temporarily unavailable` error while reading company status; a solo rerun passed, and the root cause remains open under T38.
- Current regression: `cargo test --locked --offline --workspace`, `company_connection`, `server_http`, and `wake_gui_cancel` passed. The product remains in development; T01–T48 are not collectively accepted.

## 2026-12-02 recovery and formal export update

- T28 and T35 focused acceptance now pass. Withdrawal suppression is stored per
  server/account/project/source, blocks new revisions across daemon restarts,
  and only a fresh Wake preview plus per-session confirmation can requeue the
  source. The new upload event yields a different publication ID. Wake exposes
  a two-step withdrawal and a review entry directly on the existing binding.
  Real macOS clicks and a disposable PostgreSQL 17 server verified withdrawal,
  blocked queue, full-session review, re-share, old-ID denial and new-ID readback
  (`tests/e2e/run_local.py wake_gui_reshare`). A separate two-client test checks
  stale-preview denial and no automatic re-share after a new native event.
- Formal export now writes one row per unknown native event with an exact JSONL
  byte interval or OpenCode table/record key and original order. The exporter
  refuses formal output if located unknown events do not match parser
  diagnostics. Four-adapter fixtures check unknown rows, malformed complete
  JSONL, an OpenCode unknown part, stable repeat output and normalized-message
  ordering (`tests/e2e/formal_export.py`).
- The server now has stopped-server `backup`, empty-target `restore`,
  `recovery-status`, `recovery-replay`, `recovery-release`, and local-only
  `recovery-reset-admin` commands. Recovery writes an isolation marker before
  restored SQL/objects, verifies the independent safety journal, revokes old
  sessions, changes the restore epoch, pauses old bindings and denies ordinary
  HTTP traffic until replay and release. The package includes `docs/recovery.md`.
- A disposable PostgreSQL 17 recovery test passed: backup, post-backup
  withdrawal/member removal/device revocation/credential change, missing
  journal rejection, isolation, replay, explicit admin reset, release, old
  credential and binding denial, old event retry denial, and a new publication
  ID after explicitly confirmed sharing. A recovered user whose password
  changed after backup cannot be enabled until an admin resets that password;
  the old backup password stays invalid. The independent server package builds
  with its refreshed locked dependency graph.
- Formal dataset export now maps individual Codex/Claude/WorkBuddy JSONL
  records and OpenCode SQLite rows to archived raw bytes, including child
  branch bytes. It emits stable messages/turns, attachments, hashes and
  Markdown. Only Codex's explicit completed `final_answer` phase is treated as
  a confirmed final reply; otherwise it stays a candidate. A four-adapter test
  passed after source deletion.
- Company export fetches with online membership checks for each chunk and
  before each output file. A real server test revoked a reader after the first
  chunk and verified there was no destination. Wake's local and company Save
  panels were clicked in an isolated macOS GUI run; both created verifiable
  formal dataset folders.

## 2026-12-02 company workflow update

- Consent regression: a separate daemon with isolated HOME/CODEX_HOME detects a Codex fixture yet archives nothing before consent; `start_detected` then enables that source and produces one archive (`local_ipc::start_detected_requires_consent_and_archives_only_after_it`). The new Wake source path input and detected-source button still need real click and invalid-input acceptance.
- T14 现有及新建共享与逐条排除已通过真实 Wake 点击、持久队列、PostgreSQL 发布和公司端读回（`wake_gui_exclude`）。双客户端联调还验证后来发现的旧会话、活跃绑定新增排除时的服务端代次封锁及其他会话继续同步。
- T15 手动纳入旧会话已通过真实 Wake 点击、IPC、PostgreSQL 发布和公司详情读回。仅新建绑定不自动上传旧会话；用户从既有绑定复核本地会话、逐条确认完整历史后入队，旧历史及后续修订均同步；过期预览拒绝提交（`company_connection`、`wake_gui_manual`）。
- Wake now has a Company settings page with Keychain-backed login, project list, an explicit directory sharing confirmation, per-session exclusions, queue status, pause/resume controls, project publications, search and detail. Company detail remains in memory and is reauthorized through a fresh server read every five seconds while open; the same poll refreshes project publications and clears current company state on denial.
- A local SQLite queue admits confirmed full-history sessions and Codex sessions whose verified native creation time is after a new-only binding. It coalesces uncommitted revisions and persists receipts, retry state, binding transitions, generation changes and last confirmed revision/time across daemon restarts. Unknown creation time stays local.
- `python3 tests/e2e/run_local.py company_connection` passed the actual two-daemon → PostgreSQL → second-account read/search path, including Keychain restart, new-only admission, pause/resume, account switching and reader revocation denial. `cargo test --locked -p agent-cospace-daemon --test sharing_preview` passed the archive/baseline/transition rules; `cargo build --locked -p wake` passed.
- `python3 tests/e2e/run_local.py wake_gui` passed with a disposable PostgreSQL 17 server. Real macOS clicks logged in through Wake, reviewed and confirmed an existing-session directory share, saw the durable queue move from one pending upload to zero with a server receipt, opened the company project, and displayed its published session. A subsequent run showed a 640×640 PNG in the company detail; the harness checked that the company endpoint returned the original image bytes. The server still advertises development protocol `0–0`; production V1 acceptance, Claude Code/WorkBuddy trusted creation times, offline negative cases, the full attachment matrix, company pagination, and full T01–T48 acceptance remain open. Do not deliver this as a finished PRD implementation.

## Earlier implementation evidence

- Independent `DATA/state.sqlite` and immutable, checked 4 MiB archive chunks.
  Eleven archive tests cover source deletion/restart, monotonic revision history,
  layout 1/2→6 migration, corruption, chunking, symlink rejection, a durable
  development upload event ledger, and rebuilding
  `CACHE/index.sqlite` after deletion.
- A separate importer was killed after raw/parsed objects reached disk and
  before the catalog commit. Reopening the archive showed zero false sessions;
  retry produced one readable revision. A catalog-reference sweep now removes
  aged orphan objects at daemon startup and periodically, without deleting
  referenced chunks.
- Explicit file importer for a Wake adapter and archive-only transcript read.
  A sanitized Codex fixture was imported, its source deleted, and the archived
  transcript read back and searched after index rebuild. The desktop Data
  settings now show detected sources and send consent actions over the local
  socket. Desktop detail reads the archived parsed revision through IPC, with
  exact agent, native ID, and source path matching; separately managed
  attachment objects and the formal PRD export remain absent.
- The image parser now uses the PRD's 20 MiB default single-image limit and
  bounds the actual file read even if a file grows after metadata inspection.
  Detail parsing records counts for unavailable, oversized and invalid image
  parts in each immutable parsed revision. The Wake detail view renders the
  incomplete-attachment reason counts and unknown native-event count from
  that revision. A Codex fixture with an external image URL and an appended
  unknown event preserved both diagnostics; local-path, external-URL,
  traversal and out-of-root symlink tests passed; explicit adapter file
  references now count missing, oversized and rejected out-of-root files.
  A real Wake GUI click showed
  both notices; after source pause, source and UI-index deletion, full exit
  and restart, the same notices appeared from the archive. Test screenshots
  and isolated fixtures were deleted afterward. The archive-to-company
  PostgreSQL test passed with the new parsed format. This does not yet cover
  user-configurable local limits or every attachment adapter.
- A development collector now stores opt-in source enablement and successful
  scan fingerprints in DATA. An empty registry reads no native transcripts;
  a fixture test covers first enable, unchanged pass, pause, resume catch-up,
  source deletion and disabling a missing root. OpenCode database sessions are
  enumerated through the same registry. `scan-loop` repeats every 30 seconds
  and uses a nonblocking owner lock; a second loop is rejected and a later
  restart succeeds. A filesystem watcher prompts a scan after a one-second
  settle period; a Codex append produced a new revision within five seconds
  in a real process test. A separate owner-only Unix socket accepts desktop
  source commands. Its process test covers default-off, enable, pause, second
  owner rejection, restart persistence, exact archive read, and a broken local
  client's isolation. On the macOS desktop, a real click
  enabled Claude Code in an isolated DATA and archived 81 sessions; a second
  click paused it without deleting archives. Closing all windows kept the
  daemon alive; ⌘Q stopped both processes and removed the socket. A second
  isolated desktop run paused a Codex source, removed its native file, quit
  and restarted the app, then opened the persisted list item and displayed all
  six messages from the archive. A later run removed the UI cache before
  startup as well; the archived session rebuilt the list and its six messages
  remained readable. A long DATA path now moves the owner-only runtime socket
  to a short private `/tmp` path. The Data page now has a read-only company
  sharing preview for the selected local project. It uses catalog metadata
  through IPC, shows whole-session scope and unclassified/outside counts, and
  creates no binding or upload. The authenticated company confirmation and
  online company library were subsequently implemented and checked in the
  2026-12-02 workflow above.
- The collector now records source and session failures in DATA with a reason
  code, detail, and observation time. A malformed OpenCode database persisted
  an error while Codex still archived; the macOS Data page showed the error
  under that configured source. Long-running repair and all error categories
  have not been accepted.
- The existing archive-to-company HTTP test now starts with `source-enable`
  and `scan-once`: the scanner produces both genuine local revisions before
  upload. The rest of the test checks a second account's download, project
  search, retry after a dropped commit response, withdrawal denial, and
  PostgreSQL durability. This proves the opted-in scan path reaches the company
  server, but still uses developer commands in place of the desktop workflow.
  Both this test and the server HTTP policy suite were rerun after the parsed
  archive schema change against fresh disposable PostgreSQL 17 containers with
  the two `tests/e2e/run_local.py` case selectors.
- Codex JSONL explicit import parses a private snapshot through the last
  complete event. A half-written final event remains pending and forms the next
  archive revision when completed; the test verifies both raw bytes and source
  sequence. The background collector uses the same importer; other source
  formats still need this boundary verified.
- The authorized WorkBuddy 5.11.3 source sample parses with zero unknown rows.
  The importer now stores parsed child transcripts inside the immutable archive
  revision. A copied real session with 25 child transcripts was removed after
  import, uploaded to a disposable local PostgreSQL service, and read back by
  a separate account; 115 mainline and 520 child messages matched the local
  archived JSON. This does not verify automatic capture or attachments.
- `import-opencode` captures one OpenCode session through SQLite's online backup
  API, then archives only that session's rows. A WAL test keeps an uncommitted
  write open and proves the archived raw stream excludes it and an unrelated
  session. The real OpenCode 1.3.0 database exposed missing session columns;
  Wake now handles that schema. Three native sessions parsed with zero unknown
  rows, and one was uploaded and read back byte-equivalently through a second
  company account. This does not cover all database-backed adapters.
- A new Codex CLI 0.171.0-alpha.13.2 test session was recorded under
  `~/.codex/sessions` with source `exec`; its seven parsed messages and zero
  unknown rows survived company upload and second-account readback. A separate
  existing VS Code plugin session with source `vscode` also matched
  second-account readback (23 messages, zero unknown rows). The user confirmed
  that “Codex App” refers to this VS Code plugin; a standalone desktop App is
  outside this PRD scope. Claude Code 2.1.42 completed a native CLI prompt using the user's
  existing GLM configuration; the two-message session had zero unknown rows
  and matched a second company account's readback. Three older real subagent
  files also parsed with zero unknown rows after recognizing hook progress
  records. The first isolated Claude attempt failed authentication because its
  test settings omitted the configured GLM endpoint and token.
- `export-dev` copies committed raw and parsed revisions with a checksum
  manifest. `export-dataset-draft` additionally writes stable-ID
  `messages.jsonl`, conservative `turns.jsonl`, safe fenced `conversation.md`,
  attachment binaries and their hashes. A test deletes the native source first,
  verifies two revisions and rejects destination collisions. Hostile Markdown
  content remains inside a dynamically sized text fence. The draft manifest
  declares revision-level source references, unknown native event order and
  unavailable native final-response mapping. The later formal export and
  desktop save work described above supersede this draft-stage limitation.
- Shared content manifest records raw and parsed chunk order, whole-stream hashes,
  byte lengths, parser version and archive identity. Commit checks every staged
  stream before publishing; a second client verifies it when downloading.
- `push-dev` persists its event ID, binding, upload session and receipt in DATA.
  A repeated call returns the same publication while active; after withdrawal
  it refuses to report stale success. The packaged-server HTTP run deliberately
  dropped a committed response for a second source revision; a new client
  process retried the same event and received the original receipt. PostgreSQL
  held one publication, two revisions and two event receipts. This is not the
  background queue, full crash fault matrix or UI status flow in the PRD.
  A later revision now reuses the existing binding. A disposable PostgreSQL
  test pauses that binding, scans a third revision, deletes the native source,
  and confirms the new upload cannot bypass the pause by creating a binding.
- Development PostgreSQL HTTP service with local accounts, initial password
  change, devices, project membership, bindings, object upload, revision
  commit, object read, and withdrawal. A real PostgreSQL container and HTTP
  test verified two accounts, an unauthorized third account, concurrent event
  retry, manifest mismatch denial, reader download, withdrawal denial, safety
  journal append, and durable PostgreSQL state after restart. A separate test
  imports a synthetic Codex record into DATA, deletes its source, uploads via
  one development client process, and compares a second account's HTTP readback
  byte-for-byte at the parsed JSON boundary. This covers only portions of
  T18/T23–T26/T46.
- Development server search filters by current project membership and active
  publication state. HTTP tests verify new-member history, unauthorized empty
  results and immediate removal after withdrawal. It is not the paginated,
  capacity-controlled production search contract.
- Project managers can list members, reduce roles, remove members and archive or
  reopen projects. The last manager cannot be demoted or removed. Reduction and
  archival append to the separate safety directory before acknowledgment.
  Pending commits are checked against the current role and project state; old
  bindings remain paused after rights or project access return. The journal has
  an independent hash coverage file. On startup, the server verifies journal
  files against this coverage and checks that withdrawal and access reduction
  records have corresponding PostgreSQL state/audit. The disposable server
  rejects a simulated pre-withdrawal database state, a removed journal file,
  and a missing member-removal audit row. The recovery and replay additions
  above supersede the earlier gap for T28/T39; the broader T20–T23 UI and
  concurrency contract still has separate open work.
- Company administrators must explicitly join an unowned project with a reason
  before reading it; project managers can inspect the scoped audit record.
  Disabling a user revokes its sessions while retaining published records, and
  the last enabled company admin cannot disable itself. The complete project
  and company audit contract is still unfinished.
- A registered device can send an authenticated heartbeat; the server exposes
  a 180-second online state and admin counts. Revoked devices immediately drop
  offline. The client now sends automatic heartbeats and Wake shows the admin
  device list; device and account management actions in the desktop remain open.
- Schema 4/5/6→8 has a stopped-server developer `migrate` command. A live writer
  blocks it. Migrated history preserved active readback and withdrawal denial.
  The HTTP service now issues 15-minute access and 30-day rotating refresh
  credentials; tests verify rotation, old-token denial and device revocation.
  macOS Keychain credential storage and client login/logout/refresh are now
  implemented. The formal V1 upgrade backup and rollback gate remains open.
- The first `scripts/server/package-local.sh` run produced a checksummed macOS
  x86_64 archive from a separate locked dependency graph. The updated T46
  package acceptance result is recorded above; the server continues to
  advertise development protocol `0–0`.

## Required before full PRD delivery

The acceptance audit is authoritative for remaining gaps. As of this update,
18 cases remain partial: T01–T04, T09, T12, T16–T18, T20–T21, T30–T31,
T37–T38, T40–T41 and T43. T45 and T47 carry the user's Docker verification
waiver. The server still advertises development protocol
`0–0`; the V1 compatibility and full desktop workflow gates have not passed.
T47 Docker image deployment verification was waived for this run, while its
implementation remains incomplete.

T22 and T29 now pass their focused desktop acceptance. `wake_gui_archive_reconfirm`
clicked the archived read-only state, explicit re-review and server-confirmed
resync; PostgreSQL retained the original publication and accepted only the new
binding. `wake_gui` clicked company detail, page exit and return, and observed
the visible detail close plus object-cache deletion when the server stopped.
`wake_gui_cache_revoke` clicked a reader's company detail; administrator member
removal closed that view and removed its cache, while the same Wake process
still displayed the user's local archive. These runs use disposable PostgreSQL
and synthetic source data. The GUI fixture now isolates its cache under its
temporary test root.

The server, daemon, and changed Wake desktop pass `cargo check` in the actual
repository; the existing `wake-core` suite passes with its two documented
ignored environment-dependent tests. The GPUI source management screen is
implemented and its per-source enable/pause actions were exercised on macOS.
The first-run enable-all button still needs a click-through test. A fresh DATA
and CACHE visually showed zero sessions before consent; enabling Claude Code
updated both the main list and the polled archive count to 81. The transitional
Wake list index now lives in a separate private Agent CoSpace CACHE file.
Company login, directory confirmation, queue state, and online readback are now
inside the desktop UI; the remaining gaps are listed above and in the acceptance
audit.
