# Adapters

[README](../README.md) · [Português (Brasil)](adapters.pt-BR.md)

Adapters add `.pg` tags and can ship CLI drivers. Device kinds still come from inventory. Adapters run as **native executables only**, in a separate process under the `pongate` or `pongated` account. They are **not sandboxed**. Manifest declarations and CLI grants control which credentials and allowlists Pongate passes to the worker, not which files or networks the operating system lets it access. Install binaries only from sources you trust. Use a restricted service account for the daemon.

## Install and manage

The pongate-adapters repository includes an installable SNMP adapter at `adapters/snmp`. Its
manifest grants `127.0.0.1:161` as a safe sample destination. Before installing for a
device, build the adapter executable for the target platform and set the manifest's
`permissions.net` to the intended host and UDP port. The worker receives the selected
SNMP community credential and destination through the adapter request and checks that
destination against the declared grant.
For login setup and five practical scripts, see the [SNMP examples](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/snmp/examples/README.md).

Install by name from the [official catalog](https://github.com/Pedrvisk/pongate-adapters), where a compatible package is published. The index points to release assets for each target. Pongate verifies their sizes and SHA-256 hashes before asking for trust. Missing packages, download failures, and integrity failures stop installation. For offline use, save the manifest as `pongate-adapter.toml` and the executable as specified by `adapter.native` (executable on Unix) in one directory, then install from that directory or point to its `pongate-adapter.toml`. **Every installation or update requires confirmation in an interactive terminal**, including offline installs. There is no unattended install mode.

Choose one installation command:

```bash
pongate adapter install mysql
# Offline alternative, after preparing the package:
pongate adapter install ./mysql-package
```

```powershell
pongate adapter install mysql
# Offline alternative, after preparing the package:
pongate adapter install .\mysql-package
```

The remaining commands work in Bash and PowerShell:

```text
pongate adapter list
pongate adapter available
pongate adapter show mysql
pongate adapter config mysql
pongate adapter config mysql limit=500
pongate adapter config mysql limit=
pongate adapter allow mysql --db db.example.com:3306 --secret noc-db
pongate adapter deny mysql --db db.example.com:3306
pongate adapter disable mysql
pongate adapter enable mysql
pongate adapter remove mysql
```

`KEY=` resets a setting to its manifest default. An update preserves configuration, grants and enabled state. `deny` removes an extra grant, not a permission declared in the manifest. For structured details, use `pongate adapter show mysql --json`.

`available` queries the catalog for the current platform. Old WASM installs are not loaded or shown by `list`. Install a native package with the same name to preserve its saved settings, or use `remove NAME` to delete it.

The default adapter directory is `adapters` under the user data directory. To share it between CLI and daemon, set `--adapters-dir` or `PONGATE_ADAPTERS_DIR` to the same directory. Set `--adapter-workers N` or `PONGATE_ADAPTER_WORKERS=N` to control the maximum number of concurrent native worker processes per adapter. The default is 4; allowed values are 1 through 64. The limit is independent for each adapter. Restart `pongated` after installing or changing an adapter. `GET /api/v1/adapters` lists the loaded adapters.

## Datacom (DmOS)

The Datacom adapter provides the `datacom_dmos` CLI driver and the `<datacom>` output parser for DmOS devices such as DM4610, DM4615 and DM4170. The device commands still run through SSH, Telnet or NETCONF. `<datacom>` parses text, not network traffic.

Prepare `datacom-package` with the manifest, executable and `drivers/datacom_dmos.toml`. Run from the parent directory of the `pongate-adapters` clone:

```bash
pongate adapter install ./datacom-package
pongate device add olt-centro --host 10.0.0.20 --platform datacom_dmos \
  --kind olt --credential noc
pongate run pongate-adapters/adapters/datacom/examples/onus.pg --device olt-centro --var porta=1/1/1
```

```powershell
pongate adapter install .\datacom-package
pongate device add olt-centro --host 10.0.0.20 --platform datacom_dmos `
  --kind olt --credential noc
pongate run pongate-adapters\adapters\datacom\examples\onus.pg --device olt-centro --var porta=1/1/1
```

Create the `noc` vault credential first. The driver uses `config`, `commit` and `end`. On a rejected command or commit it sends `abort`. In a `<transaction>`, use `<rollback>` to undo earlier steps that already succeeded. `paginate false` disables paging. `--backup` captures `show running-config`.

| `<datacom op="…">` | Input | `structured` |
| --- | --- | --- |
| `onus` | `show interface gpon <port> onu` | `total`, `up`, `down`, `onus`, `down_onus` |
| `onu` | `show interface gpon <port> onu <id>` | Key/value fields, excluding the ONU password |
| `rssi` | `show interface gpon <port> onu <id> rssi` | `rssi_dbm` (RX at the OLT) |
| `alarms` | `show alarm` | `total`, `critical`, `alarms` |
| `table` | A table with a dashed separator | Rows with `snake_case` keys |
| `kv` | `key : value` lines | An object |

Use `from="variable"` for a previous block's output or put the text in the tag body. `N/A` becomes null. A block's `as` variable exposes both `raw` text and `structured` JSON. If tag names overlap, use a qualified name such as `<datacom:datacom>`.

```xml
<ssh as="table">show interface gpon {{ porta }} onu</ssh>
<datacom op="onus" from="table" as="pon"/>
<log>{{ pon.structured.down }} ONU(s) down on {{ porta }}</log>
```

The [Datacom examples](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/datacom/examples) include `onus.pg` (port summary), `onu.pg` (ONU details and RSSI), `saude.pg` (firmware, boards and alarms), `descricao.pg` (description change with rollback and backup) and `netconf.pg` (configuration retrieval). Commands follow DmOS 12.6 on DM4610. Tests use a simulated device. Check output formats, commit errors and YANG paths on your version before production use.

## MySQL and MariaDB

`<mysql>` runs the SQL in its body. The worker connects directly over TCP, checks its database allowlist and uses the URL from the block or adapter configuration, not the inventory device's address. Follow the [MySQL adapter guide](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/mysql/README.md) to build or install a release package. Create a least-privilege database account, save its password in the vault and grant the adapter only the destination and named credential it needs.
The [MySQL examples](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/mysql/examples/README.md) cover queries, writes and structured results.

After installing `mysql`, run in Bash or PowerShell:

```text
pongate credential add noc-db -u collector
pongate adapter allow mysql --db db.example.com:3306 --secret noc-db
pongate adapter config mysql "url=mysql://db.example.com:3306/inventory?ssl-mode=verify_identity" credential=noc-db
```

Save as `collect.pg`, then run `pongate run collect.pg --device olt-centro` with an existing inventory device and a database containing the example tables:

```xml
<ssh as="version">show version</ssh>
<mysql op="exec" p1="{{ device.name }}" p2="{{ version.raw }}" as="saved">
  INSERT INTO coletas (equipamento, versao, quando) VALUES (?, ?, NOW())
</mysql>
<log>{{ saved.structured.affected }} row(s) written</log>
<mysql p1="{{ device.name }}" as="clients">
  SELECT nome, vlan FROM clientes WHERE olt = ? ORDER BY vlan
</mysql>
<for item="client" in="clients.structured.rows">
  <log>{{ client.nome }}: VLAN {{ client.vlan }}</log>
</for>
```

**Bind values with `?` placeholders.** Do not interpolate variables into SQL text or store passwords in scripts.

| Attribute | Purpose |
| --- | --- |
| `url` | `mysql://host[:port]/database` or `mariadb://…`. Default port: 3306. Falls back to adapter configuration. |
| `credential` | Vault username and password. Requires `allow --secret`. Overrides credentials set in the tag or URL. |
| `p1`, `p2`, … / `params` | Ordered placeholder values, or a JSON array. Empty numbered values become `NULL`. Leading-zero values such as `007` stay text. |
| `op` | `query` (rows) or `exec` (write result). `SELECT`, `SHOW`, `WITH`, `DESCRIBE` and `EXPLAIN` default to `query`. |
| `limit` | Maximum query rows (default 1,000, cap 100,000). |
| `timeout` | Deadline, for example `500ms`, `10s` or `2m` (default 30 s). |

Queries return `columns`, `rows`, `count`, `first` and `truncated` in `structured`. Writes return `affected` and `last_insert_id`. Do not rely on connection-local state across blocks. Use smaller result sets if the response exceeds the IPC frame limit. See [`coleta.pg`](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/mysql/examples/coleta.pg) for a full collection script.

### Historical MySQL benchmark (v0.18.0)

Windows debug builds, local MySQL 8.4.13, 20 fresh CLI runs per implementation and workload, alternating order. Each run executed identical `SELECT 1 AS answer` blocks with history disabled. Times include startup. The retired backend is not an installation option.

| Queries per run | Retired WASM median / p95 | Native median / p95 | Median speedup |
| ---: | ---: | ---: | ---: |
| 1 | 4,235 / 4,460 ms | 449 / 493 ms | 9.4× |
| 50 | 4,370 / 4,631 ms | 644 / 686 ms | 6.8× |

These results do not measure release builds, steady-state daemon latency or concurrent throughput.

## Build and distribute an adapter

For Rust workers, start with the [SDK echo example](../crates/pongate-adapter-sdk/examples/echo.rs). The SDK provides IPC v1 request/reply types, safe attribute/config lookup helpers, reply constructors, framing, and a worker loop with a 16 MiB payload limit. Use `Request::attr` for block attributes and `Request::setting` when an attribute should override adapter configuration. Return output with `ReplyOutput::raw` or `ReplyOutput::structured`, then `Reply::success`; use `Reply::failure` with a stable safe error message. The host still owns manifests, permissions and adapter installation policy.

For a complete community authoring tutorial and pull request checklist, see [Build a community adapter](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/README.md). Contributions should name a maintainer who will keep the adapter compatible and respond to security or breakage reports. The general adapter-validation workflow runs for changed adapter directories and does not special-case MySQL.

Package `pongate-adapter.toml` alongside the executable for the target OS and architecture. Under `[adapter]`, set `name`, the SemVer `version`, and `description`, and set `native` to the executable's filename, not a path. Use `.exe` on Windows and set executable permissions on Unix. Declare script tags under `[provides]`. See the [MySQL implementation](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/mysql/) and the [worker protocol](../PLAN.md#native-worker-protocol).

For existing SSH or Telnet transports, a TOML driver alone may be enough. Load standalone drivers with `--drivers-dir <directory>` without installing an executable. To ship a driver with an adapter, put `drivers/acme_cli.toml` in the package and list it as `drivers = ["acme_cli"]` under `[provides]`. Confirm it with `pongate drivers`, then choose `acme_cli` as the inventory `platform`.

Publish one package per target, containing the manifest, executable and any driver files. Users can install these files from a local directory. Submit release assets and their SHA-256 digests to the official catalog for installation by name. `cargo install` alone does not register an adapter.
