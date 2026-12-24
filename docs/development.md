# Development

[README](../README.md) · [Português (Brasil)](development.pt-BR.md)

## Architecture

Workspace with a crate for responsibility. Today there are:

| Crate | What it does |
| --- | --- |
| [`pongate-core`](../crates/pongate-core) | Domain types (`Device`, `Credential`, `Output`), `Secret` that never appears in logs, errors and the `Transport` trait |
| [`pongate-script`](../crates/pongate-script) | Parser and AST of `.pg` scripts, with row and column errors |
| [`pongate-template`](../crates/pongate-template) | `{{ var }}` interpolation with filters |
| [`pongate-drivers`](../crates/pongate-drivers) | Manufacturer drivers in TOML and `CliSession` (prompt, paging, enable, config, errors) |
| [`pongate-snmp`](../crates/transports/pongate-snmp) | SNMP v1/v2c transport with own BER (`get`, `get-next`, `walk`, `bulk-walk`, `set`) |
| [`pongate-ssh`](../crates/transports/pongate-ssh) | SSH transport with PTY (password, keyboard-interactive, key, `known_hosts`) |
| [`pongate-netconf`](../crates/transports/pongate-netconf) | NETCONF transport over SSH (framing 1.0 and 1.1, RFC 6241 operations, XML to JSON) |
| [`pongate-telnet`](../crates/transports/pongate-telnet) | Telnet transport (option negotiation, `Username:`/`Password:` login) using the same `CliSession` as SSH |
| [`pongate-engine`](../crates/pongate-engine) | Run the script on a device and save the outputs as variables |
| [`pongate-store`](../crates/pongate-store) | Trait `Store` (inventory and history) and SQLite, PostgreSQL, MySQL/MariaDB and MongoDB databases |
| [`pongate-schedule`](../crates/pongate-schedule) | Scheduling: script + device selector + cron, with limited parallelism |
| [`pongate-runner`](../crates/pongate-runner) | Executes batches (script on N devices, maximum X at a time, recording in history) for the CLI, scheduler and API |
| [`pongate-auth`](../crates/pongate-auth) | API keys: `read`/`run`/`admin` scopes, expiration, last use and only the hash in the database |
| [`pongate-api`](../crates/pongate-api) | REST API (axum) with OpenAPI 3.1 |
| [`pongate-history`](../crates/pongate-history) | Execution history: each execution and each step recorded in the database, with filters and retention |
| [`pongate-inventory`](../crates/pongate-inventory) | Device, groups with inheritance, credential vault (AES-256-GCM) and YAML import/export |
| [`pongate-adapter-host`](../crates/pongate-adapter-host) | Adapter manifests and registry, sandboxed WASM execution (Component Model, WIT) and trusted native workers (framed stdio) |
| [`pongate-testkit`](../crates/pongate-testkit) | Fake Cisco IOS, SSH, Telnet and NETCONF servers and local SNMP agent for testing (unpublished) |
| [`pongate`](../bins/pongate) | Binaries package: CLI `pongate` (`validate`, `run`, `rollback`, `device`, `group`, `kind`, `credential`, `vault`, `inventory`, `schedule`, `apikey`, `history`, `adapter`, `drivers`, `databases`) and the `pongated` daemon (REST API + scheduler in the same process, in `src/bin/pongated.rs`) |

The full architecture plan is in [PLAN.md](../PLAN.md).

## Roadmap

### Proposal: standard protocol adapters

Ship SSH, Telnet, NETCONF and SNMP with Pongate so a fresh install works offline.
Give each adapter its own `name`, SemVer `version` and `description`. Let users
install an official update explicitly and revert to the bundled version without
changing existing `.pg` tags, inventory or credentials.

Start with SNMP. The current adapter API executes one block at a time and WASM
components cannot open sockets. Validate the transport interface and offline
fallback before migrating the other protocols. SSH, Telnet and NETCONF must
preserve sessions across blocks, including transaction and rollback behavior.

1. **Foundation**: workspace, core, script parser, CI ✅
2. **SSH CLI** with `generic` and `cisco_ios` drivers; `pongate run` working ✅
3. **Inventory and vault** of credentials (SQLite, PostgreSQL, MySQL, MongoDB) ✅
4. **Telnet** with the same CLI as SSH and cross-protocol use (v0.5) ✅
5. **NETCONF** over SSH with JSON structured output (v0.6) ✅
6. **SNMP** v1/v2c with `get`, `walk` and `set` and credential per protocol (v0.7) ✅
7. **Execution history** in the database and `pongate history` (v0.8) ✅
8. **Fail-safe script engine**: property tests, fuzzing, model and coverage in CI (v0.9) ✅
9. **Device types** (OLT, switch, router...) in registration, with custom types (v0.10)
   ✅
10. **Schedules**: script + targets ("all Huawei OLTs") + cron, with a maximum of N
    devices at a time (v0.11) ✅
11. **Rollback**: `<transaction>`/`<rollback>`/`<verify>`, NETCONF in candidate with
    confirmed-commit, backup in history and `pongate rollback` (v0.14) ✅
12. **`if`/`for`** in script, `<inventory>` and more drivers (Huawei, Juniper, MikroTik)
13. **REST API and daemon** `pongated`, with scoped keys and OpenAPI (v0.12) ✅
14. **Agents distributed** across multiple servers, with automatic updating
15. **WASM Adapters**: tags and drivers in isolated components, with permissions in the
    manifest and `pongate adapter` (v0.15) ✅; Datacom catalog and adapter (v0.16) ✅;
    MySQL adapter with host function `sql` (v0.17) ✅; opt-in native workers (v0.18) ✅
16. **Parsing** with TextFSM, regex and JSON; `<rhai>`

## Build and testing

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Tests always run on SQLite. To run the same suite on the other databases, start the
services and provide their URLs:

```bash
docker run -d -p 5432:5432 -e POSTGRES_PASSWORD=pongate -e POSTGRES_DB=pongate postgres:16-alpine
docker run -d -p 3306:3306 -e MYSQL_ROOT_PASSWORD=pongate -e MYSQL_DATABASE=pongate mysql:8.4
docker run -d -p 27017:27017 mongo:7

PONGATE_TEST_POSTGRES=postgres://postgres:pongate@127.0.0.1/pongate \
PONGATE_TEST_MYSQL=mysql://root:pongate@127.0.0.1/pongate \
PONGATE_TEST_MONGODB=mongodb://127.0.0.1/pongate_test \
  cargo test -p pongate-store -p pongate-inventory --all-features
```

Requires Rust 1.95+ (checked on CI). The CI runs on Linux, macOS and Windows, in
addition to checking MSRV, `cargo audit` and a job with real PostgreSQL, MySQL and
MongoDB. SSH tests run on a local SSH server that behaves like a Cisco IOS (login,
enable, `--More--`, configuration mode, VLANs and errors), so no tests need real device.

### Publish to crates.io

Each workspace crate is published separately, and the `pongate` package (with the
`pongate` and `pongated` binaries) depends on them all. The **Publish to crates.io**
workflow (Actions > Run workflow, in `main`) does this in order of dependency with
`cargo publish --workspace`. By default it only rehearses (`--dry-run`: packages and
compiles each crate without shipping); unchecking "Rehearsal only", publish using the
secret `CARGO_REGISTRY_TOKEN`. To test on your machine:

```bash
cargo publish --workspace --dry-run
```

The version of internal dependencies is at the root's `Cargo.toml` (`pongate-core = {
version = "0.17.0", path = ... }`) and goes up along with the workspace version; the
workflow checks this before publishing. A published version cannot be exchanged, only
removed (`cargo yank`).

### How the scripting engine is tested

| Layer | What is tested |
| --- | --- |
| parser | Property tests with thousands of generated scripts: a random AST written as text (indentation, CRLF, comments, Unicode, `<`/`>`/`|` in commands) comes back the same; any text gives script or error with valid line and column, never panic. Plus edge cases one by one (BOM, 1M level nesting, 200K blocks) |
| Templates | Any value enters without escaping or reinterpretation; Giant loops and huge exits stop with error |
| engine | Simulated transport (`MockProtocol` in `pongate-testkit`) that checks the contract of each session: variables between SSH, NETCONF and SNMP, `on_error`, `retry(N)`, drop and reconnection, nested `<wait>`, template errors, sessions always closed, 31 simultaneous executions. A per-model test compares the engine to an independent model across hundreds of random scripts |
| Terminal | Output chopped into 1 to 64 byte chunks (UTF-8 cut in half), multi-vendor paging, ANSI colors and titles, prompt changing, connection dropping mid-command |
| Fuzzing | [`fuzz/`](../fuzz) with `cargo-fuzz` for the parser and templates |

```bash
# Properties with most cases (CI uses 10 thousand)
PROPTEST_CASES=10000 cargo test --release -p pongate-script --test properties

# Cobertura (o CI publica o resumo e exige no mínimo 78% das linhas)
cargo install cargo-llvm-cov
cargo llvm-cov --workspace --summary-only

# Fuzzing (Rust nightly)
cargo install cargo-fuzz
cd fuzz && cargo +nightly fuzz run parse_script -- -max_total_time=300
```

```powershell
$env:PROPTEST_CASES = "10000"; cargo test --release -p pongate-script --test properties
cargo llvm-cov --workspace --summary-only
```
