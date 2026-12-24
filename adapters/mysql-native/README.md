# Native MySQL adapter

[Adapter guide](../../docs/adapters.md#mysql-and-mariadb) · [Português (Brasil)](../../docs/adapters.pt-BR.md#mysql-e-mariadb)

Optional adapter for pongate 0.18 or later. The `<mysql>` tag runs the SQL in
its block body against a MySQL or MariaDB server approved by the administrator.

**Install only a binary you trust.** Native adapters run without a sandbox,
with the pongate user's permissions. The adapter checks the database allowlist,
but the operating system does not enforce that list for the process.

## Install a release package

Use `pongate adapter install mysql` if the [official catalog](https://github.com/Pedrvisk/pongate-adapters)
has an entry for your target. To install offline, download or build a native
package for your OS and architecture in advance. Extract it and run
`pongate adapter install <extracted-directory>`. Both methods require
confirmation in an interactive terminal.
The prebuilt adapter does not require Rust, a MySQL client, or a MySQL driver
installation. It still needs a reachable MySQL or MariaDB server.

## Build from source

Run from `adapters/mysql-native` with Rust 1.94 or later:

```bash
cargo build --locked --release
mkdir -p dist
install -m 755 target/release/pongate-mysql dist/pongate-mysql
cp pongate-adapter.toml dist/
pongate adapter install ./dist
```

```powershell
cargo build --locked --release
New-Item -ItemType Directory -Path dist -Force | Out-Null
Copy-Item target/release/pongate-mysql.exe dist/pongate-mysql.exe
Copy-Item pongate-adapter.windows.toml dist/pongate-adapter.toml
pongate adapter install ./dist
```

Distribute only `pongate-adapter.toml` and the executable built for the target
OS and architecture. Installation replaces any existing adapter named `mysql`.
Check configuration and grants with `pongate adapter show mysql`.

## Run a query

Use a database account with access limited to the data the script needs.
`credential add` prompts for the password without putting it in the script.
These commands work in Bash and PowerShell. Replace the database address and
`olt-01` with your database and inventory device:

```text
pongate credential add noc-db -u collector
pongate adapter allow mysql --db db.example.com:3306 --secret noc-db
pongate adapter config mysql "url=mysql://db.example.com:3306/inventory?ssl-mode=verify_identity" credential=noc-db
pongate run examples/query.pg --device olt-01
```

The database comes from the block's `url` or the adapter configuration, not
from the device. Bind values to `?` placeholders with `p1`, `p2`, etc., or a
JSON array in `params`. Query output exposes `columns`, `rows`, `count`,
`truncated`, and `first` in `structured`. Writes with `op="exec"` return
`affected` and `last_insert_id`. The default `limit` is 1,000 rows, capped at
100,000. `timeout` accepts seconds or values like `500ms`, `30s`, and `2m`,
subject to the host deadline.

TCP only. URL options for local sockets and CA, certificate, or key paths are
rejected. Results must fit the 16 MiB IPC frame. If rows are truncated, lower
`limit` or select smaller columns. Each worker keeps one pool for the current
script session, destination, and login. Workers have no session affinity, so
do not depend on SQL session state across blocks.

## Test

```text
cargo test --locked
```
