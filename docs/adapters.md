# Adapters

[README](../README.md) · [Português (Brasil)](adapters.pt-BR.md)

## Adapters

Adapters use a `pongate-adapter.toml` manifest to add script tags and vendor
drivers. Device kinds (OLT, switch, router) come from inventory, not adapters.
Set `name`, `version` (SemVer) and `description` under `[adapter]`.
Use `pongate adapter show NAME --json` to inspect them.

- **WASM:** WebAssembly components run in [wasmtime](https://wasmtime.dev), with
  64 MiB per instance and a deadline per call (the block's `timeout`, 30 s by
  default). They have no direct filesystem, environment or socket access. The
  host handles HTTP without redirects and limits HTTP, vault and SQL access to
  the allowed destinations and credentials. A trap becomes a block error.
- **Native:** An executable runs as a separate process under the account that
  runs `pongate` or `pongated`. It is **not sandboxed** and can access files or
  networks available to that account. Manifest permissions do not restrict what
  native code can do through the operating system. Install only executables you
  trust, from a source you trust.

### Install and manage

```bash
# Shows what the adapter asks for (tags, drivers, network, secrets) and confirms
pongate adapter install ./meu-adapter

# In scripts and pipelines (without terminal), confirmation is explicit
pongate adapter install ./meu-adapter --yes

# Installed, with version and status; details and configuration of a
pongate adapter list
pongate adapter show texto

# Configuration (KEY= returns to manifest default)
pongate adapter config texto prefixo='# '
pongate adapter config texto

# The released secret comes from the credential of the same name in the vault
PONGATE_PASSWORD='token-da-api' pongate credential add texto_token -u api

# Release more (bank, HTTP destination, vault credential) after
# install, and remove again; what the manifesto asks for continues to apply
pongate adapter allow mysql --db 10.0.0.5:3306 --secret banco-noc
pongate adapter deny mysql --db 10.0.0.5:3306

# Turn off without removing, turn on again, remove
pongate adapter disable texto
pongate adapter enable texto
pongate adapter remove texto --yes
```

```powershell
pongate adapter install .\meu-adapter --yes
pongate adapter list --json | ConvertFrom-Json | Format-Table name, version, enabled, tags
pongate adapter config texto "prefixo=# "
pongate adapter allow mysql --db 10.0.0.5:3306 --secret banco-noc

$env:PONGATE_PASSWORD = 'token-da-api'
pongate credential add texto_token -u api
Remove-Item Env:PONGATE_PASSWORD

pongate adapter remove texto --yes
```

Reinstalling updates the adapter without discarding its configuration, additional
permissions or enabled state. The default adapter directory is `adapters` in the
user data directory. Use `--adapters-dir` or `PONGATE_ADAPTERS_DIR` to point the
CLI and daemon to the same directory. Restart `pongated` after installing or
changing an adapter. `GET /api/v1/adapters` lists loaded adapters.

### Install a trusted native adapter

Set `native = "worker"` under `[adapter]` in `pongate-adapter.toml`. Use the
executable's filename, not a path. Package the executable beside the manifest and
build it for the host OS and architecture. On Windows, use the `.exe` filename
in the manifest. On Unix, the file must be executable.

```bash
pongate adapter install ./my-native-adapter
```

```powershell
pongate adapter install .\my-native-adapter
```

Pongate asks for explicit confirmation in an interactive terminal for every
native installation or update. `--yes` does not skip that confirmation. The host starts the worker on demand,
reuses it across calls and exchanges length-prefixed JSON over stdin and stdout.
See the [wire format](../PLAN.md#813-native-adapters-in-v018).

### Use in scripts

```xml
<!-- Short tag, or adapter:tag if two adapters have the same -->
<texto as="up">show version</texto>
<texto:texto op="count" as="c">uma linha
outra linha</texto>

<!-- raw is the text; structured, the JSON that the adapter returns -->
<log>{{ up.raw }} / {{ c.structured.lines }} linhas</log>
```

The adapter receives the body (with the templates already applied), the attributes and
variables of the script in JSON. Common attributes (`as`, `timeout`, `on_error`) are
valid as in any block. The adapter drivers appear in `pongate drivers` and serve as
`platform` in the registration.

### Catalog: official adapters

Installing by name checks the [Pongate catalog](https://github.com/Pedrvisk/pongate-adapters)
first. If no compatible package exists, Pongate uses bundled WASM when available.
Download or integrity errors stop the installation. Use `--bundled` to work offline.

```bash
pongate adapter available          # name, version, if it is already installed
pongate adapter install datacom --bundled
```

```powershell
pongate adapter available --json | ConvertFrom-Json | Format-Table name, version, installed, description
pongate adapter install datacom
```

| Adapter | What brings |
| --- | --- |
| [`datacom`](../adapters/datacom) | `datacom_dmos` driver (CLI with commit) and the `<datacom>` tag, which reads DmOS outputs (ONUs, alarms, RSSI, tables) in JSON |
| [`mysql`](../adapters/mysql) | Tag `<mysql>`: queries and writes in MySQL/MariaDB from the script, with parameters, row limit and masked password |

### Datacom adapter (DmOS)

For OLTs and Datacom switches with DmOS (DM4610, DM4615, DM4170...). The commands go
through `<ssh>`/`<telnet>` with the `datacom_dmos` driver, or through `<netconf>`; the
`<datacom>` tag transforms the output into JSON.

```bash
pongate adapter install datacom
pongate device add olt-centro --host 10.0.0.20 --platform datacom_dmos \
  --kind olt --credential noc
pongate run adapters/datacom/examples/onus.pg --device olt-centro --var porta=1/1/1
# --- [15] olt-centro 1/1/1: 3 ONU(s): 2 up, 1 fora
# --- [16] fora: ONU 1 DACM00001A02 (cliente maria) motivo Dying gasp
```

```powershell
pongate adapter install datacom
pongate device add olt-centro --host 10.0.0.20 --platform datacom_dmos `
  --kind olt --credential noc
pongate run adapters\datacom\examples\onus.pg --device olt-centro --var porta=1/1/1
```

The driver enters configuration with `config`, writes with `commit` and exits with
`end`. If a command or the `commit` is refused (`syntax error`, `Error:`, `Aborted:`),
it sends `abort`: nothing is left half done, and in a `<transaction>` the `<rollback>`
undo the previous steps. The pagination comes out with `paginate false`, and `--backup`
stores `show running-config`.

| `op` from `<datacom>` | Read | `structured` |
| --- | --- | --- |
| `onus` | `show interface gpon <porta> onu` | `total`, `up`, `down`, `onus` and `down_onus` (id, serial, state, reason for the drop, powers, name) |
| `onu` | `show interface gpon <porta> onu <id>` | the `chave : valor` fields (without the ONU's `Password`) |
| `rssi` | `show interface gpon <porta> onu <id> rssi` | `rssi_dbm` (RX on OLT) |
| `alarms` | `show alarm` | `total`, `critical` e `alarms` |
| `table` | any table with dash lines (`show platform`, `show firmware`...) | list of rows, with columns in `snake_case` |
| `kv` | any output `chave : valor` | object |

The text comes from `from="variavel"` (the output of a previous block) or from the tag
body. `N/A` becomes null and numbers become numbers.

```xml
<ssh as="tabela">show interface gpon {{ porta }} onu</ssh>
<datacom op="onus" from="tabela" as="pon"/>
<log>{{ pon.structured.down }} ONU(s) fora em {{ porta }}</log>
```

Ready-made recipes in [`adapters/datacom/examples`](../adapters/datacom/examples):

| Example | What it does |
| --- | --- |
| `onus.pg` | ONUs on one port: total, count down and which ones |
| `onu.pg` | Detail of an ONU (model, distance, firmware, signal) and the RX in the OLT |
| `saude.pg` | Active firmware, active boards and alarms |
| `descricao.pg` | Change the description of an interface with commit, rollback and `--backup` |
| `netconf.pg` | Complete configuration via NETCONF, in JSON |

> **What has been validated:** the command names (`paginate false`, `show interface gpon
> ... onu`, `show alarm`, `show platform`, `show firmware`, `... rssi`) follow the DmOS
> 12.6 CLI of a real DM4610. The tests run against a fake DmOS (`pongate-testkit`),
> whose tables imitate the DmOS format but are not copies of device. Before using in
> production, check on a device: the exact format of the tables in your version (reading
> uses the dash line, so more or less columns do not break), the commit error messages
> and the YANG paths if you are going to filter NETCONF.

### Community drivers and native adapters

For equipment that uses an existing transport, share a driver TOML file. Users
can load it with `--drivers-dir <directory>` without installing an executable.

To ship a driver with a native adapter, put `drivers/acme_cli.toml` in the
package and declare it in `pongate-adapter.toml`:

```toml
[provides]
tags = ["acme"]
drivers = ["acme_cli"]
```

The installer checks that declared files exist. Pongate loads the driver files
from enabled adapters alongside its built-in drivers. Check discovery with
`pongate drivers`, then select `acme_cli` as the device platform. The CLI picks
up changes on its next invocation. Restart `pongated` after installing or
updating an adapter. Driver discovery only reads installed manifests.

For a new protocol, ship an OS/architecture-specific executable implementing
the [native wire format](../PLAN.md#813-native-adapters-in-v018). Its tags run in
the adapter process, not as built-in Pongate transports. See the
[native MySQL adapter](../adapters/mysql-native/) for a working example. Native
packages are not sandboxed and must be confirmed in an interactive terminal.

Distribute ready-to-install packages through GitHub Releases: one archive per
OS and architecture, with `pongate-adapter.toml`, the executable, and any driver
files. Users download and extract the matching archive, then run
`pongate adapter install ./extracted-adapter`. For installation by name, submit
release assets and their SHA-256 hashes to the [official catalog](https://github.com/Pedrvisk/pongate-adapters).
`pongate adapter available` lists bundled adapters without contacting GitHub.
[crates.io](https://crates.io/) is an option for publishing Rust libraries and
source packages. `cargo install` alone does not install the adapter manifest
or register the adapter with Pongate.

### MySQL adapter

`pongate adapter install mysql` prefers the native package listed in the
[official adapter catalog](https://github.com/Pedrvisk/pongate-adapters), when
available for your platform. Pongate verifies each file's SHA-256 before asking
for trust. If there is no matching package, it uses the bundled WASM adapter.
Download or integrity errors stop installation. Use `--bundled` to select WASM
without contacting GitHub.

**CLI benchmark (v0.18.0):** Windows debug builds, local MySQL 8.4.13,
20 runs per adapter and workload, alternating order. Each run starts a fresh
`pongate run` process and executes identical `SELECT 1 AS answer` blocks
without history. Times are totals per run, including startup.

| Queries per run | WASM median / p95 | Native median / p95 | Median speedup |
| ---: | ---: | ---: | ---: |
| 1 | 4,235 / 4,460 ms | 449 / 493 ms | 9.4× |
| 50 | 4,370 / 4,631 ms | 644 / 686 ms | 6.8× |

This benchmark does not measure release builds, steady-state daemon latency,
or concurrent throughput.

Use `<mysql>` to query or write to MySQL or MariaDB from a script. The tag body
contains the SQL statement. The commands below explicitly install bundled WASM.
For the native package, see the
[native MySQL adapter](../adapters/mysql-native/README.md) for Bash and PowerShell
build and install instructions. Both use the name `mysql`, so installing one
replaces the other.

On a fresh installation, no database destinations are allowed. Grant the database
destination (`host:port`) and, if using the vault, the credential:

```bash
pongate adapter install mysql --bundled
pongate adapter allow mysql --db 10.0.0.5:3306 --secret banco-noc

# Bank username and password are kept in the vault (the safest way)
PONGATE_PASSWORD='S3nha-do-banco' pongate credential add banco-noc -u coleta

# Optional: Default URL and credentials, so as not to be repeated in every tag
pongate adapter config mysql url=mysql://10.0.0.5:3306/inventario credential=banco-noc
```

```powershell
pongate adapter install mysql --bundled
pongate adapter allow mysql --db 10.0.0.5:3306 --secret banco-noc

$env:PONGATE_PASSWORD = 'S3nha-do-banco'
pongate credential add banco-noc -u coleta
Remove-Item Env:PONGATE_PASSWORD

pongate adapter config mysql url=mysql://10.0.0.5:3306/inventario credential=banco-noc
```

```xml
<!-- Collects on device and records on the bank -->
<ssh as="ver">show version</ssh>
<mysql url="mysql://10.0.0.5:3306/inventario" credential="banco-noc"
       p1="{{ device.name }}" p2="{{ ver.raw }}" as="gravou">
  INSERT INTO coletas (equipamento, versao, quando) VALUES (?, ?, NOW())
</mysql>
<log>{{ gravou.structured.affected }} linha(s), id {{ gravou.structured.last_insert_id }}</log>

<!-- Query: each line becomes an object -->
<mysql p1="{{ device.name }}" as="clientes">
  SELECT nome, vlan FROM clientes WHERE olt = ? ORDER BY vlan
</mysql>
<for item="c" in="clientes.structured.rows">
  <log>{{ c.nome }} na vlan {{ c.vlan }}</log>
</for>
```

In addition to the vault, the password can be in the script itself, in the URL or in the
`password` attribute. It is used to connect and comes out as `***` in the terminal,
`--json`, in the history (including in the script text) and in errors:

```xml
<mysql url="mysql://coleta:S3nha-do-banco@10.0.0.5:3306/inventario">SELECT COUNT(*) AS n FROM clientes</mysql>
<mysql url="mysql://10.0.0.5/inventario" user="coleta" password="S3nha-do-banco">SELECT 1</mysql>
```

The vault is still the best place: the password is not in the script file, in Git or in
backups, and changing the password does not require touching the scripts.

| Attribute | What it does |
| --- | --- |
| `url` | `mysql://[usuario[:senha]@]host[:porta]/base` (`mariadb://` is also valid; port 3306 is missing). Without it, it's worth `pongate adapter config mysql url=...` |
| `credential` | Vault credential (username and password), granted with `allow --secret`. Overrides `user`/`password` and credentials in the URL |
| `user`, `password` | Username and password written in the script |
| `p1`, `p2`... | Values of the command's `?`, in order and without holes. Number becomes number (`007` remains text), empty becomes `NULL` |
| `params` | The same values in a JSON list: `params='["olt-1", 3]'` |
| `op` | `query` (returns rows) or `exec` (returns affected rows). Without it, `SELECT`, `SHOW`, `WITH`, `DESCRIBE` and `EXPLAIN` are `query` |
| `limit` | Maximum query rows (default 1000, up to 100000; override the default with `config mysql limit=...`) |
| `timeout` | Database call deadline: `500ms`, `10s`, `2m` (default 30 s) |

| Result | `raw` | `structured` |
| --- | --- | --- |
| Consultation | table in text (`a \| b`) | `columns`, `rows` (list of objects), `count`, `first` (the first line) and `truncated` (past `limit`) |
| Recording | `N linha(s) afetada(s)` | `affected` e `last_insert_id` |

> **Never paste variables into SQL.** Use `?` with `p1`, `p2`...: the value is separate
> from the command and the database does not confuse data with SQL. `WHERE olt = '{{
> device.name }}'` lets a name like `x' OR '1'='1` become part of the command; `WHERE
> olt = ?` with `p1="{{ device.name }}"` won't let it.

The WASM adapter calls the host's `sql` function, which checks the destination
against the allowlist and reuses a connection for the device run. The native
adapter instead opens its own connection and enforces the destination allowlist
in the worker. Dates are returned as `2026-12-21 10:00:00`, `DECIMAL` as text to
preserve precision, `JSON` as objects and binary values as text. The WASM tests
run against MySQL 8.4 in CI. See
[`adapters/mysql/examples/coleta.pg`](../adapters/mysql/examples/coleta.pg) (records one
line per device and shows the latest ones).

### Write an adapter

For WASM adapters, the interface is the WIT file
[`crates/pongate-adapter-host/wit/adapter.wit`](../crates/pongate-adapter-host/wit/adapter.wit)
(`pongate:adapter@0.1.0`): the adapter exports `execute(request)` and can call `log`,
`config`, `secret`, `http` and `sql` (MySQL/MariaDB, only for `permissions.db`
databases) from pongate. Any language that generates a WASM component will do; in Rust,
with `wit-bindgen`. The complete example is in
[`adapters/examples/texto`](../adapters/examples/texto):

```toml
# pongate-adapter.toml
[adapter]
name = "texto"
version = "0.1.0"
description = "Exemplo: tratamento de texto"
pongate = ">=0.15"          # pongate versions supported (semver)
wasm = "adapter.wasm"

[provides]
tags = ["texto", "eco"]
drivers = ["texto_cli"]     # drivers/texto_cli.toml

[permissions]
net = ["127.0.0.1:*"]       # host:port; *.dominio.com:443 is also valid
secrets = ["texto_token"]
# db = ["10.0.0.5:3306"] # banks for sql function (host:port)

[config.prefixo]
type = "string"             # string, integer or boolean
default = ">> "
description = "Texto posto antes de cada linha no op=prefix"
```

```bash
rustup target add wasm32-wasip2
cd adapters/examples/texto
cargo build --release --target wasm32-wasip2
cp target/wasm32-wasip2/release/pongate_adapter_texto.wasm adapter.wasm
pongate adapter install . --yes
```

```powershell
rustup target add wasm32-wasip2
Set-Location adapters\examples\texto
cargo build --release --target wasm32-wasip2
Copy-Item target\wasm32-wasip2\release\pongate_adapter_texto.wasm adapter.wasm
pongate adapter install . --yes
```

Tag names of built-in blocks (`ssh`, `netconf`, `transaction`...) are rejected in the
manifest, and the same tag on two enabled adapters is an error when loaded until one
is disabled (or always use `<adapter:tag>`).
