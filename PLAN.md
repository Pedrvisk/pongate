# pongate: Plano

Automation for multi-manufacturer network device, written in Rust, with support for
various protocols (SSH, Telnet, NETCONF, SNMP and others), HTTP API, cron scheduling and
fully customizable scripts.

## 1. Objective

- Run against a device using explicit connection parameters (host/IP, port, username
  and password or key), without requiring it to be registered in Pongate.
- Keep local inventory as an optional convenience. External inventory sources can be
  added separately; they are not required for direct CLI runs.
- Write **execution scripts** that mix protocol blocks (`<ssh>`, `<telnet>`,
  `<netconf>`, `<snmp>` ...) and use the output of each block as a **variable** in the
  following blocks.
- Run scripts on demand (CLI or API) or **scheduled by cron**.
- Run on many devices in parallel, with execution history.
- Be extensible with **adapters**: multiple adapters installed at the same time, each
  one being able to add script tags, protocols, drivers, filters, API routes and own
  data (section 8).

## 2. Architecture (crates workspace)

```
pongate/
├── Cargo.toml                 # [workspace], versões compartilhadas
├── crates/
│   ├── pongate-core/          # domain types, errors, trait Transport
│   ├── pongate-script/        # script parser (<ssh>, <netconf> ...) + AST
│   ├── pongate-template/      # variables and templates ({{ var }}), filters
│   ├── pongate-engine/        # executor: runs AST on devices
│   ├── pongate-inventory/     # device, groups, credentials (vault)
│   ├── pongate-store/         # trait Store + SQLite (default), PostgreSQL, MySQL/MariaDB, MongoDB
│   ├── pongate-history/       # bank execution history
│   ├── pongate-schedule/      # schedules: selector + cron + limited parallelism
│   ├── pongate-runner/        # round execution (CLI, scheduler and API)
│   ├── pongate-auth/          # API keys (scopes, hash, expiration)
│   ├── pongate-api/           # REST API (axum) + OpenAPI
│   ├── transports/             # Current built-in transports; migration target is
│   │                            # separately installable protocol adapters
│   │   ├── pongate-ssh/       # Current SSH transport (russh)
│   │   ├── pongate-telnet/    # Current Telnet transport
│   │   ├── pongate-netconf/   # Current NETCONF over SSH subsystem
│   │   └── pongate-snmp/      # Current SNMP v1/v2c/v3
│   ├── pongate-drivers/       # profiles by manufacturer + CliSession (prompt, pagination, enable)
│   └── pongate-testkit/       # fake device and servers for testing (unpublished)
└── bins/
    └── pongate/               # binary package: CLI `pongate` (run, validate, inventory,
                               # schedule, apikey...) and `src/bin/pongated.rs` (API + scheduler)
```

Dependency rules (bottom to top, no cycles):

- `pongate-core` does not depend on any other crate in the project.
- Transports only depend on `core` (and `drivers` for SSH/Telnet).
- `engine` depends on `core`, `script`, `template` and transports by *feature flags*
  (`ssh`, `telnet`, `netconf`, `snmp`), so you can compile only what you need.
- `store` only depends on external crates; `inventory` depends on `core` and `store`.
- `api` and `scheduler` depend on `engine`, `inventory` and `store`.
- `adapter-host` depends on `core` and exposes a `Registry` that `engine`, `api`, and
  `scheduler` query. Native protocols register on the same `Registry`, so adapter and
  built-in are treated the same.
- Binaries only do the "gluing".

### 2.1 Transport Trait

Every protocol implements the same interface, the engine doesn't know which one it is:

```rust
#[async_trait]
pub trait Transport: Send {
    async fn connect(&mut self, target: &Target, creds: &Credential) -> Result<()>;
    async fn execute(&mut self, block: &Block, vars: &Vars) -> Result<Output>;
    async fn close(&mut self) -> Result<()>;
}
```

`Output` stores `raw: String`, `lines`, `structured: Option<serde_json::Value>` (NETCONF
XML and SNMP varbinds become JSON), `duration` and `status`.

One session per (device, protocol) is opened on demand and reused throughout the entire
script. Direct CLI runs must accept host/IP, port and credentials without inventory
lookup. IPv6 literals are supported, with bracket-aware address formatting wherever an
address and port are combined (for example `[2001:db8::10]:22`).

## 3. Script Format

`.pg` file (text). Protocol tags with **raw** content: everything between `<ssh>` and
`</ssh>` is sent as is (after interpolating `{{ }}`), so commands with `<`, `>` or `|`
do not break the parser.

```xml
<vars>
  vlan = 120
</vars>

<ssh as="ver">
show version
</ssh>

<set var="model" from="ver" regex="Model number\s*:\s*(\S+)" />

<ssh as="cfg" mode="config">
vlan {{ vlan }}
 name CUSTOMER_{{ device.name | upper }}
</ssh>

<netconf op="get-config" source="running" as="ifaces">
  <filter type="subtree">
    <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces"/>
  </filter>
</netconf>

<snmp op="get" as="uptime">
1.3.6.1.2.1.1.3.0
</snmp>

<if cond="model starts_with 'WS-C3850'">
  <ssh>write memory</ssh>
</if>

<for item="i" in="ifaces.interfaces.interface">
  <ssh>show interface {{ i.name }}</ssh>
</for>

<log>{{ device.name }}: {{ model }}, uptime {{ uptime.value }}</log>
```

Common attributes throughout block: `as` (output variable name), `device`/`group`
(target, default = current device), `timeout`, `on_error="fail|continue|retry(3)"`,
`expect` (prompt regex, SSH/Telnet), `parse="textfsm:template|regex|json|xml"`.

Available variables: `device.*` (inventory data), `vars.*`, previous exits by name
(`ver.raw`, `ver.lines[0]`, `ifaces.structured...`), `env.*` and `run.*` (id, time, who
fired).

Escape by destination (v0.12.1): in the body of `<ssh>`, `<telnet>` and `<snmp>` (one
line per command) a value with a line break or control character is an error, so a
variable does not become an extra command; in the body of `<netconf>` the value is
escaped as XML. `| safe` releases on purpose. Attributes, `<log>` and `<set>` do not
change.

Transaction: `<transaction>` with steps, `<rollback>` immediately after each unraveling
step, and optional `<verify>` at the end (section 12).

Wait: `<wait seconds="N"/>` pause; `<wait> blocos </wait>` repeats the blocks until they
respond without error and, if there is `until="texto"` or `regex="..."`, until the
output (of the last block or of the variable in `from`) hits. `interval`, `timeout`,
`on_error="fail|continue"` and `as`. Block error within `<wait>` becomes a new attempt
with the session reopened.

Logic: `<if>`, `<for>`, `<set>` cover the basics. For heavier logic, a
`<rhai>...</rhai>` block (Rhai built-in language) with access to the same variables. So
we don't invent a programming language inside the tags.

## 4. Inventory and credentials

- `Device { name, host, platform, kind, ports, groups, tags, vars }` + optional own
  credential (by name).
- `Group { name, description, credential, kind, vars }`.
- **Device types** (v0.10): `DeviceKind { name, label, description, source }`, where
  `source` is `builtin` (router, switch, firewall, olt, onu, access_point,
  wireless_controller, load_balancer, bras, radio, cpe, server, ups, other) or `custom`
  (`device_kinds` collection in the database, created by CLI/API/import). Built-ins are
  read-only. Device kinds belong to inventory, not adapters. Scripts handle
  kind-specific logic. A device without its own `kind` inherits it from the first
  group that defines one. Unknown kinds are rejected. Kinds in use cannot be removed.
  It is located at `device.kind` in the script and history, and is the main target
  selector for schedules (section 7).
- `Credential { name, kind: Password | Key | SnmpCommunity | SnmpV3{...} }`
- Group inheritance → device: group variables in the order of the list (the last one
  wins), device variables beat those of the groups; device credential or the first group
  that has one.
- `platform` chooses the driver (`cisco_ios`, `huawei_vrp`, `juniper_junos`,
  `mikrotik_routeros`, `generic`...).
- Secrets encrypted at rest with AES-256-GCM: random nonce by value, versioned format
  (`1 || nonce || cifrado`) and the credential name as associated data. 256-bit master
  key out of the database (file 0600 or `PONGATE_MASTER_KEY`), with an verification value in the database
  to reject wrong key. They never appear in logs, export or the API.
- References (device group, group credential) are checked in `pongate-inventory`, not by
  foreign key, to be valid equally in all databases.
- Device kinds (built-in and custom) are currently stored with inventory records. The
  new direct-run path must not require `devices`, `groups` or `credentials` records.
- External inventory is a future provider interface, not part of the first direct-run
  slice. Prefer read-only discovery and an explicit credential mapping when providers
  are introduced; do not silently copy external credentials into the Pongate vault.

### 4.1 Databases

`pongate-store` defines the trait `Store`: JSON records identified by name within a
collection (`devices`, `groups`, `credentials`, `meta`, and then `runs`, `schedules`,
adapter data). Every business rule is above it, so any database that keeps a document by key
will do.

| Database | Implementation | Feature |
| --- | --- | --- |
| SQLite (default) | `sqlx`, embedded SQLite, local file in WAL | `sqlite` |
| PostgreSQL | `sqlx` + rustls | `postgres` |
| MySQL/MariaDB | `sqlx` + rustls, names with `utf8mb4_bin` | `mysql` |
| MongoDB | official driver `mongodb`, native document | `mongodb` |

SQL uses a `pongate_records (collection, name, data)` table; MongoDB uses a
`pongate_<coleção>` collection with the name `_id`. The execution history has its own
table, `pongate_runs (id, started_at, device, script, status, trigger, data)`, with
indexes on the filter columns and the complete document in `data` (in MongoDB, the
`pongate_runs` collection). The database is chosen by URL (`--db`/`PONGATE_DB`). The same
battery of tests runs on all four (SQLite always; the others on CI with real services).

In Unix, the SQLite file is created with permission 0600 (only the owner); a file that
already exists is tightened to 0600 when possible (v0.13).

## 5. Manufacturer Drivers (SSH/Telnet)

This section describes the current built-in CLI behavior during the migration. Keep
manufacturer-specific command parsing in `pongate-drivers`; protocol adapters should
reuse it rather than embedding vendor prompts into the core. The destination address
must remain a host/IP plus a separate port, never a host string that is split on `:`.

The hardest part of interactive CLI is knowing when the command has finished. Each
driver defines:

- prompt regex (normal, enable, config);
- command to turn off paging (`terminal length 0`, `screen-length 0 temporary` ...);
- how to enter/exit enable/config mode;
- error patterns (`% Invalid input`, `Error:`) that result in block failure.

Built-in TOML drivers (`crates/pongate-drivers/drivers/*.toml`) + possibility for the
user to register their own without recompiling (`--drivers-dir`). The dialog logic with
the CLI (`CliSession`) is in `pongate-drivers` and works over any stream of bytes, so
SSH and Telnet use the same code.

- The current `pongate run` command supports direct `--host`, `--port`,
  `--username`, and credential input as well as `--device`. Direct connection mode
  must not require inventory registration; passwords and key passphrases must not be
  exposed in shell history, logs, or run history. Keep inventory mode for schedules,
  API runs and users who want saved device profiles.
- SSH host-key verification can be explicitly disabled with `--host-key accept-any`.
  This is an unsafe lab-only mode and must remain an explicit opt-in; normal runs keep
  `accept-new` as the default and reject changed keys.
- A separate history database does not require moving the inventory into it. Keep the
  existing storage behavior backwards-compatible while direct mode and external inventory
  providers are introduced deliberately.

## 6. API (pongated) (v0.12)
`pongated` serves the REST API (axum) and runs the scheduler in the same process, with
the same lock per device (`DeviceLocks`): API and cron never touch the same device at
the same time. The execution is in the `pongate-runner` crate, used by the CLI, the
scheduler and the API.

- All in `/api/v1`, JSON both ways, errors like `{"error": "..."}`.
- Key authentication (`pongate-auth`): `pgk_<prefixo>_<segredo>` on `Authorization:
  Bearer` or `X-API-Key`. The database stores name, scope, prefix, SHA-256, expiration, last
  use and revocation (`api_keys` collection); the key only appears at creation (`pongate
  apikey create`).
- Scopes: `read` (query), `run` (query + `POST /runs` and `POST /schedules/{name}/run`),
  `admin` (everything, including registration, credentials and scripts).
- Routes: `/health` and `/openapi.json` (keyless), `/me`, `/devices`, `/groups`,
  `/kinds`, `/credentials` (CRUD; secrets in and never out), `/scripts` (daemon scripts
  folder; `PUT` validates before writing), and `/scripts/validate`, `/runs` (folder
  script or text + targets by name or selector; `wait` or 202 and progress in
  `/runs/{batch}`), `/schedules` (CRUD with next trigger and current targets) and
  `/schedules/{name}/run`, `/history` (filters and pagination) and `/history/{id}`.
- Every batch of the API runs in its own task (also with `wait`), so the client giving
  up does not interrupt execution; `pongated` stops at Ctrl+C or SIGTERM waiting for the
  API and scheduler runs, and when it goes up, it closes the API executions of this
  machine that remained `running` (v0.12.1) as interrupted.
- The last use of a key is in `meta` (`api_key_used:<nome>`), outside the key registry:
  the conference never rewrites the key and does not undo a revocation made at the same
  time (v0.12.1).
- API executions go into history with origin `api` and key name as user; manual
  triggering of a schedule has the origin `schedule` and the name of the key as user.
- v0.13: the `run` key only runs scripts from the daemon folder; `source` (free text)
  and `host_key: accept-any` require `admin`. `secret_vars` enter the template but are
  masked (`***`) from the history. The key check searches for the prefix in an index in
  memory (renewed every 5 s), without reading all the keys with each request. API and
  scheduler share a pool of connections only. `--known-hosts`/`PONGATE_KNOWN_HOSTS`
  defines the host key file; reading and writing it runs outside the runtime, one write
  at a time. Script recording is atomic (temporary file + rename).
- OpenAPI 3.1 handwritten (`crates/pongate-api/src/openapi.json`); a test checks that
  every route in the specification exists on the router.
- After: live events (SSE) in `/runs/{batch}/events`, RBAC per device group, adapter
  routes.

## 7. Scheduling (v0.11)

- A schedule links **a script** to **an device selector** and **a cron expression**
  (crate `pongate-schedule`, collection `schedules` in the inventory database). The selector
  (`pongate_inventory::Selector`) is resolved in the database with each trigger, so a new piece
  of device enters alone in the next batch: `kind` (effective, with group inheritance),
  `platform`, `group`, `tag` and name. Different criteria add up (AND), the same
  repeated criteria is worth any value (OR), and the values accept `*` (`huawei*`).
  Wrongly written type, group and device are rejected in the registration.
- Limited competition by schedule (`max_parallel`, pattern 3, up to 64):
  `buffer_unordered` on the device list; when one finishes, the next comes in. Failure
  of a device (no credential, unknown platform, block with error, network) becomes a
  `failed` result and not for others.
- 5 (minute) or 6 (second first) fields cron, `@daily` etc., with optional time zone
  (`chrono-tz`); without a time zone, the machine's local time is valid.
- `pongate schedule daemon` rereads the list every turn (maximum 30 s), so edits are
  valid without restarting. Missed triggers when the machine is stopped become a single
  batch (the most recent). A schedule that is still running has the trigger skipped (no
  queue). A per-device lock prevents two schedules from using the same device at the
  same time. Ctrl+C waits for batches in progress.
- v0.13: one task per device (with semaphore of `max_parallel`), so parallelism is real;
  the device lock is taken before counting time, and `device_timeout` cuts a locked
  device without stopping the others. With `pongated` and `schedule daemon` on the same
  database, only one leader fires (record `scheduler_leader` in `meta`, renewed every tick,
  taken over by another after 90 s without renewal; it is a best-effort lock, without
  compare-and-swap). With the database out, the scheduler does not advance the last trigger and
  tries again on the next tick.
- Each piece of device in the batch becomes an execution in the history with origin
  `schedule`, `trigger_name` = schedule name and `batch` = batch id; the summary of the
  last batch is in the schedule itself (`last_run`).
- CLI: `pongate schedule add|edit|list|show|enable|disable|remove|run-now|daemon`;
  `run-now --dry-run` shows who would enter.
- After: `pongated` service with the API; configurable overlay policy (`skip`/`queue`);
  `<inventory kind="olt" as="olts"/>` + `<for>` inside the script for advanced cases.

## 7.1 Execution history (v0.8)

`pongate-history` writes each run to the inventory database across all four databases. The
execution enters status `running` before the first block and is updated at the end, so
an interrupted execution remains visible.

- Source: `manual` (CLI), `schedule` (cron) or `api`, with name of the schedule/client,
  user and machine.
- Script (name, path and content at the time), device, credential names (general and per
  protocol; never the secret), input variables, start, end, duration, status (`running`,
  `ok`, `failed`) and error.
- Steps in order: blocks (what was sent with variables, attributes, raw and structured
  output, error, failed attempts, duration), defined variables, `<log>` and progress of
  `<wait>`. Outputs above 1 MiB are trimmed with warning, and the entire run is left
  with a maximum of 8 MiB (larger outputs are trimmed), to fit within MongoDB's
  (v0.12.1) 16 MB limit.
- Status `rolled_back` (v0.14) when a `<transaction>` was completely undone; `backups`
  with the configuration saved before the changes and `rollback_of` in the run that
  restored a backup (section 12).
- Secrets outside the history (v0.13): passwords, enable, community and passphrases of
  the credential used, `--secret-var`/`secret_vars` values and what passes through the
  `| secret` filter become `***` in commands, outputs, variables and errors before
  recording (values with less than 3 characters are not masked).
- Filters differentiate case and accents in all databases (in MySQL the columns
  `device`/`script` are `utf8mb4_bin`, with automatic migration).
- Ids sortable by time (`<ms em hexa>-<aleatório>`); query by id, start of id or `last`;
  filters by device, script, status, origin and period, with pagination. It's the same
  query that the API will expose in `GET /api/v1/runs`.
- CLI: `pongate history list|show|prune`; `pongate run` writes by default
  (`--no-history`, `--trigger`, `--trigger-name`, `--user`).

## 8. Adapters

The kernel executes blocks; what is "extra" arrives per adapter, and several adapters
run together. An adapter brings **script tags** (new protocol, API from another system,
text processing) and **vendor drivers**. The type of device does NOT come from the
adapter: it is in the registration (section 4).

### 8.1 Registry and installation

- `pongate-adapter-host` loads only trusted native executables. A package contains
  `pongate-adapter.toml`, an executable named by `native` under `[adapter]`, and
  any declared `drivers/*.toml` files. The manifest has a name, SemVer version
  and description. Device kinds stay in the inventory.
- `pongate adapter install <name-or-path>` requires explicit consent in an
  interactive terminal on every install or update. A local path can name the
  package directory or its manifest. Named installs use the separate
  [official catalog](https://github.com/Pedrvisk/pongate-adapters), verify the
  selected target's assets against pinned SHA-256 hashes and stage the package
  before installation. Use a local package offline. Missing or invalid catalog
  packages do not fall back to another runtime.
- The registry stores trust, enablement, configuration and extra grants in
  `state.toml`. `pongate adapter list|show|config|allow|deny|enable|disable|remove`
  manages installed packages. Use `--adapters-dir` or `PONGATE_ADAPTERS_DIR` to
  share the registry with `pongated`. `GET /api/v1/adapters` reports loaded adapters.
- The engine registers tags under both `tag` and `adapter:tag`. Enabled protocol adapters replace
  the matching built-in factory in one registry used for validation and execution.
  Control tags remain reserved. Enabled adapters can also contribute vendor driver files.

### Native worker protocol

`[provides] device_credentials = true` opts a worker into the IPC v1 device credential extension. The host resolves named credentials under the existing grants, otherwise uses the selected device credential. Only SSH receives `private_key` and optional `passphrase` instead of `password`. Only SSH and Telnet receive optional `enable` alongside `password`. The SDK exposes `DeviceRequest` and `device_worker_loop`; legacy workers retain their request schema. Keys never fall back to password fields.

- The host starts up to four persistent workers on demand per loaded adapter.
  Each worker serves one request at a time. The block deadline
  covers waiting for a worker and the exchange. A timeout, cancelled exchange
  or broken protocol discards the worker. Later calls can spawn a replacement.
- Protocol version `1`: every request on stdin and reply on stdout starts with
  a four-byte unsigned big-endian payload length, followed by UTF-8 JSON. Each
  payload is at most 16 MiB. Reserve stdout for frames and flush each reply.
  A request contains `version`, `session` (an opaque unsigned 64-bit ID),
  `tag`, `target` (`host`, `port`, `platform`),
  `body`, `attrs`, `vars`, `config`, `db` (allowed database destinations) and
  `credential` (the selected, permitted vault credential or `null`). A reply
  contains `version` and exactly one of `output` (`raw` and optional `parsed`)
  or `error` (string). `parsed` is exposed as `structured` in scripts. The host
  does not surface worker error strings or stderr, which might contain secrets.
  Workers have no session affinity and timed-out calls are not retried.
- The worker runs without a shell and does not inherit the host's environment
  (except `SystemRoot` on Windows). This is not a sandbox: filesystem and
  network access are limited only by the OS permissions of the host account.
  Manifest permissions control what pongate passes to the worker, not the
  worker's operating system access. The worker implements its own data access.
- The external MySQL package provides `<mysql>` and enforces the database allowlist
  supplied with each request. The Datacom package provides the `datacom_dmos`
  driver and `<datacom>` parser. The Datacom worker processes output from the
  script and does not connect to the device.

### 8.2 Next extension points

| Extension point | Example |
|---|---|
| **Filter/template function** | `{{ ver.raw \| parse_huawei_version }}` |
| **Parser** | `parse="myadapter:interfaces"` |
| **Execution hook** | `before_run`, `after_block`, `on_error` (e.g. notify Telegram) |
| **API Routes** | `/api/v1/adapters/backup/...` |
| **Own data** | collections with adapter prefix |
| **Inventory Source** | synchronize device from an IPAM, CMDB or spreadsheet |

### 8.3 Direction: installable protocol adapters

The adapter owns protocol-specific transaction operations: open/reuse the session,
commit or discard when the protocol supports it, and execute compensating commands.
The engine owns step ordering, reverses completed steps across protocols, and records
rollback failures. Preserve existing `.pg` tags, inventory and credentials.

#### Follow-up: `pongate-adapter-sdk`

Pongate owns the host, SDK network grant checks and optional `session` worker loop. The SSH transport parses host key policies for SSH and NETCONF. [pongate-adapters](https://github.com/Pedrvisk/pongate-adapters)
owns the independent native packages, examples, package validation,
CLI integrations, target-specific releases and reviewed catalog. Its builds use a
sibling Pongate checkout. Pongate builds without an adapter checkout.

SSH, Telnet, NETCONF and SNMP can be installed independently. Installed adapters
override matching tags. Disable them to use built-in capabilities such as key authentication.
`pongate run` must keep a direct-connection path accepting host/IP, port, username and
password or key without requiring a device record. Adapters receive the target and
selected credential through the existing host IPC contract. IPv6 must work end to end,
including SSH connection setup and host-key lookup, not only CLI parsing. Preserve the
`.pg` tags and define an update and rollback path for packages. The official catalog
contains only published, reviewed native releases; local package installation remains
necessary when a release is not yet listed in the catalog.

SSH and SNMP are optional adapters. A native session pins one worker until close
or failure. The host supplies the selected password or community, and a worker
can use explicit block credentials instead. SSH reconnects when the login changes.
Keep built-ins available for unsupported features, including SSH keys, backup
and transaction operations. Telnet and NETCONF still use built-in transports
by default. Verify session lifecycle and rollback before removing fallbacks.

## 9. Suggested Stack

| Area | Crate |
|---|---|
| Async | `tokio` |
| SSH/NETCONF | `russh` (pure Rust) |
| Telnet | own implementation (simple IAC negotiation) |
| SNMP | `snmp2` (v1/v2c/v3) |
| XML | `quick-xml` |
| Templates | `minijinja` |
| Embedded logic | `rhai` |
| Adapters | `tokio::process` (framed JSON over stdio) |
| API | `axum` + `utoipa` |
| Database | `sqlx` (SQLite/PostgreSQL/MySQL) and `mongodb` |
| Safe | `aes-gcm` (AES-256-GCM), `zeroize` |
| Cron | `croner` |
| CLI | `clap` |
| Logs | `tracing` |
| Errors | `thiserror` (libs), `anyhow` (bins) |

## 10. Roadmap

1. ✅ **Foundation**: workspace, `core`, CI (fmt, clippy, test), script parser with
   snapshot tests.
2. ✅ **SSH CLI**: `pongate-ssh` + `generic` and `cisco_ios` drivers; `pongate run
   script.pg --host x` working with variables.
3. ✅ **Inventory and vault**: CRUD, groups with inheritance, encrypted credentials,
   import/export YAML; SQLite, PostgreSQL, MySQL/MariaDB and MongoDB.
4. ✅ **Telnet** (v0.5): `pongate-telnet` with option negotiation and login, reusing
   `CliSession` from SSH; a script can mix `<ssh>` and `<telnet>` on the same device.
5. ✅ **NETCONF** (v0.6): `pongate-netconf` over the SSH subsystem `netconf`, framing 1.0
   and 1.1, `get`, `get-config`, `edit-config`, `commit`, `lock`/`unlock` and free RPC,
   with the response converted to JSON.
6. ✅ **SNMP** (v0.7): `pongate-snmp` v1/v2c with `get`, `get-next`, `walk`, `bulk-walk`
   and `set`; credential per protocol in the inventory.
7. ✅ **Execution history** (v0.8): each execution and each step recorded in the database
   (manual/scheduled/API source, user, times, status, outputs and variables, without
   secrets) and `pongate history`.
8. ✅ **Fail-safe script engine** (v0.9): property tests and fuzzing of the parser and
   templates, test by engine model with simulated transport, terminal with perforated
   output and ANSI sequences, coverage measured in the CI.
9. ✅ **Device types** (v0.10): OLT, switch, router, firewall... in registration (own or
   inherited from the group), filterable (`pongate device list --kind olt`); custom
   types in the database.
10. ✅ **Schedules** (v0.11, section 7): script + device selector (type, platform, group,
    tag) + cron, with a maximum of N device at the same time, `pongate schedule daemon`
    and history with origin `schedule`.
11. ✅ **Rollback** (v0.14, section 12): `<transaction>`/`<rollback>`/ `<verify>`,
    candidate and confirmed-commit in NETCONF, backup before the change and `pongate
    rollback`.
12. **Engine**: `if/for`, `<inventory>`; more drivers (Huawei, Juniper, MikroTik).
13. ✅ **API + daemon** (v0.12, section 6): REST API with scope keys, OpenAPI and
    `pongated` with the scheduler together.
14. **Distributed agents** (section 13): running from different servers, with automatic
    updating.
15. ✅ **Native adapters** (section 8): trusted workers, script tags, vendor drivers,
    catalog and local installs. Filters, hooks, API routes and adapter-owned data remain proposals.
16. **Parsing**: TextFSM/regex/JSON, `<rhai>`.
17. Extras (many as adapters): SFTP/SCP for backup, gNMI, RESTCONF, web UI,
    notifications (webhook, email).

## 11. Repository Rules

- Every commit with author `Pedrvisk <pedrobrbrpedro@gmail.com>`.
- Language: variables, functions, types, crate names, tags and script attributes in
  **English**. Code comments, `README.md` and commit messages in **Portuguese**.
- `agents.md` is local and is in `.gitignore`.
- Cleaned `cargo fmt` and `cargo clippy -D warnings` before committing.

## 12. Rollback (v0.14)

Undo a change that went wrong, on three levels.

1. **`<transaction>` with `<rollback>` and `<verify>`** in the script. Each step can be
   undone soon after; if a step (or the `<verify>` at the end) fails, the engine runs
   the `<rollback>` of the steps that had already succeeded, in reverse order, and the
   execution ends as `rolled_back` in the history (`failed` if any `<rollback>` fails;
   all are tried). The failed step `<rollback>` and the failed step
   `on_error="continue"` do not run. No transaction within a transaction or within
   `<wait>` (failure becomes an attempt). AST has `Node::Transaction` with `steps:
   Vec<TxStep { node, rollback }>` and `verify`.

   ```xml
   <transaction backup="true">
     <ssh mode="config">vlan {{ vlan }}</ssh>
     <rollback><ssh mode="config">no vlan {{ vlan }}</ssh></rollback>

     <ssh mode="config">interface Gi1/0/1
      switchport access vlan {{ vlan }}</ssh>
     <rollback><ssh mode="config">default interface Gi1/0/1</ssh></rollback>

     <verify><ssh>show vlan id {{ vlan }}</ssh></verify>
   </transaction>
   ```

2. **Native transaction on transport.** Trait `Transport` gained
   `tx_begin`/`tx_prepare`/`tx_commit`/`tx_abort` (default: no native transaction). The
   engine calls `tx_begin` the first time a protocol is used within the transaction. In
   NETCONF with `:candidate`: `lock` in `running` and `candidate`, `discard-changes` to
   start clean, `edit-config` without `target` goes to `candidate`; before `<verify>`,
   `commit confirmed` with `confirm_timeout` (default 120 s) when there is
   `:confirmed-commit`, otherwise `commit`; at the end, confirmation `commit` and
   `unlock`. Failed before commit = `discard-changes`; after the confirmed commit =
   `cancel-commit` (1.1) or close the session (1.0, the device returns alone). The
   `<rollback>` of steps in a natively broken protocol are skipped; if the protocol was
   unable to undo (commit without confirmed), they run. Within the transaction,
   `op="commit"`, `discard-changes`, `cancel-commit`, `lock` and `unlock` are declined.
   A session that crashes in the middle of the native transaction becomes an error
   (pending changes are lost) and the transaction returns.

3. **Backup and restore.** `Transport::backup` (NETCONF: `get-config` from `running`,
   only the contents of `<data>`; SSH/Telnet: `backup_command` from driver, `show
   running-config` from `cisco_ios`) and `Transport::restore` (NETCONF: `edit-config`
   with `default-operation=replace`, from `candidate` + `commit` when it exists; the
   others still do not restore). Request by `--backup` (CLI, scheduling, `backup` in
   API: before the first block) or `<transaction backup="true">` (before the first
   step); the protocol is NETCONF if the script uses it, otherwise the first block is
   not SNMP. It's in `Run.backups` (up to 4 MiB each, masked like the rest) with the
   event `Event::Backup`. `pongate rollback <execução>` reads the backup, searches for
   the current configuration (`Engine::fetch_config`), shows the diff and, with
   confirmation (`--yes` outside the terminal), calls `Engine::restore_config`, which
   saves the configuration from the moment before and records the restoration as a new
   execution with `rollback_of` pointing to the original. Backup cut or with `***` is
   not applied.

After: restore via CLI with `configure replace` by manufacturer (the driver telling you
how), rollback via API (`POST /history/{id}/rollback`) and XML semantic diff.

## 13. Distributed agents (planned)

The central server (`pongated`) does not need to reach all devices. Agents run on
scattered servers (one per site, per client, within each isolated network) and execute
from there.

- **Agent** = the same binary in `pongate agent` mode, with the engine and transports.
  It **opens the connection** to the hub (WebSocket/gRPC over TLS, with mTLS or
  registration token), so there is no need for an open port on the website.
- **Assignment**: each device or group has a `agent` field (with inheritance the same as
  the credential). Without an agent, it runs at the center itself. A group of agents can
  share the load and serve as a reserve.
- **Dispatch**: the central assembles the job (script, variables, credentials decrypted
  only for that job, encrypted with the agent's key) and sends it; the agent returns
  live events, which go to the central history. Secrets are never recorded on the agent.
- **Scheduling**: the central cron dispatches it to the right agent; if the agent is
  offline, the job waits in a queue with a deadline or fails with `agent_offline`,
  depending on the scheduling policy.
- **Automatic update**: the agent informs version and platform; the central offers the
  new version (signed binary from GitHub Releases or internal mirror), the agent
  downloads it, checks the signature, changes the binary and restarts after an
  execution, with an automatic return if it doesn't go up. Configurable `stable`/`beta`
  channel and maintenance window.
- **Health**: heartbeat, version, load and range (connection tests) of each agent in the
  API and CLI (`pongate agent list`).
