# Changelog

Notable changes to pongate. Versions apply to all crates in the workspace.

## [Unreleased]

## [1.7.0] - 2026-12-24

### Added
- Build standalone native packages with SDK network grant checks and an optional `session` feature for SSH, Telnet and NETCONF. SSH and NETCONF share `SshConfig::from_policy`.
- Includes inventory isolation for `adapter allow` and `adapter deny` and vault credentials for native SSH and Telnet workers.

## [1.6.1] - 2026-12-24

### Fixed
- Keep `PONGATE_DB` and the global `--db` inventory setting out of `adapter allow` and `adapter deny` permissions and validation errors.

## [1.6.0] - 2026-12-24

- Native SSH workers can receive OpenSSH keys and optional passphrases. SSH and Telnet workers can receive vault enable passwords. Workers opt in with `provides.device_credentials`; existing IPC v1 workers retain their password format.

## [1.5.0] - 2026-12-24

### Added

- Run installed Telnet and NETCONF adapters with a vault login or inline username and password.

### Changed

- Native adapter sources, examples, validation and releases now live in [pongate-adapters](https://github.com/Pedrvisk/pongate-adapters). Built-in transports remain available.

### Fixed

- Give the Unix installation fixture executable permissions so the test reaches the interactive trust check.

## [1.4.0] - 2026-12-24

### Added

- Install an SSH adapter for password-based CLI sessions. SSH, SNMP and MySQL adapters accept credentials in a block or from Pongate.
- Register protocol adapters and built-in transports in one engine registry. Installed adapters take precedence for their tags. Script control tags remain reserved.

## [1.3.0] - 2026-12-24

### Added

- Pass selected password/community credentials and declared network grants to native adapters through the v1 request contract.
- Add an installable SNMP adapter backed by the existing SNMP transport, with manifest destination enforcement.

## [1.2.0] - 2026-12-24

### Added

- Pin native workers to adapter session IDs so SSH, Telnet and NETCONF adapter sessions remain process-affine across blocks. Serialize calls within a session, bound live sessions by the worker limit, and tear down pinned workers on close, timeout, cancellation or IPC failure.

- Expand the native adapter SDK with shared worker framing, request setting helpers, reply constructors, and safe malformed-JSON handling.
- Migrate Datacom and MySQL native workers to the shared SDK IPC implementation and document the author API.

## [1.1.0] - 2026-12-24

### Added

- Configurable native adapter workers via `--adapter-workers` and
  `PONGATE_ADAPTER_WORKERS`, bounded from 1 to 64 per adapter.


- Breaking: adapters are native executables only. Reinstall existing WebAssembly adapters as native packages. Removed `adapter install --bundled` and `adapter install --yes`.
- Ship native MySQL and Datacom packages with independent adapter metadata. Native installation still requires interactive trust confirmation.
- List platform-compatible official releases with `adapter available`. The catalog now verifies and downloads optional driver files alongside the executable and manifest.
- Add `pongate-adapter-sdk` with native IPC v1 types, bounded framing and an echo worker example.

## [1.0.1] - 2026-12-24

- Breaking: adapters are native executables only. Reinstall existing WebAssembly adapters as native packages. Removed `adapter install --bundled` and `adapter install --yes`.
- Ship native MySQL and Datacom packages with independent adapter metadata. Native installation still requires interactive trust confirmation.
- List platform-compatible official releases with `adapter available`. The catalog now verifies and downloads optional driver files alongside the executable and manifest.
- Add `pongate-adapter-sdk` with native IPC v1 types, bounded framing and an echo worker example.

## [0.19.0] - 2026-12-24

### Added

- Official GitHub adapter catalog with platform selection and SHA-256 verification. Use --bundled for offline WASM installs.

### Fixed

- Keep the bundled Datacom driver in sync with its source and preserve subsecond wait precision.

## [0.18.2] - 2026-12-24

### Changed

- Native adapter installation requires an interactive confirmation instead of the --trust-native flag. The --yes flag never bypasses it.

## [0.18.1] - 2026-12-24

### Fixed

- Synced the bundled Datacom and MySQL manifests with their English source manifests.
- Updated integration checks for English CLI and adapter messages.

## [0.18.0] - 2026-12-22

### Added

- Trusted native adapters alongside sandboxed WASM components. Native adapters
  declare an executable in `[adapter].native` and require `--trust-native` on
  install or update. `--yes` alone does not grant trust.
- Persistent native workers exchange versioned, length-prefixed JSON over stdin
  and stdout. The host bounds frame size and concurrency, applies the block
  timeout, and discards failed or interrupted workers.
- Optional standalone native MySQL/MariaDB adapter in `adapters/mysql`.
  The sandboxed WASM adapter remains available in the catalog.

### Changed

- Root README, architecture plan and changelog are now in English. The original
  Portuguese README is preserved in `README.pt-BR.md`.

## [0.17.0] - 2026-12-21

### Added

- Official `mysql` adapter in the catalog: the `<mysql>` tag queries and writes to
  MySQL/MariaDB from the script, with parameters `p1`, `p2`... (or `params` in JSON),
  `limit`, `timeout` and result in JSON (`rows`, `first`, `count`, `affected`,
  `last_insert_id`).
- `sql` host function for adapters (`query` and `execute`), only for the
  `permissions.db` databases in the manifest; username and password come from a credential
  released from the vault, attribute, or URL. Limits of 100000 lines, 16 MiB and 30 s
  per call.
- `pongate adapter allow|deny <nome> --db --net --secret`: the admin releases databases,
  HTTP destinations and credentials after installing (they stay in `state.toml` and
  survive the update).
- Password inside URL (`esquema://usuario:senha@host`) written in the script is masked
  like the others.
- `GET /api/v1/adapters` shows `db`.
- CI: tests of the MySQL adapter against a real MySQL 8.4.

### Changed

- The WIT interface gained the `sql` import (only additive change: already compiled
  adapters continue to load).
- `adapters/build-catalog.sh` accepts the names of the adapters to be copied.

## [0.16.0] - 2026-12-21

### Added

- Passwords written in the script: the `<secrets>` block (same as `<vars>`), and
  variables, entries of `<vars>`, `<set>`, `--var` and attributes with password name
  (`senha`, `password`, `snmp_community`, `api_token`, `enable_pass`...) go to the
  device as they are and exit as `***` in the terminal, in the `--json` report, in the
  history (including the text of the saved script), in errors and in the progress of the
  batches.
- Official adapter catalog embedded in the binary: `pongate adapter available` and
  `pongate adapter install <nome>`.
- Official adapter `datacom` (DmOS): `datacom_dmos` driver and the `<datacom
  op="onus|onu|rssi|alarms|table|kv">` tag, which reads DmOS outputs in JSON (without
  the ONUs' `Password`), with recipes in `adapters/datacom/examples`.
- Drivers: `config_abort`, for devices with commit: if a command or commit fails, it
  discards the pending configuration (`abort` on DmOS) instead of asking whether to save
  it.
- `pongate-testkit`: Fake DmOS (`SshServerOptions.dmos`).
- CI: job that tests and compiles adapters for `wasm32-wasip2`.

### Changed

- Body of adapter tags no longer passes the CLI rule: a value with several lines (the
  output of another block) enters in its entirety.
- `Observer::event` receives a `Masker` with the execution secrets.

## [0.15.0] - 2026-12-21

### Added

- Adapters in WebAssembly (Component Model, wasmtime 48 LTS): an adapter is a `.wasm`
  with the manifest `pongate-adapter.toml` and brings script tags (`<tag>` or
  `<adapter:tag>`) and vendor drivers, without recompiling pongate.
  `pongate:adapter@0.1.0` interface on `crates/pongate-adapter-host/wit/adapter.wit`.
- Isolation: own memory per execution with a limit of 64 MiB, deadline per call (the
  `timeout` of the block) that cuts to an infinite loop, no disk, environment or
  sockets; HTTP only for `permissions.net` destinations (no redirection) and secrets
  only for `permissions.secrets`, read from the credential of the same name in the vault
  and masked in history.
- `pongate adapter install|list|show|enable|disable|config|remove`: the installation
  shows the requested permissions and asks for confirmation (`--yes` outside the
  terminal), checks the component first and maintains configuration and status in an
  update. Version of pongate accepted by adapter (`pongate = ">=0.15"`), configuration
  typed with default and mandatory.
- `--adapters-dir` / `PONGATE_ADAPTERS_DIR` in CLI and `pongated` (default: `adapters`
  in user data folder).
- `GET /api/v1/adapters` (`read` scope): adapters loaded by `pongated`, without
  configuration or secret values.
- Adapter drivers connected to `pongate drivers` and accepted as `platform` in
  registration.
- Example adapter in Rust at `adapters/examples/texto`.
- Crate `pongate-adapter-host`.

### Changed

- MSRV: Rust 1.95 (required by wasmtime 48).

## [0.14.0] - 2026-12-21

### Added

- `<transaction>` in scripts: each step can have a `<rollback>` immediately after, and
  an optional `<verify>` checks the result at the end. If a step or `<verify>` fails,
  the `<rollback>` of the successful steps rotate from the last to the first, and the
  execution has the new status `rolled_back` in the history (`failed` if any
  `<rollback>` fails).
- NETCONF in candidate within transactions: locks `running` and `candidate`, sends
  `edit-config` to `candidate`, applies with `commit confirmed` (`confirm_timeout`,
  default 120 s) before `<verify>` and confirms at the end; on failure,
  `discard-changes` or `cancel-commit`.
- Configuration backup in history before changes: `pongate run --backup`, `<transaction
  backup="true">`, `pongate schedule add|edit --backup` and `"backup": true` in `POST
  /api/v1/runs`. Read by NETCONF (`get-config`) or driver command `backup_command`
  (`show running-config` in `cisco_ios`).
- `pongate history backup ID` prints the saved configuration.
- `pongate rollback ID`: shows the diff between the backup and the device (`--diff` only
  shows it) and, once confirmed (`--yes` outside the terminal), returns to the backup
  configuration via NETCONF. The restoration becomes a new execution linked to the
  original, with a backup from the moment before.
- `pongate history list --status rolled_back`; results from the API and schedules with
  status `rolled_back` per device.
- Trait `Transport`: `tx_begin`, `tx_prepare`, `tx_commit`, `tx_abort`, `backup` and
  `restore`, with a standard that does not change existing transports.
- "Publish to crates.io" workflow: publishes all crates in order of dependency (`cargo
  publish --workspace`), with essay (`--dry-run`) by default.

### Changed

- The `pongated` daemon becomes the second binary of the `pongate`
  (`bins/pongate/src/bin/pongated.rs`) package: `cargo install --path bins/pongate`
  installs both, and is the package that goes to crates.io.
- Metadata for crates.io on all crates (description, license, repository, keywords) and
  version on internal dependencies.

## [0.13.0] - 2026-12-21

### Security

- API: the key with scope `run` no longer sends free text script (`source`) or
  `host_key: accept-any`; both require `admin`. **Breaking compatibility**: customers
  with key `run` who used `source` need to write the script to the daemon folder (or use
  a `admin` key).
- History without secrets: passwords, enable, community and passphrases of the
  credential used are masked (`***`) in commands, outputs, variables and errors before
  recording.
- SQLite: The database file is created with permission 0600 on Unix, and an old file is
  tightened to 0600.

### Added

- Secret variables: `pongate run --secret-var NOME[=VALOR]` (only the name reads
  `PONGATE_SECRET_<NOME>` or asks in the terminal, without going through the argv),
  `secret_vars` in `POST /runs` and the `| secret` filter in the scripts. The value
  enters the template and exits as `***` in the history.
- `device_timeout` per device in schedules (`--device-timeout`) and in `POST /runs`: a
  locked device is cut without stopping the others.
- `--known-hosts` / `PONGATE_KNOWN_HOSTS` into `pongated`, `schedule daemon` and
  `schedule run-now`.

### Changed

- Scheduler: one task per device (limited by `max_parallel`), with real parallelism; the
  device lock is taken before counting the time.
- `pongated` + `schedule daemon` on the same database do not fire twice: only one leader
  fires (registration `scheduler_leader`, taken over by another after 90 s without
  renewal).
- API Keys: The conference looks for the prefix in an in-memory index instead of reading
  all the keys with each request.
- `pongated`: API and scheduler share a pool of connections to the database.
- Writing scripts via the API is atomic (temporary file + rename) and does not block the
  runtime; known_hosts is also read and written outside of the runtime, one write at a
  time.

### Fixed

- Scheduler: with the database offline, the last trigger advanced and the batch was lost; Now
  try again on the next tick.
- Inventory: simultaneous recordings (e.g. removing a group while device enters it)
  could leave a broken reference; recordings are now serialized.
- Device locks no longer accumulate entries forever in daemon memory.

## [0.12.1] - 2026-12-20

### Fixed

- API: with `wait: true`, the client giving up (timeout, proxy, Ctrl+C) would cut off
  execution in the middle of the block and leave the history in `running` forever. Every
  batch of the API now runs in its own task and continues until the end.
- `pongated`: SIGTERM (`systemctl stop`, `docker stop`, `kill`) killed the process
  instantly. Now SIGTERM, like Ctrl+C, stops accepting requests and waits for scheduler
  batches and those triggered by the API. When uploading, executions of this machine's
  API that were left open are closed as interrupted.
- Scripts: a value with a line break became an additional command on the device (e.g.:
  `vlan` = `"10\nreload"` in `vlan {{ vlan }}`). In `<ssh>`, `<telnet>` and `<snmp>`
  this value is now rejected before any sending (`| safe` releases it on purpose), and
  in `<netconf>` the value is escaped as XML.
- API: `{"devices": ["*"]}`, suggested by the API itself, gave 404. Name with `*` in
  `devices` is now a wildcard.
- MySQL: the history filter by device and script was not case sensitive (`--device R1`
  thought `r1`). The speakers become `utf8mb4_bin`, with automatic conversion of old
  databases.
- History: A run with many large outputs was over 16 MB and did not write to MongoDB.
  The execution now has a maximum of 8 MiB, reducing the largest outputs (marked with
  `truncated`).
- API Keys: The conference re-recorded the key record to update the last use and could
  undo a revocation made at the same time. The last use is now in `meta`, separate from
  the key.
- API: batches that failed before starting would remain `running` forever in `/runs`, and
  the limit of 200 batches in memory would no longer be valid.

### Removed

- Device types registered by adapters (`Inventory::register_kind` and `adapter` origin):
  the type is only for registration (built-in or customized). README and PLAN updated.

### Tests

- History now also runs on the four databases in the CI (job `databases`).

## [0.12.0] - 2026-12-20

### Added

- REST API in `/api/v1` (crate `pongate-api`, axum): device, groups, device types and
  credentials (CRUD), scripts (list, read, write validating, delete, validate without
  writing), executions (folder script or text, targets by name or selector, waiting for
  the end or in the background with progress in `/runs/{batch}`), schedules (CRUD, next
  shots, current targets, run now) and history (filters and pagination).
- Credential secrets enter through the API and never leave; Internal errors respond with
  a generic message and the details go to the log.
- API Keys: `pongate apikey create|list|show|revoke|delete`, scoped `read`, `run`, or
  `admin`, optional expiration (`--expires 30d`) and last use. The key appears once; the
  database only stores SHA-256.
- Executions triggered by the API are in the history with origin `api` and the key name
  as user.
- Daemon `pongated`: API and scheduler in the same process, with the same lock per
  device; `--listen`, `--db`, `--master-key-file`, `--scripts-dir`, `--no-scheduler`;
  check the master key when going up and stop with Ctrl+C waiting for the batches in
  progress.
- OpenAPI 3.1 specification in `/api/v1/openapi.json`.
- Crates `pongate-runner` (batch execution, used by the CLI, scheduler and API) and
  `pongate-auth` (keys).

## [0.11.0] - 2026-12-20

### Added

- Appointments: `pongate schedule
  add|edit|list|show|enable|disable|remove|run-now|daemon`. A schedule brings together a
  script, an device selector and a cron; With each trigger, the device is chosen again from
  the inventory.
- Device selector by `--kind` (effective type, with group inheritance), `--platform`,
  `--group`, `--tag`, `--device` or `--all`, with `*` in the values (`huawei*`). Type,
  group and device that do not exist are rejected during registration.
- Parallelism limited by scheduling (`--max-parallel`, default 3, up to 64): when one
  device finishes, the next one comes in; failure in one piece of device, not in others.
- 5 or 6 field cron and `@daily`/`@hourly`, with optional `--timezone`.
- `pongate schedule daemon`: fires on time, rereads the schedules alone, skips the
  trigger if the previous batch is still running, does not leave two schedules on the
  same device at the same time and waits for batches in progress using Ctrl+C.
- History: scheduled executions with origin `schedule`, schedule name and batch id
  (`batch`); summary of the last batch in the schedule.
- Crate `pongate-schedule`; `Inventory::select` and `Inventory::effective_devices`
  (inheritance applied by reading the groups once).

## [0.10.0] - 2026-12-20

### Added

- Device types: every device and every group can have a `kind` (router, switch,
  firewall, OLT, ONU, access point, wireless controller, balancer, BRAS, radio, CPE,
  server, UPS, other). Anyone who does not have their own type inherits that of the
  first group that has one.
- `pongate kind list|show|add|edit|remove`: lists the types with how many device they
  use each one and creates personalized types, saved in the database (`device_kinds`
  collection). Built-in and adapter are read-only; type in use cannot be removed.
- Adapters can register new types (`Inventory::register_kind`), which appear with the
  origin `adapter NOME`.
- `--kind` into `device add|edit` and `group add|edit`, `--unset-kind` to take away;
  `pongate device list --kind olt` filters by effective type; TYPE column in `device
  list` and `group list`; type in `device show`.
- `{{ device.kind }}` in the script (empty when there is no type) and type of device
  recorded in the history.
- Import/export of inventory with the list `kinds` and `kind` of device and groups;
  unknown type is rejected before writing.

## [0.9.0] - 2026-12-20

### Fixed

- Parser: large scripts were parsed in quadratic time (200 thousand blocks took minutes;
  now less than 1 s).
- Parser: nested control tags without limit overflowed the stack and crashed the
  process; now the limit is 64 levels, with an error on the line.
- Parser: body lines with mixed indentation (tab, space, Unicode space) could lose
  content; the common indentation is now the largest equal prefix, and no characters in
  the command are cut off.
- Parser: file with UTF-8 BOM (Notepad, PowerShell) was rejected.
- Parser: `<if>` with two `<else/>` gave a confusing error on another line.
- Engine: `<set regex>` with optional group that did not participate returned the entire
  section instead of null.
- Engine: with large outputs and many blocks, variables were converted again with each
  block (a script with 2 thousand blocks with 5 MB of output fell from 2 min to 3 s).
- Templates: `true`/`false` came out as `True`/`False` (broke NETCONF XML); null output
  `none`; the line break at the end only disappeared when the text had `{{ }}`.
- Values with zero on the left (`007`) became numbers in `<vars>`, `<set value>` and
  `--var`.
- Terminal: window title (`ESC]...BEL`), charset change (`ESC(B`), cursor movement and
  line deletion (`ESC[nD`, `ESC[K`) dirty the output.

### Changed

- Within `<wait>`, a block with `on_error="continue"` that fails does not ruin the
  attempt, unless it is the last one.
- "Plugin" is now called **adapter** throughout the project (`BlockKind::Adapter`, PLAN
  and README).

### Added

- `Engine::register_transport` for external transport (adapters and tests); Registered
  tags pass validation.
- `pongate_template::Context` (variables already converted) and fuel and output size
  limits in the templates.
- `MockProtocol` in `pongate-testkit`: programmable transport that grants the
  `Transport` contract.
- Property tests (proptest) of the parser, templates, terminal and one test per engine
  model; edge cases; fuzzing targets in `fuzz/`.
- CI: coverage job (cargo-llvm-cov, minimum of 78% of lines) and job with 10 thousand
  cases of ownership and fuzzing.
- PLAN: design of rollback (`<transaction>`, confirmed-commit, `pongate rollback`) and
  distributed agents.

## [0.8.0] - 2026-12-20

### Added

- History of executions in the database (`pongate-history`), in the four databases
  (SQLite, PostgreSQL, MySQL/MariaDB and MongoDB), in the table/collection
  `pongate_runs`. Each execution stores origin (`manual`, `schedule` or `api`) and name
  of the schedule/client, user, machine, script (name, path and content), device,
  credential names (never secrets), input variables, start, end, duration, status and
  error.
- Each step is recorded: blocks with what was sent (already with variables), attributes,
  raw and structured output, error, failed attempts and duration; defined variables,
  `<log>` and `<wait>` tempo.
- `pongate run` records the execution by default (`running` status at the beginning,
  updated at the end) and shows the id. Options `--no-history`, `--trigger`,
  `--trigger-name` and `--user`. With `--json`, the report brings `history_id`.
- `pongate history list` (filters `--device`, `--script`, `--status`, `--trigger`,
  `--since`, `--until`, paging with `--limit`/`--offset`, `--json`), `pongate history
  show ID|começo-do-id|last` (`--full`, `--json`) and `pongate history prune
  --older-than 90d`.
- Trait `Store` with `insert_run`, `update_run`, `get_run`, `list_runs`, `count_runs`
  and `delete_runs_before`.
- The engine's `BlockStarted` event brings the body and attributes with the variables
  already applied.

## [0.7.0] - 2026-12-20

### Added

- SNMP transport (`pongate-snmp`) and `<snmp>` blocks in scripts: v1 and v2c over UDP
  with its own BER encoding (no native dependency). Operations `get`, `get-next`,
  `walk`, `bulk-walk` and `set` (types `i`, `u`, `c`, `t`, `s`, `x`, `a`, `o`), with
  `timeout`, `retries`, `max_repetitions` and `max_rows`.
- Output in `x.raw` (net-snmp format) and `x.structured` with `varbinds`, `values` by
  OID, `value` (a single value) and `by_index` (walk). Agent's `error-status` becomes a
  failure with the OID; in v2c, `noSuchObject`/`noSuchInstance` are returned as the
  value `null`.
- Credential per protocol: `--credential-for snmp=NOME` in `device add`, `device edit`,
  `group add`, `group edit` and `run` (with `--unset-credential-for` in the edit).
  Inheritance equal to the general credential; `device show` shows the origin.
  Credentials used only by protocol also prevent removal and account on `credential
  list`.
- `pongate run --snmp-port` and `PONGATE_SNMP_COMMUNITY` to run `<snmp>` without vault;
  a script with just `<snmp>` does not need a user.
- `RunInput.credentials` in the engine (credential per protocol).
- Example `examples/snmp.pg` and fake SNMP agent on `pongate-testkit`.

## [0.6.0] - 2026-12-20

### Added

- Transport NETCONF (`pongate-netconf`) and `<netconf>` blocks in scripts. Runs over the
  SSH subsystem `netconf` (port 830) with the same credential and key verification as
  the SSH host; change the `<hello>`, use framing 1.1 (pieces) when the device supports
  it and 1.0 (`]]>]]>`) when not.
- Operations `get`, `get-config`, `edit-config`, `copy-config`, `delete-config`, `lock`,
  `unlock`, `commit` (with `confirmed` and `confirm_timeout`), `discard-changes`,
  `validate`, `capabilities` and free RPC. Subtree filter in the body or XPath in the
  `filter` attribute.
- Response in `x.raw` (`<rpc-reply>` XML) and `x.structured` (JSON: content of `<data>`
  or `{"ok": true}`), usable in templates (`{{
  cfg.structured.interfaces.interface[0].name }}`) and `<set/>`. `<rpc-error>` with
  severity `error` causes the block to fail.
- `pongate run --netconf-port` (or `--port netconf=830` in inventory). `--timeout` is
  valid as the limit for each RPC.
- Example `examples/netconf.pg`, with the CLI output used in NETCONF.
- Fake NETCONF server on `pongate-testkit` (fake SSH server subsystem, with `running`,
  `candidate`, `lock` and errors).
- Public `SshClient` on `pongate-ssh`, for other protocols over SSH.

## [0.5.0] - 2026-12-20

### Added

- Transport Telnet (`pongate-telnet`) and `<telnet>` blocks in scripts, with the same
  attributes as `<ssh>` (`mode="config"`, `expect`, `timeout`, `as`, `on_error`).
  Negotiates the terminal (VT100, window 200x24), rejects unknown options, logs in by
  answering `Username:` and `Password:` (also devices that only ask for the password or
  opens directly to the prompt), enters the `enable` and turns off paging via the
  driver.
- A script can mix `<ssh>` and `<telnet>` on the same device: each protocol opens its
  session and the output of one becomes variable in the other. Example in
  `examples/telnet_ssh.pg`.
- `pongate run --telnet-port` (the door can also come from the inventory with `--port
  telnet=2323`). `--timeout` and `--connect-timeout` are valid for Telnet.
- `FakeTelnetServer` on `pongate-testkit` for testing without device.

### Changed

- `parse_duration` and the blocks' `timeout` attribute went to `pongate-core`
  (`BlockRequest::timeout`), and the CLI attributes to `BlockOptions` from
  `pongate-drivers`, so all transports use the same code.

## [0.4.0] - 2026-12-20

### Added

- Tag `<wait>` in scripts, with three uses:
  - `<wait seconds="10"/>`: fixed pause (accepts fraction, e.g.: `0.5`).
  - `<wait> ... </wait>` without pattern: repeats the blocks inside until they respond
    without error (e.g. the device returns after a reload).
  - `<wait until="texto">` or `<wait regex="...">`: repeats until the output of the last
    block (or the variable in `from`) contains the text or matches the regex.
  Attributes `timeout` (default 300 s), `interval` (default 5 s), `seconds` as initial
  hold, `on_error="fail|continue"` and `as` (guard `matched`, `attempts`, `duration_ms`
  and `raw`). Within `<wait>`, block error becomes a retry (the session is reopened)
  instead of stopping the script. Example in `examples/wait.pg`.
- Event `Wait` in the engine; the CLI shows each attempt as `... [linha] <wait> ...`.

### Changed

- MSRV is now Rust 1.94.
- SQLite, PostgreSQL and MySQL use `sqlx` 0.9 (SQLite reverts to `sqlx`, with the
  updated built-in SQLite). With this, the corrected `rsa` takes the place of the
  vulnerable one and the `.cargo/audit.toml` is no longer necessary.

## [0.3.0] - 2026-12-20

### Added

- `pongate-store`: persistence layer with trait `Store` and four databases, each behind a
  feature: SQLite (default, local file via `rusqlite` with SQLite embedded), PostgreSQL
  and MySQL/MariaDB (`sqlx`) and MongoDB (official driver). The database is chosen by URL
  (`--db` or `PONGATE_DB`); a schema-less path is an SQLite file. Passwords in the URL
  are masked in messages.
- `pongate-inventory`: device, groups and credentials for any database. Groups pass
  credentials and variables to members (the last group wins, device variables win over
  group variables). References checked: group or credential in use cannot be removed.
- Credential vault: secrets encrypted with AES-256-GCM, nonce randomized by value and
  tied to the credential name. The master key is outside the database (file `master.key`
  with permission 0600 or variable `PONGATE_MASTER_KEY`) and a key other than the
  original is rejected.
- Inventory import/export in YAML, without secrets (`examples/inventory.yaml`).
- CLI: `pongate vault init|status`, `pongate credential add|list|show|remove` (secrets
  only via environment variable or typed without echo), `pongate group
  add|edit|list|show|remove`, `pongate device add|edit|list|show|remove`, `pongate
  inventory import|export` and `pongate databases`.
- `pongate run script.pg --device sw01`: Data, inherited variables and credential come
  from inventory (`device.vars.*` in script). `--credential` uses a vault credential
  also with `--host`.
- CI with real PostgreSQL, MySQL and MongoDB running the same SQLite test battery.
- `.cargo/audit.toml` ignores RUSTSEC-2023-0071 (`rsa`, unpatched), which only enters
  via `sqlx-mysql` login without TLS.

### Changed

- CLI errors come out as `erro: ...`.
- `pongate run`: `--host` is no longer mandatory (use `--host` or `--device`); `-u` is
  only required without `--device`/`--credential`.

## [0.2.0] - 2026-12-20

### Added

- `pongate-drivers`: vendor drivers in TOML (embedded `generic` and `cisco_ios`,
  plus user ones via `--drivers-dir`) with prompt regex, pagination, enable,
  configuration mode and error patterns.
- `CliSession`: Interactive CLI dialog over any byte stream. Detects the end of the
  command via the prompt, responds to `--More--` alone, removes the echo, handles
  `\r`/backspace/ANSI, monitors the hostname change and transforms `% Invalid input` and
  the like into a block error.
- `pongate-ssh`: SSH transport with PTY over `russh`. Login by password,
  `keyboard-interactive` and private key; enable password; host key verification
  (`accept-new`, `strict`, fixed fingerprint or `accept-any`). `mode="config"`,
  `timeout` and `expect` attributes in `<ssh>`.
- `pongate-template`: `{{ var }}` interpolation with Jinja filters; undefined variable
  is an error.
- `pongate-engine`: Runs `<vars>`, `<ssh>`, `<set/>` and `<log>` on one rig, with the
  output of each block in `as="x"` (`x.raw`, `x.lines`, `x.status`, `x.duration_ms`),
  `on_error="fail|continue|retry(N)"` and live events. Features not yet supported are
  refused before connecting.
- CLI `pongate run script.pg --host ... --platform cisco_ios` (readable output or
  `--json`) and `pongate drivers`.
- `pongate-testkit` (unpublished): Fake Cisco IOS and local SSH server to test
  everything without device.
- Example `examples/cisco_vlan.pg`.

### Changed

- `Device` gained `ports` (port per protocol) and trait `Transport` gained
  `default_port()`.
- MSRV is now Rust 1.89 (required by `russh`).

## [0.1.0] - 2026-12-20

### Added

- Workspace Cargo with `crates/` and `bins/`, shared lints (`unsafe_code` prohibited,
  `unwrap`/`expect` only in tests).
- `pongate-core`: `Device`, `Credential` (password, SSH key, SNMP v2c and v3), `Secret`
  which never appears in logs, `Output`, `Error` and the trait `Transport`.
- `pongate-script`: parser of `.pg` scripts with raw content blocks, `<vars>`, `<set>`,
  `<if>`/`<else/>`, `<for>`, `<log>`, `<rhai>`, plugin tags (`<zabbix:ack/>`) and errors
  with row and column.
- CLI `pongate validate` to check scripts.
- CI on Linux, macOS and Windows, MSRV, dependency auditing and release workflows with
  binaries for 5 platforms.
