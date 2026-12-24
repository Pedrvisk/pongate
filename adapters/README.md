# Build a community adapter

This guide walks through a small native Rust adapter and the contribution process. A community adapter is submitted as a pull request, reviewed and tested before it is merged, then maintained and updated by its author or another explicitly named maintainer. Pongate maintainers review and approve the contribution; approval is not automatic.

## What the SDK provides

`pongate-adapter-sdk` is the supported Rust interface for native worker IPC. It provides protocol v1 request and reply types, bounded length-prefixed JSON framing, a worker loop, request attribute/configuration helpers, and reply constructors. It does not provide a generic MongoDB, cloud, device, or other third-party client. Add the client library and implement that integration in the adapter.

The host owns adapter discovery, manifest validation, permissions, installation, and process lifecycle. A worker must not print diagnostics to stdout because stdout carries protocol frames. Use stderr for diagnostics, and never log credentials or secret-bearing request data.

## 1. Create a crate

Create a directory such as `adapters/acme-db/` with `Cargo.toml`, `src/main.rs`, tests, `README.md`, and `pongate-adapter.toml`. Use the SDK through its published version for an external repository, or a path dependency while developing in the Pongate workspace:

```toml
[package]
name = "pongate-acme-db"
version = "0.1.0"
edition = "2024"
rust-version = "1.95"

[dependencies]
pongate-adapter-sdk = "1"
serde_json = "1"
```

When working inside this repository before the SDK release containing your API is published, replace that dependency line with `pongate-adapter-sdk = { path = "../../crates/pongate-adapter-sdk" }`.

For MongoDB, add the MongoDB Rust driver and configure TLS, timeouts, and connection behavior deliberately. Never hard-code credentials. Accept credentials only through the host-supported request/secret mechanism and request only the permissions the integration needs.

## 2. Implement the worker

A minimal worker reads requests until EOF, checks the protocol and tag, and emits one reply for each request:

```rust
use std::io;
use pongate_adapter_sdk::v1::{Reply, ReplyOutput, VERSION, worker_loop};

fn main() -> io::Result<()> {
    let (mut input, mut output) = (io::stdin().lock(), io::stdout().lock());
    worker_loop(&mut input, &mut output, |request| {
        let Ok(request) = request else {
            return Reply::failure("invalid request");
        };
        if request.version != VERSION || request.tag != "acme_db" {
            return Reply::failure("unsupported version or tag");
        }

        let operation = request.attr("op").unwrap_or("query");
        match run_operation(operation, request.body.as_ref()) {
            Ok(value) => Reply::success(ReplyOutput::structured(
                value.to_string(), value,
            )),
            Err(_) => Reply::failure("operation failed"),
        }
    })
}

fn run_operation(_operation: &str, _body: &str) -> Result<serde_json::Value, ()> {
    Ok(serde_json::json!({"ok": true}))
}
```

Replace `run_operation` with the actual integration. Use `request.setting("name")` to resolve a nonblank block attribute before adapter configuration. Keep errors stable and safe: do not return raw driver errors if they can contain URLs, credentials, queries, or user data. Use `ReplyOutput::raw` when structured JSON is not useful.

## 3. Declare the package manifest

Example `pongate-adapter.toml`:

```toml
[adapter]
name = "acme_db"
version = "0.1.0"
description = "Queries Acme databases from Pongate scripts"
pongate = ">=1.0.0"
native = "pongate-acme-db"

[provides]
tags = ["acme_db"]

[permissions]
net = ["db.example.com:27017"]
secrets = ["acme-db"]
```

Use the actual executable filename, including `.exe` when appropriate. Declare the narrowest network, secret, and database permissions required. Do not request broad access for convenience. Include configuration schema and bundled driver declarations when applicable. Check current manifests and `docs/adapters.md` for the supported manifest fields and host version requirement.

## 4. Test locally

Add unit tests for business logic, parsing, safe error mapping, and permission-related behavior. Add worker tests that use SDK framing and cover valid requests, invalid JSON, unknown tags/operations, malformed or oversized frames, and multiple requests in one process. Use a fake server or deterministic mock for external services. CI must not require real customer accounts, credentials, databases, or network equipment.

Run:

```bash
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
```

PowerShell:

```powershell
cargo fmt --all -- --check
cargo clippy --all-targets -- -D warnings
cargo test --locked
cargo build --release --locked
```

## 5. Prepare a contribution

Submit a pull request to the Pongate repository for an adapter intended for the built-in catalog or official distribution. Include all of the following:

- Adapter name, purpose, supported Pongate versions, platforms, and protocol/tag names.
- Source code, manifest, tests, and a README with installation, configuration, practical script examples, limitations, and troubleshooting.
- The author/maintainer's GitHub handle and an explicit statement that they will maintain and update the adapter, including responding to compatibility and security issues. If ownership changes, update the documentation or open a follow-up PR.
- Dependencies and licenses, test strategy, network destinations, secrets used, data collected or persisted, and permissions requested with a justification for each.
- Reproducible build and test instructions. Provide fake-service tests and never include secrets or production data.
- Any required catalog metadata or release packaging changes. Do not commit generated binaries, credentials, local databases, or private keys.

A reviewer can request changes or reject the adapter. The author remains responsible for keeping it compatible after merge; CI passing does not replace review or guarantee future maintenance.

## 6. What GitHub Actions checks

The general adapter validation workflow runs for pull requests that add or change files under `adapters/`, and for changes to the validator itself. It discovers every changed adapter directory rather than naming one adapter in the matrix. For each directory with a Rust `Cargo.toml`, it checks formatting, runs Clippy, tests, and builds using its lockfile. It validates the adapter manifest and reports adapters without a native Rust crate so maintainers can add or select the appropriate validator for that adapter type. The normal Pongate CI also runs workspace checks. A failing required check must be fixed before approval.

When introducing a new adapter technology, include a deterministic validation command and tests in the PR or extend the workflow so that the new adapter type is actually checked. Never let an unknown adapter type silently appear as a successful test.

For development details, see the [SDK example](../crates/pongate-adapter-sdk/examples/echo.rs), the [adapter documentation](../docs/adapters.md), and the [manifest reference](../PLAN.md#native-worker-protocol).
