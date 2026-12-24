# pongate

[Leia em português (Brasil)](README.pt-BR.md)

[Changelog](CHANGELOG.md)

Multi-vendor network automation in Rust. Connect to routers, switches, OLTs and
firewalls over **SSH**, **Telnet**, **NETCONF** and **SNMP**. Run custom scripts
and pass command output to later steps. Manage devices and encrypted credentials
in an inventory, run jobs on a cron schedule, or use the REST API.

> **Status:** v0.19. Scripts can combine `<ssh>` and `<telnet>` (interactive CLI,
> configuration mode and automatic pagination), `<netconf>` (responses as JSON)
> and `<snmp>` v1/v2c (`get`, `walk`, `bulk-walk`, `set`). Each protocol can use a
> separate credential. SQLite, PostgreSQL, MySQL/MariaDB or MongoDB stores the
> inventory and [execution history](#execution-history). [Schedules](#schedules)
> select devices by [kind](#device-kinds), platform, group or tag and limit
> parallelism. `pongated` runs the scheduler and [REST API](#rest-api-and-pongated)
> with scoped keys (`read`, `run`, `admin`). Use
> [transactions](#transactions-and-rollback-transaction) to undo failed changes or
> [restore a saved configuration](#backup-and-pongate-rollback) later.
> [Adapters](#adapters) add script tags and drivers without recompiling pongate.
> They run as sandboxed WASM components or explicitly trusted native executables.
> See [passwords in scripts](#passwords-in-scripts) and the [roadmap](#roadmap).

## Why pongate?

- **One script, several protocols.** Read the version via SSH, pull the config via
  NETCONF, check the uptime via SNMP and decide what to do, all in the same file.
- **Output becomes a variable.** `<ssh as="ver">` stores the return and the next blocks
  use `{{ ver.raw }}`, `ver.lines` or, in NETCONF and SNMP, the result already
  structured in JSON.
- **Raw commands.** What's inside `<ssh>...</ssh>` goes into the device as is: `|`, `>`
  and `<` don't need escaping.
- **Made for networking.** Drivers by manufacturer take care of prompt, paging and
  enable/config mode (Cisco, Huawei, Juniper, MikroTik, Datacom...).
- **Extensible.** Adapters add script tags and vendor drivers without recompiling
  pongate. Choose sandboxed WASM or opt in to a native executable you trust.

## Example

```xml
<vars>
  vlan = 120
  description = CUSTOMER_{{ device.name | upper }}
</vars>

<ssh as="ver">
show version | include Model
</ssh>

<set var="model" from="ver" regex="Model number\s*:\s*(\S+)" />

<ssh as="cfg" mode="config" on_error="continue">
  vlan {{ vlan }}
   name {{ description }}
</ssh>

<netconf op="get-config" source="running" as="ifaces">
  <filter type="subtree">
    <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces"/>
  </filter>
</netconf>

<snmp op="get" as="uptime">1.3.6.1.2.1.1.3.0</snmp>

<if cond="model starts_with 'WS-C3850'">
  <ssh>write memory</ssh>
<else/>
  <log>{{ device.name }}: modelo {{ model }} não precisa salvar</log>
</if>

<for item="i" in="ifaces.structured.interfaces.interface">
  <ssh as="iface">show interface {{ i.name }}</ssh>
</for>

<zabbix:ack event="{{ vars.event_id }}" />
```

The complete file is at [`examples/vlan.pg`](examples/vlan.pg).

## Quick start

### 1. Install

Download the binary for your platform from [releases
page](https://github.com/Pedrvisk/pongate/releases) or compile:

```bash
git clone https://github.com/Pedrvisk/pongate
cd pongate
cargo install --path bins/pongate   # Installs pongate (CLI) and pongated (API + scheduler)
pongate validate examples/vlan.pg           # checks the syntax of a script
pongate validate examples/vlan.pg --tree    # shows the script tree
```

### 2. Run a script on an inventory device (recommended)

Register the device and credential once, then run scripts with `pongate run --device NAME`.
The vault encrypts the password so you do not need to enter it again.

**Linux / macOS (bash, zsh):**

```bash
# Create the vault master key and database (first time only)
pongate vault init

# Save the username and password. If no password is set in the environment,
# pongate prompts for it without echoing what you type.
pongate credential add noc -u admin --enable

# Register the switch using this credential
pongate device add sw01 --host 10.0.0.1 --platform cisco_ios --credential noc

# Run the script
pongate run examples/cisco_vlan.pg --device sw01 --var vlan=120
```

**Windows (PowerShell):**

```powershell
pongate vault init
pongate credential add noc -u admin --enable
pongate device add sw01 --host 10.0.0.1 --platform cisco_ios --credential noc
pongate run examples/cisco_vlan.pg --device sw01 --var vlan=120
```

Example output:

```text
    [8] description = "CUSTOMER_SW01"
==> [13] <ssh as="ver">
    Cisco IOS XE Software, Version 16.12.04
    ...
    Model number                    : WS-C3850-24T
    ok em 210 ms
    [17] model = "WS-C3850-24T"
==> [19] <ssh as="cfg">
    ok em 95 ms
==> [24] <ssh as="vlans">
    VLAN Name                             Status    Ports
    ...
    120  CUSTOMER_SW01                    active
    ok em 60 ms
--- [26] sw01 (WS-C3850-24T): VLAN 120 criada
```

With `--json` the complete report (output of each block and all variables) goes to
stdout. The exit code is non-zero if any block fails. Groups, variable inheritance and
import/export are in [Inventory and credentials](#inventory-and-credentials).

### 3. Run without inventory (quick test)

For a one-off test, you can pass the device directly with `--host`. Then the user goes
to `-u` and the password comes from an **environment variable**, not from an argument:
what you type as an argument stays in the shell history and appears to other users of
the machine in the list of processes (`ps`).

| Item | How to provide it | Mandatory |
| --- | --- | --- |
| User | `-u admin` (or `PONGATE_USERNAME`) | yes |
| Password | variable `PONGATE_PASSWORD` | yes, if you don't use a key |
| Enable mode password | variable `PONGATE_ENABLE_PASSWORD` | only if the device asks for `enable` |
| SSH key | `--key ~/.ssh/id_ed25519` (+ `PONGATE_KEY_PASSPHRASE` if the key has a password) | instead of password |
| Vault credential | `--credential noc` | in place of all above |

**Linux / macOS:**

```bash
export PONGATE_PASSWORD='minha-senha'
export PONGATE_ENABLE_PASSWORD='senha-enable'   # only if you use enable

pongate run examples/cisco_vlan.pg --host 10.0.0.1 --platform cisco_ios -u admin --var vlan=120

unset PONGATE_PASSWORD PONGATE_ENABLE_PASSWORD  # clean when finished
```

**Windows (PowerShell):**

```powershell
$env:PONGATE_PASSWORD = 'minha-senha'
$env:PONGATE_ENABLE_PASSWORD = 'senha-enable'    # only if you use enable

pongate run examples/cisco_vlan.pg --host 10.0.0.1 --platform cisco_ios -u admin --var vlan=120

Remove-Item Env:PONGATE_PASSWORD, Env:PONGATE_ENABLE_PASSWORD   # clean when finished
```

With SSH key instead of password:

```bash
pongate run examples/cisco_vlan.pg --host 10.0.0.1 --platform cisco_ios -u admin --key ~/.ssh/id_ed25519
```

### `pongate run` options

| Option | Purpose |
| --- | --- |
| `--device NOME` | Inventory device: host, port, platform, variables and credentials come from inventory |
| `--host ENDEREÇO` | Single device, not in inventory (use with `-u` and `--platform`) |
| `--credential NOME` | Use a vault credential (with `--host` or to change the inventory default) |
| `--platform` | Manufacturer driver; `pongate drivers` lists available ones (default `generic`) |
| `--port` | SSH port (default 22 or the one registered) |
| `--telnet-port` | Telnet port (default 23 or the one registered) |
| `--netconf-port` | NETCONF port (default 830 or the one in the registry) |
| `--snmp-port` | SNMP port (default 161 or the one in the registry) |
| `--credential-for snmp=NOME` | Vault credential only for one protocol (overrides inventory credentials and can be repeated) |
| `PONGATE_SNMP_COMMUNITY` | SNMP community for `<snmp>` blocks without using vault (environment variable) |
| `--var nome=valor` | Script variable; wins the value of `<vars>` (can repeat) |
| `--secret-var NOME` | Secret variable: goes into the script as `--var`, but appears as `***` in the history. Only the name reads the value of `PONGATE_SECRET_<NOME>` or asks in the terminal (the value is not on the command line); `NOME=VALOR` also works |
| `--host-key` | Host key check: `accept-new` (default, writes to `known_hosts`), `strict`, or `accept-any` |
| `--host-key-fingerprint` | Only accepts the key with this `SHA256:...` |
| `--timeout`, `--connect-timeout` | Limits in seconds per command or RPC (30) and for connecting and logging in (15), in SSH, Telnet and NETCONF |
| `--drivers-dir` | Directory with own drivers in TOML |
| `--json` | Full report in JSON on stdout (with execution `history_id`) |
| `--backup` | Saves the configuration in use in the history before the first block (returns with [`pongate rollback`](#backup-and-pongate-rollback)) |
| `--no-history` | Do not record this run on [history](#execution-history) |
| `--trigger`, `--trigger-name` | Source recorded in history: `manual` (default), `schedule` or `api`, and the name of the schedule or customer |
| `--user` | User recorded in history (default: system) |

## Inventory and credentials

Devices, groups and credentials are stored in a database. Passwords are encrypted in
the vault, whose master key is stored separately from the database.

The basic commands are on [quick
start](#2-run-a-script-on-an-inventory-device-recommended). With groups, the credential
and variables are valid for several devices at once:

```bash
pongate group add core --credential noc --var site=sp
pongate device add sw02 --host 10.0.0.2 --platform cisco_ios \
  --kind switch --group core --tag prod --var uplink=Gi1/0/48
```

```text
$ pongate device show sw02
nome:        sw02
host:        10.0.0.2
tipo:        switch (Switch)
plataforma:  cisco_ios
grupos:      core
tags:        prod
credencial:  noc (group:core)
variáveis (já com as dos grupos):
  site = "sp"
  uplink = "Gi1/0/48"
```

| Command | Purpose |
| --- | --- |
| `pongate vault init` / `status` | Creates the master key; shows database, counts and whether the key matches |
| `pongate credential add\|list\|show\|remove` | Credentials `password` (with enable), `key` (SSH key) and `snmp-community`. `--replace` changes password |
| `pongate group add\|edit\|list\|show\|remove` | Groups with `--kind`, `--credential`, `--credential-for snmp=NOME`, `--var` and description |
| `pongate kind list\|show\|add\|edit\|remove` | [Device kinds](#device-kinds): built-in and personalized |
| `pongate device add\|edit\|list\|show\|remove` | Device with `--kind`, `--platform`, `--port ssh=2222`, `--group`, `--tag`, `--var`, `--credential`, `--credential-for snmp=NOME` |
| `pongate inventory export\|import` | Inventory in YAML, without secrets, for versioning in git ([example](examples/inventory.yaml)) |
| `pongate run --device` | Uses host, port, platform, variables and credential from inventory |

**Inheritance:** the device receives the variables from its groups, in the order in
which they appear (the last one wins), and the variables themselves win over those of
the groups. The credential is that of the device or, if it does not have one, that of
the first group that has one; the device type follows the same rule. A protocol-specific
credential (`--credential-for snmp=NOME`) follows the same rule and is valid only for
that protocol. In the script, the variables are in `device.vars.*`.

### Device kinds

Devices can have a kind, such as router, switch, OLT or firewall. Filter the inventory
and schedule targets by kind. Scripts read it as `{{ device.kind }}`. It also appears
in execution history.

| Origin | Which | Can it change? |
| --- | --- | --- |
| Built-in | `router`, `switch`, `firewall`, `olt`, `onu`, `access_point`, `wireless_controller`, `load_balancer`, `bras`, `radio`, `cpe`, `server`, `ups`, `other` | No |
| Custom | The ones you create with `pongate kind add` or in the inventory YAML | Yes |

Set a kind on a device or a group. A device without a kind inherits the first group
kind it finds. For example, give the `olts` group the `olt` kind to apply it to members
that have no kind of their own.

```bash
# List available kinds and the number of devices that use each
pongate kind list

# Add a custom kind alongside the built-ins
pongate kind add olt_xgs --label "OLT XGS-PON" --description "OLTs 10G"

# In the group (applies to all members) or directly on the device
pongate group add olts --kind olt --credential noc
pongate device add olt-centro --host 10.20.0.1 --platform generic --group olts
pongate device add olt-norte --host 10.20.0.2 --platform generic --kind olt_xgs

# Only OLTs (includes those who inherited from the group)
pongate device list --kind olt

# Change or remove your own type (the group's type will be used again)
pongate device edit olt-norte --kind olt
pongate device edit olt-norte --unset-kind
```

```powershell
pongate kind list
pongate kind add olt_xgs --label "OLT XGS-PON" --description "OLTs 10G"
pongate group add olts --kind olt --credential noc
pongate device add olt-centro --host 10.20.0.1 --platform generic --group olts
pongate device list --kind olt

# In JSON to filter in PowerShell
pongate device list --kind olt --json | ConvertFrom-Json |
  Select-Object name, host, kind, platform
```

```text
$ pongate device list --kind olt
NOME        HOST       TIPO  PLATAFORMA  GRUPOS  TAGS  CREDENCIAL
olt-centro  10.20.0.1  olt   generic     olts          -
```

In scripting, type helps you choose the right command:

```xml
<log>Coletando {{ device.name }} ({{ device.kind }})</log>
<ssh as="optics">display ont info summary 0</ssh>
```

A type that does not exist is rejected during registration and import, and a custom type
in use cannot be removed (`pongate kind show` says whoever uses it). In the inventory
YAML, custom types go in the `kinds` ([example](examples/inventory.yaml)) list.

**Vault security:** each secret is encrypted with AES-256-GCM, with a random nonce and
tied to the credential name (copying the value to another record does not decrypt). A
key other than the one used at creation is refused. The key comes from
`PONGATE_MASTER_KEY` (base64) or the file `--master-key-file`/`PONGATE_MASTER_KEY_FILE`,
written with permission
0600. Back it up: without the key, the credentials won't come back.

### Databases

The database is chosen by the URL in `--db` or `PONGATE_DB`. Without anything, pongate uses
a SQLite file in the user data folder.

| Database | URL | Feature |
| --- | --- | --- |
| SQLite | `/caminho/pongate.db`, `sqlite:///caminho/pongate.db` | `sqlite` |
| PostgreSQL | `postgres://usuario:senha@host:5432/pongate` | `postgres` |
| MySQL/MariaDB | `mysql://usuario:senha@host:3306/pongate` | `mysql` |
| MongoDB | `mongodb://host:27017/pongate`, `mongodb+srv://...` | `mongodb` |

The release binaries come with all four (`pongate databases` lists the compiled ones).
For a smaller binary, compile only what you need: `cargo build --release -p pongate
--no-default-features --features sqlite`. The table (or collection) is created by itself
on the first connection. The SQLite file is created with permission `0600` (only the
owner can read it) on Linux and macOS, because it stores the history (with device
configurations) and the hashes of the API keys; an existing database file with broader permissions is
closed to `0600` on the first connection. In Windows, the file inherits the permission
of the folder (the user profile).

Ready-made binaries for Linux, macOS, and Windows ship in each [GitHub
Release](https://github.com/Pedrvisk/pongate/releases).

## Schedules

A schedule defines **a script**, **target devices** and **when to run**. At each
trigger, pongate resolves the selector against current inventory, then runs the script
on at most N devices at a time. One device can fail without stopping the others.
Each device run appears in [execution history](#execution-history) with source `schedule`.

```bash
# Run daily at 3 a.m. Brasília time on OLTs with a huawei* platform, three at a time
pongate schedule add backup-olts --script scripts/backup.pg \
  --cron "0 3 * * *" --timezone America/Sao_Paulo \
  --kind olt --platform 'huawei*' --max-parallel 3

# List current targets without running the script
pongate schedule run-now backup-olts --dry-run

# Test the schedule by triggering it now
pongate schedule run-now backup-olts

# List schedules or show details for one schedule
pongate schedule list
pongate schedule show backup-olts

# Keep the scheduler running. Press Ctrl+C to stop it.
pongate schedule daemon
```

```powershell
pongate schedule add backup-olts --script scripts\backup.pg `
  --cron "0 3 * * *" --timezone America/Sao_Paulo `
  --kind olt --platform 'huawei*' --max-parallel 3
pongate schedule run-now backup-olts --dry-run
pongate schedule run-now backup-olts

# Round result as object in PowerShell
$r = pongate schedule run-now backup-olts --json | ConvertFrom-Json
$r.devices | Where-Object status -eq 'failed' | Select-Object device, error

# Secret variable (is *** in the history)
$run = @{ script = "snmp-community"; devices = @("olt-centro"); secret_vars = @{ community = $env:NOVA_COMMUNITY }; wait = $true } | ConvertTo-Json
Invoke-RestMethod "$api/runs" -Method Post -Headers $h -ContentType 'application/json' -Body $run

# Wildcard in devices: all devices starting with "olt-"
$run = @{ script = "backup"; devices = @("olt-*"); wait = $true } | ConvertTo-Json
Invoke-RestMethod "$api/runs" -Method Post -Headers $h -ContentType 'application/json' -Body $run

pongate schedule daemon
```

```text
$ pongate schedule run-now backup-olts
rodada 01a29c3e8f10-7d2c11aa de backup-olts: 5 equipamento(s), até 3 por vez
[olt-centro] começou
[olt-norte] começou
[olt-sul] começou
[olt-norte] ok em 4.2s
[olt-leste] começou
[olt-sul] falhou: falha de autenticação em 10.20.0.3:22
[olt-oeste] começou
...
rodada 01a29c3e8f10-7d2c11aa de backup-olts: 4 ok, 1 falha(s) de 5 em 9.8s
```

**What device:** `--kind` (your own type or inherited from the group), `--platform`,
`--group`, `--tag`, `--device` or `--all`. Different criteria add up (`--kind olt --tag
prod` = OLTs with the prod tag), and the same repeated criteria is valid either
(`--platform 'huawei*' --platform 'zte*'`). The `*` works on everyone. Type, group or
device written incorrectly will be rejected at the time of registration. The logic that
changes from one device to another is in the script (`{{ device.kind }}`, `{{
device.platform }}`, `{{ device.vars.* }}`).

**When:** use five cron fields (`minute hour day-of-month month day-of-week`), six
fields with seconds first, or shortcuts such as `@daily` and `@hourly`. Examples:
`"0 3 * * *"` runs daily at 3 a.m., `"*/15 * * * *"` every 15 minutes,
`"0 6 * * MON-FRI"` on weekdays at 6 a.m., and `"0 2 1 * *"` on the first day of each
month at 2 a.m. Without `--timezone`, pongate uses the machine's local time zone.

| Command | Purpose |
| --- | --- |
| `pongate schedule add NOME --script --cron ...` | Create. Also `--var`, `--max-parallel` (1 to 64, pattern 3), `--timeout`, `--connect-timeout`, `--device-timeout` (maximum time for each device, connection and all blocks), `--backup` (saves the configuration of each device in the history before the first block), `--host-key`, `--description`, `--disabled` |
| `pongate schedule edit NOME ...` | Change; informed targets replace previous ones (`--backup true\|false` turns backup on or off) |
| `pongate schedule list` / `show NAME` | Next trigger, last batch (ok/total), next five run times and current target devices |
| `pongate schedule enable\|disable NAME` | Enable or disable a schedule without deleting it |
| `pongate schedule run-now NOME` | Runs instantly (`--dry-run` only lists; `--progress` shows each block; `--json` gives the report) |
| `pongate schedule daemon` | Fires on time; rereads the schedules alone, without restarting (`--known-hosts ARQUIVO` to not use `~/.ssh/known_hosts`) |
| `pongate schedule remove NOME` | Erase |

**Daemon rules:** if the previous batch of a schedule has not yet finished, the next
batch is skipped (with warning), and two schedules never touch the same device at the
same time: the second waits. If the machine was stopped (or the database went offline) and missed
triggers, it runs once when service resumes. Only one scheduler triggers per database: if
there are two (two `pongated` in the same PostgreSQL, or a `pongated` and a `schedule
daemon`), the second one remains in reserve and takes over alone if the active one stops
for more than 90 s. Each device runs on its own task, in true parallel on the various
cores, up to the `--max-parallel`. The script is read again each batch, so editing `.pg`
applies to the next trigger. To leave it live, run [`pongated`](#rest-api-and-pongated) as
a service (it brings the scheduler along with the API) or `pongate schedule daemon`
(just the scheduler), with the same variables `PONGATE_DB` and
`PONGATE_MASTER_KEY_FILE`.

To see everything a batch did:

```bash
pongate history list --trigger schedule
pongate history show last   # shows "origin schedule (backup-olts), round..."
```

## REST API and `pongated`

`pongated` is pongate as a service: it serves the **REST API** and runs the
**scheduler** in the same process, using the same database, vault and CLI script folder. API
and scheduler divide the lock by device, so an API execution and a cron never affect the
same device at the same time.

### 1. Create a key

Every route (except `/health` and `/openapi.json`) requires a key. The key appears
**only once**, at creation; the database only keeps the hash.

| Scope | He can |
| --- | --- |
| `read` | View inventory, types, credentials (without secrets), scripts, schedules, batches and history |
| `run` | Everything from `read` + run the scripts from the scripts folder and run schedules now. Text script (`source`) and `host_key: accept-any` ask for `admin` (403 with `run`) |
| `admin` | Everything: register and change device, groups, types, credentials, scripts and schedules |

```bash
# Read-only dashboard, expiring in 90 days
pongate apikey create grafana --scope read --expires 90d --description "painel do NOC"
# pgk_Xa8bQ2rt_9hF... <- save now, it won't appear again

pongate apikey create ci --scope run
pongate apikey create ops --scope admin
pongate apikey list            # scope, status, expiration and last use
pongate apikey revoke grafana  # stops working, registration remains
pongate apikey delete grafana
```

```powershell
pongate apikey create grafana --scope read --expires 90d --description "painel do NOC"
$env:PONGATE_API_KEY = pongate apikey create ops --scope admin
pongate apikey list
pongate apikey revoke grafana
```

The key name goes to [history](#execution-history): every execution triggered by the API
has origin `api` and user = key name.

### 2. Start `pongated`

```bash
# Same variables as in the CLI; listens on 127.0.0.1:8080 by default
export PONGATE_DB=/var/lib/pongate/pongate.db
export PONGATE_MASTER_KEY_FILE=/etc/pongate/master.key
pongated --scripts-dir /var/lib/pongate/scripts
# pongated listening on http://127.0.0.1:8080/api/v1
```

```powershell
$env:PONGATE_DB = "C:\pongate\pongate.db"
$env:PONGATE_MASTER_KEY_FILE = "C:\pongate\master.key"
pongated --scripts-dir C:\pongate\scripts --listen 127.0.0.1:8080
```

| Option | Variable | Standard |
| --- | --- | --- |
| `--listen` | `PONGATE_LISTEN` | `127.0.0.1:8080` (use `0.0.0.0:8080` behind a proxy with TLS) |
| `--db` | `PONGATE_DB` | the same database as the CLI |
| `--master-key-file` | `PONGATE_MASTER_KEY_FILE` | the same file as the CLI (`PONGATE_MASTER_KEY` has priority) |
| `--scripts-dir` | `PONGATE_SCRIPTS_DIR` | `scripts` in pongate data folder |
| `--no-scheduler` |  | scheduler on |
| `--drivers-dir` |  | built-in drivers |
| `--known-hosts` | `PONGATE_KNOWN_HOSTS` | the service user's `~/.ssh/known_hosts` |

The `pongated` checks the master key when going up (wrong key doesn't go up). When
pressing Ctrl+C or SIGTERM (what `systemctl stop`, `docker stop` and `kill` send), it
stops accepting requests and waits to finish the batches in progress, those from the
scheduler and those triggered by the API. If the process dies without this chance (power
outage, `kill -9`), the API executions that were left open are closed as stopped when it
comes up again. To leave it online, run it as a service. Systemd unit example:

```ini
# /etc/systemd/system/pongated.service
[Unit]
Description=pongate (API REST + agendador)
After=network-online.target

[Service]
Environment=PONGATE_DB=/var/lib/pongate/pongate.db
Environment=PONGATE_MASTER_KEY_FILE=/etc/pongate/master.key
ExecStart=/usr/local/bin/pongated --scripts-dir /var/lib/pongate/scripts
Restart=on-failure
# Time for in-progress rounds to finish before systemd forces
TimeoutStopSec=15min
User=pongate

[Install]
WantedBy=multi-user.target
```

On Windows, use NSSM (`nssm install pongated C:\pongate\pongated.exe`) with the same
variables. Running the `pongated` and `pongate schedule daemon` in the same database does
not trigger anything twice: only one scheduler is active (the other is in reserve). To
separate for good, go up `pongated --no-scheduler`.

### 3. Use

The key goes to `Authorization: Bearer pgk_...` (or `X-API-Key: pgk_...`). Everything is
JSON; errors come as `{"error": "..."}` with the right HTTP status (400 invalid request,
401 no key, 403 insufficient scope, 404 does not exist, 409 already exists or in use).

```bash
API=http://127.0.0.1:8080/api/v1
KEY=pgk_...   # admin key
H="Authorization: Bearer $KEY"

# Credential (password goes in and never goes out), group and device
curl -s -X POST $API/credentials -H "$H" -H 'Content-Type: application/json' \
  -d '{"name":"noc","type":"password","username":"admin","password":"s3nha","enable":"en4ble"}'
curl -s -X POST $API/groups -H "$H" -H 'Content-Type: application/json' \
  -d '{"name":"olts","kind":"olt","credential":"noc"}'
curl -s -X POST $API/devices -H "$H" -H 'Content-Type: application/json' \
  -d '{"name":"olt-centro","host":"10.20.0.1","platform":"huawei_smartax","groups":["olts"]}'

# Filtered device (effective type, group, tag, platform; accept *)
curl -s "$API/devices?kind=olt&platform=huawei*" -H "$H"

# Writes a script to pongated folder (it is validated first)
curl -s -X PUT $API/scripts/backup -H "$H" -H 'Content-Type: application/json' \
  -d '{"source":"<ssh as=\"cfg\">display current-configuration</ssh>\n"}'

# Runs on all OLTs, 3 at a time, waiting for the end
curl -s -X POST $API/runs -H "$H" -H 'Content-Type: application/json' \
  -d '{"script":"backup","targets":{"kinds":["olt"]},"max_parallel":3,"wait":true}'

# All devices whose name starts with "olt-" (wildcard in devices)
curl -s -X POST $API/runs -H "$H" -H 'Content-Type: application/json' \
  -d '{"script":"backup","devices":["olt-*"],"wait":true}'

# Secret variable: arrives in the script, but remains in the history
curl -s -X POST $API/runs -H "$H" -H 'Content-Type: application/json' \
  -d '{"script":"snmp-community","devices":["olt-centro"],"secret_vars":{"community":"n0va-c0mmunity"},"wait":true}'

# Without "wait": responds 202 immediately; follow the round
curl -s -X POST $API/runs -H "$H" -H 'Content-Type: application/json' \
  -d '{"script":"backup","devices":["olt-centro"]}'
curl -s $API/runs/01a29c3e8f10-7d2c11aa -H "$H"

# Scheduling: every day at 3am at Huawei OLTs
curl -s -X POST $API/schedules -H "$H" -H 'Content-Type: application/json' \
  -d '{"name":"backup-olts","script":"backup.pg","cron":"0 3 * * *","timezone":"America/Sao_Paulo","targets":{"kinds":["olt"],"platforms":["huawei*"]},"max_parallel":3}'
curl -s -X POST "$API/schedules/backup-olts/run?wait=true" -H "$H"

# History: failures from the last 24 hours triggered by the API
curl -s "$API/history?trigger=api&status=failed&since=24h" -H "$H"
curl -s $API/history/01a2944f -H "$H"   # id or beginning of id
```

```powershell
$api = "http://127.0.0.1:8080/api/v1"
$h = @{ Authorization = "Bearer $env:PONGATE_API_KEY" }

Invoke-RestMethod "$api/credentials" -Method Post -Headers $h -ContentType 'application/json' `
  -Body (@{ name = "noc"; type = "password"; username = "admin"; password = "s3nha"; enable = "en4ble" } | ConvertTo-Json)
Invoke-RestMethod "$api/devices" -Method Post -Headers $h -ContentType 'application/json' `
  -Body (@{ name = "olt-centro"; host = "10.20.0.1"; platform = "huawei_smartax"; kind = "olt"; credential = "noc" } | ConvertTo-Json)

Invoke-RestMethod "$api/devices?kind=olt" -Headers $h | Format-Table name, host, platform, effective_kind

Invoke-RestMethod "$api/scripts/backup" -Method Put -Headers $h -ContentType 'application/json' `
  -Body (@{ source = (Get-Content .\scripts\backup.pg -Raw) } | ConvertTo-Json)

$run = @{ script = "backup"; targets = @{ kinds = @("olt") }; max_parallel = 3; wait = $true } | ConvertTo-Json
$r = Invoke-RestMethod "$api/runs" -Method Post -Headers $h -ContentType 'application/json' -Body $run
$r.devices | Where-Object status -eq 'failed' | Select-Object device, error

(Invoke-RestMethod "$api/history?trigger=api&since=24h" -Headers $h).items |
  Format-Table started_at, device, script, status, user
```

| Route | Methods | Scope |
| --- | --- | --- |
| `/health`, `/openapi.json` | GET | keyless |
| `/me` | GET | read |
| `/devices`, `/groups`, `/kinds`, `/credentials` | GET, POST | read/admin |
| `/devices/{nome}`, `/groups/{nome}`, `/kinds/{nome}`, `/credentials/{nome}` | GET, PUT, DELETE | read/admin |
| `/scripts`, `/scripts/{nome}` | GET, PUT, DELETE | read/admin |
| `/scripts/validate` | POST | read |
| `/runs` | GET, POST | read/run |
| `/runs/{rodada}` | GET | read |
| `/schedules`, `/schedules/{nome}` | GET, POST, PUT, DELETE | read/admin |
| `/schedules/{nome}/run` | POST (`?wait=true`) | run |
| `/history`, `/history/{id}` | GET (`device`, `script`, `status`, `trigger`, `since`, `until`, `limit`, `offset`) | read |

**Details:**

- `PUT /devices/{nome}` (and groups, types, credentials, schedules) creates or replaces;
  the name comes from the URL. `POST` refuses repeated name.
- `GET /devices/{nome}` brings the registration, the effective device (with what he
  inherited from the groups) and what credentials are valid, per protocol.
- `POST /runs` accepts `script` (name in the scripts folder) or `source` (the script
  text), and `devices` and/or `targets` (the same selector as schedules: `kinds`,
  `platforms`, `groups`, `tags`, `devices`). Also `vars`, `secret_vars` (go to the
  script as `vars`, but appear as `***` in the history), `max_parallel` (default 3),
  `timeout`, `connect_timeout`, `device_timeout` (maximum time for each device),
  `backup` (saves the configuration of each device in the history before the first
  block), `host_key` and `wait`. Each device returns with status `ok`, `failed` or
  `rolled_back` (transaction aborted). With scope `run`, only `script` (a file in the
  folder, which the admin reviewed) and without `host_key: accept-any`; `source` and
  `accept-any` order `admin`. In `devices`, name with `*` is wildcard (`["*"]` = all,
  `["olt-*"]`); exact name must exist. The last 200 batches of the API are in `/runs`;
  history holds everything.
- The batch always goes to the end, even with `wait: true` and the client giving up in
  the middle (curl timeout, proxy, Ctrl+C): the result stays in `/runs` and in the
  history.
- Schedules via the API only use scripts from the scripts folder.
- The full specification (OpenAPI 3.1) is in `GET /api/v1/openapi.json`; You can open it
  in Swagger UI, Postman or Insomnia.

## Execution history

Every execution of `pongate run` is recorded in the same inventory database (any of the
four), without having to configure anything. The register enters as `running` before the
first block and is updated at the end, so even an interrupted execution appears. It is
saved:

- **who and where from:** origin `manual` (command line), `schedule` (schedule/cron) or
  `api`, name of the schedule or client, user and machine;
- **what:** script (name, path and exact content at the time), device, name of
  credentials used and input variables;
- **when and how it ended:** start, end, duration, status (`ok`, `failed`, `rolled_back`
  when a [transaction](#transactions-and-rollback-transaction) was completely undone, or
  `running`) and the error, if any;
- **each step:** in each block, what was sent (already with the variables applied),
  attributes, raw and structured output (JSON from NETCONF and SNMP), error, failed
  attempts and duration; also the defined variables, the `<log>` and the progress of the
  `<wait>` and `<transaction>`;
- **backup:** the configuration in use before the changes, when requested (`--backup` or
  `<transaction backup="true">`).

Passwords, keys and communities never enter the history: credentials appear only by
name. If the device returns a secret from the vault (to the community on a `show
running-config`, for example), it becomes `***`. For secret values that the script
uses and are not in the vault (an API token, a new community), there are three ways to
hide:

- `pongate run --secret-var token` (the value comes from `PONGATE_SECRET_TOKEN` or is
  asked in the terminal);
- `"secret_vars": {"token": "..."}` in `POST /api/v1/runs`;
- `{{ community | secret }}` in the script itself.

In all three cases, the value goes to the device as it is, and `***` appears in its
place in the history: in the variable, in the commands sent, in the outputs and in
errors. Secrets with less than 3 characters are only hidden by the variable name
(changing `1` for `***` would ruin the entire output).

**Linux / macOS (bash, zsh):**

```bash
# Runs normally; at the end the execution id appears
pongate run examples/cisco_vlan.pg --device sw01 --var vlan=120
# history: execution 01a2944f7c1e-3b9d07aa (ok)

# Latest runs (20 by default)
pongate history list

# Only those who failed sw01 in the last 7 days
pongate history list --device sw01 --status failed --since 7d

# Details of the last execution, with each step and the output of each block
pongate history show
pongate history show 01a2944f7c1e --full

# For another system to read (reports, dashboards, scripts)
pongate history show last --json
pongate history list --since 2026-12-01 --limit 0 --json > execucoes.json

# Deletes executions older than 90 days
pongate history prune --older-than 90d

# Secret value: goes to the device, but appears as *** in the history
export PONGATE_SECRET_COMMUNITY='n0va-c0mmunity'
pongate run snmp.pg --device sw01 --secret-var community
```

**Windows (PowerShell):**

```powershell
pongate run examples\cisco_vlan.pg --device sw01 --var vlan=120

pongate history list --device sw01 --status failed --since 7d
pongate history show last --full

# JSON becomes an object in PowerShell
$run = pongate history show last --json | ConvertFrom-Json
$run.status
$run.steps | Where-Object kind -eq 'block' | Select-Object line, tag, status, duration_ms

pongate history prune --older-than 90d

# Secret value: goes to the device, but appears as *** in the history
$env:PONGATE_SECRET_COMMUNITY = 'n0va-c0mmunity'
pongate run snmp.pg --device sw01 --secret-var community
```

```text
$ pongate history list
ID                 INÍCIO                   STATUS  ORIGEM    EQUIPAMENTO  SCRIPT          DURAÇÃO  BLOCOS OK
01a2944f7c1e-3b9d  2026-12-20 16:40:12 UTC  ok      manual    sw01         cisco_vlan.pg   1.8 s    3/3
01a2943a10b2-77c0  2026-12-20 03:00:00 UTC  falhou  schedule  olt-02       backup.pg       30.2 s   1/2
```

Anyone who triggers pongate from another system (a system cron, a pipeline) can mark the
source, and anyone who doesn't want to record can turn it off:

```bash
pongate run backup.pg --device olt-02 --trigger schedule --trigger-name backup-noturno
pongate run teste.pg --host 10.0.0.9 -u admin --no-history
```

| Command | Purpose |
| --- | --- |
| `pongate history list` | List from newest to oldest. Filters `--device`, `--script` (file name), `--status`, `--trigger`, `--since`, `--until`; `--limit` (20, `0` = all), `--offset`, `--json` |
| `pongate history show [ID]` | An execution with all the steps. Accepts the id, its beginning (just be unique) or `last` (default). `--full` shows the entire outputs and the script; `--json` gives the complete record |
| `pongate history backup [ID]` | Prints the configuration saved in the execution backup (`--index N` when there is more than one) |
| `pongate history prune --older-than QUANDO` | Deletes executions that started before this |

Dates in `--since`, `--until`, and `--older-than` accept backward duration (`30m`,
`24h`, `7d`, `2w`) or UTC date (`2026-12-01`, `2026-12-01T10:00`). Outputs greater than
1 MiB are trimmed in the history, with a warning, and an entire execution is left with a
maximum of 8 MiB: beyond that, the largest outputs are reduced (marked with
`"truncated": true`). Thus, the same execution writes the same in the four databases
(MongoDB does not accept documents larger than 16 MB). If the seat doesn't open, the
`run` warns you and runs anyway, without recording.

The `--device`/`--script` filter differentiates capital letters and accents in all databases
(`R1` and `r1` are different devices). MySQL databases created up to v0.12.0 are
converted alone on the first connection.

## Backup and `pongate rollback`

With `--backup` in `pongate run` (or `backup="true"` in `<transaction>`, `--backup` in
scheduling, `"backup": true` in API), the configuration in use is saved in the history
**before the first block**. It is read by NETCONF (`get-config` from `running`) when the
script uses `<netconf>`, otherwise by SSH or Telnet with the driver command (`show
running-config` from `cisco_ios`). Vault secrets that appear in the configuration become
`***`, like the rest of the history.

`pongate rollback EXECUÇÃO` compares the backup with the current configuration, shows
the difference and, after confirmation, returns the device to the backup. The
restoration becomes a new execution in the history, linked to the original, and saves
the current configuration (you can also undo the rollback).

**Linux / macOS (bash, zsh):**

```bash
# Changes with backup before
pongate run mudanca.pg --device r1 --backup
# history: execution 01a2944f7c1e-3b9d07aa (ok)

# What was saved
pongate history backup 01a2944f7c1e-3b9d

# Just the difference between the backup and the device now
pongate rollback 01a2944f7c1e-3b9d --diff

# Return (question before; --yes for scripts and pipelines)
pongate rollback 01a2944f7c1e-3b9d
pongate rollback 01a2944f7c1e-3b9d --yes

# Transactions canceled in the last 7 days
pongate history list --status rolled_back --since 7d
```

**Windows (PowerShell):**

```powershell
pongate run mudanca.pg --device r1 --backup

pongate history backup 01a2944f7c1e-3b9d | Out-File backup-r1.xml
pongate rollback 01a2944f7c1e-3b9d --diff
pongate rollback 01a2944f7c1e-3b9d --yes

# Daily backup of all OLTs, without changing anything (the script only reads)
pongate schedule add backup-olts --script C:\pongate\show-version.pg --cron "0 2 * * *" --kind olt --backup
```

| `rollback` Option | Purpose |
| --- | --- |
| `--diff` | It only shows what has changed (current `-`, `+` backup), without touching the device |
| `--yes`, `-y` | Apply without asking (required outside of a terminal) |
| `--index N` | Which backup to run, when there is more than one (default 1, the one before everything) |
| `--host-key`, `--known-hosts`, `--timeout`, `--connect-timeout`, `--drivers-dir` | As in `pongate run` |

The device needs to be in the inventory (the credential comes from there). Automatic
restoration uses NETCONF (`edit-config` with `default-operation=replace`, by `candidate`
with commit when the device has it). For backups made via SSH/Telnet, `rollback` shows
the diff and stops: changing the entire configuration via the CLI depends on the
manufacturer and is not automatic yet. A backup that has a masked secret (`***`) or that
is more than 4 MiB is not applied.

## Script language

| Tag | What it does |
| --- | --- |
| `<ssh>` / `<telnet>` | Sends CLI commands, one per line. Attributes: `as`, `mode="config"`, `expect`, `timeout`, `on_error` |
| `<netconf>` | NETCONF operation (`op="get-config"`, `edit-config`, `commit`, `lock` ... or free RPC) with XML in the body; response in JSON |
| `<snmp>` | SNMP v1/v2c: `op="get"`, `get-next`, `walk`, `bulk-walk` or `set`, with the OIDs in the body; response in JSON |
| `<vars>` | Script variables, one per line: `nome = valor` |
| `<set/>` | Creates variable from another: `from`, `regex`, `value` |
| `<if cond>` / `<else/>` | Conditional |
| `<for item in>` | Repeat the body for each item in a list |
| `<wait>` | Pause (`seconds`) or repeat the blocks inside until they respond, optionally until the output contains text (`until`) or matches a regex (`regex`) |
| `<transaction>` | Changes that matter together: each step with its `<rollback>`, `<verify>` at the end; if something fails, it undoes everything in reverse order ([details](#transactions-and-rollback-transaction)) |
| `<log>` | Message in execution history |
| `<rhai>` | Free logic in the [Rhai](https://rhai.rs) language |
| `<tag>` / `<adapter:tag>` | Tags of connected [adapters](#adapters); the qualified name resolves repeated tags in two adapters |

Attributes common to every block: `as`, `device`/`group`, `timeout`,
`on_error="fail|continue|retry(3)"` and `parse="regex|json|xml|textfsm:..."`. Available
variables: `device.*`, `vars.*`, `env.*`, `run.*` and the output of each block by the
name given in `as`.

The output of `<ssh as="x">` is `x.raw` (non-echoed and non-prompted text), `x.lines`,
`x.status` (`ok`/`failed`) and `x.duration_ms`. An undefined variable in the template is
an error, so a name entered incorrectly does not turn into an incomplete command on the
device.

Rules that apply to any script:

- **Raw body:** everything between `<ssh>` and `</ssh>` goes as is, including `|`, `<`,
  `>`, `&`, quotes, XML and `<!-- -->` comments. Only the indentation common to the
  lines (the largest prefix equal to spaces/tabs) and the empty lines at the ends are
  removed; no characters in the command are cut off.
- **File:** UTF-8, with or without BOM (Notepad and PowerShell write with BOM), LF or
  CRLF line break.
- **Values:** `120` becomes a number, `007` and `10.0.0.1` remain text (zero on the left
  does not disappear), in `<vars>`, `<set value>` and `--var`. In the template,
  `true`/`false` are lowercase (as NETCONF XML expects) and a null value is empty (`{%
  if x is none %}` tests).
- **Device output does not become a template:** a `{{ }}` that came within `x.raw` is
  inserted as text in the next block.
- **Adapter tags receive the text as is:** a multi-line value (the output of another
  block) goes in its entirety in the body, because the adapter is not a CLI.
- **Variable does not become a command:** in `<ssh>`, `<telnet>` and `<snmp>` each line
  is a command, so a value with a line break (or other control character) is rejected
  before any sending. Without this, the variable `vlan` being worth `"10\nreload"` (via
  `--var` or via the API) in `vlan {{ vlan }}` would send a `reload` to the device. When
  the value has multiple lines on purpose (a config mounted before, for example), use `|
  safe`. The line breaks in the script itself and in `{% for %}` remain valid.
- **XML escaped in NETCONF:** in `<netconf>`, `&`, `<`, `>` and quotes of a value become
  entities (`&lt;` ...), so a description with `</config>` does not change the RPC. To
  insert a ready-made piece of XML, use `| safe`.
- **Secret outside the history:** `{{ community | secret }}` sends the value as it is
  and exchanges it for `***` in the history (see [Execution history](#execution-history)
  and [passwords in script](#passwords-in-scripts)).
- **Limits:** up to 64 control tags (`<if>`, `<for>`, `<wait>`, `<transaction>`) one
  inside the other; a template that goes into a giant loop or generates more than 16 MiB
  stops with an error, instead of stopping execution.

> In this version, the engine executes `<vars>`, `<ssh>`, `<telnet>`, `<netconf>`,
> `<snmp>`, `<set/>`, `<wait>`, `<transaction>`, `<log>` and the tags of the adapters
> connected to one device at a time. Scripts with `<if>`, `<for>`, `<rhai>`, adapter
> tags not yet installed or `device`/`group` are rejected with the exact line before any
> connection.

### Passwords in scripts

Any password can be written in the script itself: it goes to the device as it is, but
comes out as `***` in the terminal, in the `--json` report, in the history (including in
the text of the saved script), in errors and in API responses. Valid for all tags
(`<ssh>`, `<telnet>`, `<netconf>`, `<snmp>` and adapters). pongate recognizes the
password in three ways:

| As | Example |
| --- | --- |
| `<secrets>` block (same as `<vars>`, all secret) | `<secrets>`<br>`  api = Tok3n-abc`<br>`</secrets>` |
| Password name in `<vars>`, `<set>`, `--var` or block attribute | `senha`, `password`, `snmp_community`, `api_token`, `enable_pass`, `passphrase`, `private_key`... |
| Filter `| secret` | `{{ valor | secret }}` |

```xml
<secrets>
  radius_key = Ch4ve-Radius
</secrets>
<vars>
  snmp_community = C0mmunity-RW
  vlan = 120
</vars>

<ssh mode="config">
  snmp-server community {{ snmp_community }} RW
  radius-server key {{ radius_key }}
</ssh>
<log>community {{ snmp_community }}</log>   <!-- aparece: community *** -->
```

The vault (`pongate credential add`) remains the safest place: the password is not in
the script file, in Git or in backups. The device login password always comes from the
vault (or from `-u` + `PONGATE_PASSWORD`); passwords in the script are what the script
sets or uses for. The password within a URL (`mysql://usuario:senha@host/base`,
`https://usuario:senha@...`) is also recognized and masked. Values with less than 3
characters are only masked by the variable name, not within the texts.

### Telnet: `<telnet>`

Old device (or those without SSH enabled) are accessed via Telnet with the same
attributes and the same driver as `<ssh>`: `mode="config"`, `expect`, `timeout`, `as`
and `on_error`. The pongate negotiates the terminal (VT100, window 200x24), answers the
questions `Username:` and `Password:` with the device credential (username and password;
SSH key is not used for Telnet), enters `enable` if the credential has this password and
turns off paging. Refused login becomes an authentication error, and devices that only
ask for the password or that open at the prompt also work.

```xml
<!-- examples/telnet_ssh.pg: reads the model via SSH and creates the VLAN via Telnet -->
<ssh as="ver">show version</ssh>
<set var="model" from="ver" regex="Model number\s*:\s*(\S+)" />

<telnet as="cfg" mode="config">
  vlan {{ vlan }}
   name {{ model | replace("-", "_") }}
</telnet>

<telnet as="vlans">show vlan brief</telnet>
```

Each protocol opens its session the first time it appears and maintains it until the end
of the script. The port comes from the registry (`--port telnet=2323` in `pongate device
add`) or from `--telnet-port` in `pongate run`.

**Linux / macOS:**

```bash
pongate device add sw-antigo --host 10.0.0.9 --platform cisco_ios --credential noc --port telnet=23
pongate run examples/telnet_ssh.pg --device sw-antigo --var vlan=120

# No registration
export PONGATE_PASSWORD='minha-senha'
pongate run examples/telnet_ssh.pg --host 10.0.0.9 --platform cisco_ios -u admin --telnet-port 23
```

**Windows (PowerShell):**

```powershell
pongate device add sw-antigo --host 10.0.0.9 --platform cisco_ios --credential noc --port telnet=23
pongate run examples/telnet_ssh.pg --device sw-antigo --var vlan=120

# No registration
$env:PONGATE_PASSWORD = 'minha-senha'
pongate run examples/telnet_ssh.pg --host 10.0.0.9 --platform cisco_ios -u admin --telnet-port 23
```

> Telnet does not encrypt anything: username, password and commands pass in plain text
> over the network. Use only on an isolated management network and prefer SSH whenever
> the device supports it.

### NETCONF: `<netconf>`

NETCONF runs over SSH (subsystem `netconf`, port 830) with the same credential and host
key verification as `<ssh>`. The pongate exchanges the `<hello>`, uses NETCONF 1.1
framing when the device supports it (and 1.0 when not), and each block becomes a
`<rpc>`. The answer comes in two formats:

- `x.raw`: `<rpc-reply>` in XML, as the device ordered;
- `x.structured`: the response in JSON. In `get` and `get-config` it is the content of
  `<data>`; in operations that only confirm, `{"ok": true}`.

A `<rpc-error>` with severity `error` causes the block to fail (with
`on_error="continue"` the error is in `x.error`); warnings are ignored.

```xml
<!-- examples/netconf.pg -->
<ssh as="ver">show version</ssh>
<set var="model" from="ver" regex="Model number\s*:\s*(\S+)" />

<netconf op="lock" target="candidate" />
<netconf op="edit-config" target="candidate">
  <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces">
    <interface>
      <name>{{ iface }}</name>
      <description>gerenciado pelo pongate ({{ model | escape }})</description>
    </interface>
  </interfaces>
</netconf>
<netconf op="commit" />
<netconf op="unlock" target="candidate" />

<netconf op="get-config" as="cfg">
  <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces"/>
</netconf>

<!-- The JSON of the response directly in the template and <set/> -->
<set var="hostname" from="cfg.structured.system.hostname" />
<ssh mode="config">
  interface {{ cfg.structured.interfaces.interface[0].name }}
   shutdown
</ssh>
```

| `op` | Block body | Attributes |
| --- | --- | --- |
| `get` | subtree filter (optional) | `filter="xpath"` |
| `get-config` | subtree filter (optional) | `source` (default `running`), `filter` |
| `edit-config` | the configuration (with or without `<config>`) | `target` (default `running`), `default_operation`, `test_option`, `error_option` |
| `copy-config` | - | `source` (default `running`), `target` (default `startup`) |
| `delete-config` | - | `target` (default `startup`) |
| `lock` / `unlock` | - | `target` (default `running`) |
| `commit` | - | `confirmed="true"`, `confirm_timeout` (seconds) |
| `discard-changes` | - | - |
| `validate` | - | `source` (default `candidate`) |
| `capabilities` | - | sends nothing: returns `session_id` and the capabilities of `<hello>` |
| `rpc` (default without `op`) | the operation in XML, as it goes inside `<rpc>` | - |

How XML becomes JSON: the namespace prefix leaves the name (`nc:data` becomes `data`),
an element with only text becomes a string (values do not become a number, so as not
to lose leading zeros), an empty element becomes `null`, repeated names become a list
and attributes appear as `"@nome"`. Variables placed within the XML must pass through
the `escape` filter when they can have `&`, `<` or `>`.

**Linux / macOS:**

```bash
pongate device add r1 --host 10.0.0.1 --platform cisco_ios --credential noc --port netconf=830
pongate run examples/netconf.pg --device r1 --var iface=GigabitEthernet2

# No registration
export PONGATE_PASSWORD='minha-senha'
pongate run examples/netconf.pg --host 10.0.0.1 --platform cisco_ios -u admin --netconf-port 830
```

**Windows (PowerShell):**

```powershell
pongate device add r1 --host 10.0.0.1 --platform cisco_ios --credential noc --port netconf=830
pongate run examples/netconf.pg --device r1 --var iface=GigabitEthernet2

# No registration
$env:PONGATE_PASSWORD = 'minha-senha'
pongate run examples/netconf.pg --host 10.0.0.1 --platform cisco_ios -u admin --netconf-port 830
```

### SNMP: `<snmp>`

SNMP v1 and v2c over UDP (port 161), implemented in pongate itself (without native
libraries). The body has one numeric OID per line; in `set`, each line is `OID TIPO
VALOR`, with the net-snmp types: `i` (integer), `u` (Gauge32), `c` (Counter32), `t`
(Timeticks), `s` (text), `x` (hexa), `a` (IPv4) and `o` (OID).

```xml
<!-- examples/snmp.pg -->
<snmp as="sys">
  1.3.6.1.2.1.1.5.0
  1.3.6.1.2.1.1.3.0
</snmp>

<snmp op="bulk-walk" as="ifaces">1.3.6.1.2.1.2.2.1.2</snmp>

<ssh mode="config">
  snmp-server location {{ local }} ({{ ifaces.structured.by_index | length }} interfaces)
</ssh>

<snmp op="set" as="contact">
  1.3.6.1.2.1.1.4.0 s "{{ contato }}"
</snmp>

<log>{{ sys.structured.values["1.3.6.1.2.1.1.5.0"] }}: uptime {{ sys.structured.varbinds[1].value // 100 }} s</log>
```

| Attribute | Standard | Purpose |
| --- | --- | --- |
| `op` | `get` | `get`, `get-next`, `walk`, `bulk-walk` (v2c, faster) or `set` |
| `version` | `2c` | `1` or `2c` (SNMPv3 not yet) |
| `timeout` | 5 s | Waits for response on each attempt (`500ms`, `5s`...) |
| `retries` | 2 | New attempts when the response does not arrive (UDP loses packet) |
| `max_repetitions` | 10 | Lines per order in `bulk-walk` |
| `max_rows` | 10000 | Line limit of a walk |

The output is in `x.raw`, one line per value in the net-snmp format (`1.3.6.1.2.1.1.5.0
= STRING: "R1"`), and in `x.structured`:

| Field | What has |
| --- | --- |
| `varbinds` | List with `oid`, `type` (`INTEGER`, `STRING`, `Hex-STRING`, `Counter64`, `Timeticks` ...) and `value`; on the walk too `index` |
| `values` | Value per OID: `x.structured.values["1.3.6.1.2.1.1.5.0"]` |
| `value` | The value, when the block returns a single |
| `by_index` | In the walk, value per table index: `ifaces.structured.by_index["2"]` |

Numbers (counters, integers, timeticks) become numbers in JSON; text that is not
printable (MAC, for example) becomes hexa (`00 1A 2B 3C 4D 02`). In v2c, an OID that
does not exist returns with type `noSuchObject`/`noSuchInstance` and value `null`; in v1
this is an error. Agent `error-status` (`noAccess`, `notWritable` ...) causes the block
to fail with the OID that caused the error. Wrong community has no answer: the block
fails due to timeout.

**Credential by protocol.** The community is in the vault as credential `snmp-community`
and is linked to the `snmp` protocol with `--credential-for`, on the device or group
(the device wins, then the first group that has it). The other protocols continue to use
the general credential. Without its own credential, the `<snmp>` uses the general one,
so an SNMP-only device can have the community as its main credential.

**Linux / macOS:**

```bash
# The community is requested in the terminal (or comes from PONGATE_SNMP_COMMUNITY)
pongate credential add snmp-rw --type snmp-community

# Valid for all device in the group
pongate group edit core --credential-for snmp=snmp-rw
# ... ou só para um equipamento
pongate device edit r1 --credential-for snmp=snmp-rw --port snmp=161

pongate run examples/snmp.pg --device r1

# No registration: just the community, for a script that only uses <snmp>
export PONGATE_SNMP_COMMUNITY='public'
pongate run consulta.pg --host 10.0.0.1
```

**Windows (PowerShell):**

```powershell
pongate credential add snmp-rw --type snmp-community
pongate group edit core --credential-for snmp=snmp-rw
pongate device edit r1 --credential-for snmp=snmp-rw --port snmp=161

pongate run examples/snmp.pg --device r1

# No registration
$env:PONGATE_SNMP_COMMUNITY = 'public'
pongate run consulta.pg --host 10.0.0.1
```

> In SNMP v1/v2c the community passes in plain text over the network. Prefer a read-only
> community and restrict access via ACL on the device.

### Waiting for a response: `<wait>`

```xml
<!-- Fixed pause -->
<wait seconds="10"/>

<!-- No pattern: repeats until the block responds without error (e.g. after a reload) -->
<wait seconds="60" interval="10" timeout="600">
  <ssh>show clock</ssh>
</wait>

<!-- With text (or regex="...") in the output of the last block -->
<wait until="Success rate is 100 percent" timeout="120" as="ping">
  <ssh>ping 10.0.0.254</ssh>
</wait>
```

| Attribute | Standard | Purpose |
| --- | --- | --- |
| `seconds` | - | Fixed pause; with blocks inside, it's the wait before the first attempt |
| `until` | - | Text that the output needs to contain (optional) |
| `regex` | - | Regex that the output needs to match (optional, instead of `until`) |
| `from` | last block | Variable to check instead of the output of the last block |
| `interval` | 5 | Seconds between attempts |
| `timeout` | 300 | Maximum time; when exhausted, the script stops |
| `on_error` | `fail` | `continue` follows the script even without the condition |
| `as` | - | Guards `matched`, `attempts`, `duration_ms` and `raw` |

Within `<wait>`, a block that fails (invalid command, connection refused, timeout) does
not stop the script: it counts as an attempt and the session is reopened the next time.
A block with `on_error="continue"` that fails does not ruin the attempt, unless it is
the last one (it is its output that `<wait>` checks). All tenses accept fraction and
template (`timeout="{{ vars.limite }}"`).

### Transactions and rollback: `<transaction>`

A `<transaction>` groups changes that apply together. Each step can have a `<rollback>`
right after it, which undoes it. If any step fails (command refused, crash, timeout,
`<wait>` exhausted), pongate runs the `<rollback>` of the steps that had already
succeeded, **from the last to the first**, and the execution has the status
`rolled_back` in the history.

```xml
<vars>
vlan = 120
porta = Gi1/0/10
</vars>

<transaction backup="true">
  <ssh mode="config">vlan {{ vlan }}
 name CLIENTE_{{ vlan }}</ssh>
  <rollback><ssh mode="config">no vlan {{ vlan }}</ssh></rollback>

  <ssh mode="config">interface {{ porta }}
 switchport access vlan {{ vlan }}</ssh>
  <rollback><ssh mode="config">default interface {{ porta }}</ssh></rollback>

  <!-- Wheel after changes; if it fails, everything comes back -->
  <verify>
    <wait until="active" timeout="60">
      <ssh>show vlan id {{ vlan }}</ssh>
    </wait>
  </verify>
</transaction>
```

- `<rollback>` comes right after the step he undoes; step without `<rollback>` has no
  undo. The `<rollback>` of the failed step does not run (he did not apply it), nor does
  the one of a step with `on_error="continue"` that failed.
- `<verify>` (optional, always at the end) checks the result with the changes already
  applied. If it fails, the transaction rolls back.
- A `<rollback>` that fails not for others: everyone is tried, and the execution remains
  `failed` with the list of what did not return.
- `backup="true"` saves the configuration in use in the history before the first step
  (see [Backup and `pongate rollback`](#backup-and-pongate-rollback)).
- There cannot be `<transaction>` within another nor within `<wait>`.

**NETCONF in the candidate.** On a device with `:candidate`, the transaction's `<netconf
op="edit-config">` (without `target`) go to `candidate` and do not need `<rollback>`:
pongate locks `running` and `candidate`, applies with `commit confirmed` before
`<verify>` and only confirms at the end. If something fails, it discards
(`discard-changes`) or uncommits (`cancel-commit`). If pongate falls in the middle, the
device itself returns by itself when the deadline expires.

```xml
<transaction confirm_timeout="120">
  <netconf op="edit-config">
    <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces">
      <interface>
        <name>GigabitEthernet2</name>
        <description>{{ descricao }}</description>
      </interface>
    </interfaces>
  </netconf>
  <verify>
    <netconf op="get-config" as="cfg"/>
  </verify>
</transaction>
```

| Attribute | Standard | Purpose |
| --- | --- | --- |
| `backup` | `false` | `true` saves the configuration in use in the history before the first step |
| `confirm_timeout` | 120 | Seconds that the NETCONF device waits for confirmation before returning alone (1 to 86400) |

Without `:confirmed-commit`, the commit happens before `<verify>` and, if it fails, the
`<rollback>` written for the NETCONF steps are valid. Within the transaction,
`op="commit"`, `discard-changes`, `cancel-commit`, `lock` and `unlock` are declined (the
transaction takes care of them).

## Vendor drivers

The driver tells you how to talk to each manufacturer's CLI. The built-ins are `generic`
(any prompt ending in `>`, `#`, `$`, or `%`) and `cisco_ios` (IOS and IOS-XE). A driver
is a TOML file; to add a manufacturer just create the file and pass `--drivers-dir`:

```toml
name = "cisco_ios"
prompt = '^(?P<host>[\w.\-@/:+]{1,63})(?:\([\w.\-@/:+ ]{1,40}\))?[>#]\s*$'
privileged_prompt = '#\s*$'
config_prompt = '\(config[^)]*\)#\s*$'
pager = '-+\s*More\s*-+'
disable_paging = ["terminal length 0", "terminal width 511"]
config_enter = ["configure terminal"]
config_exit = ["end"]
# Only on devices with commit: discards everything if a command or the commit
# fails (e.g. ["abort"] on DmOS). Empty: uses config_exit.
config_abort = []
errors = ['^\s*% ?(?:Invalid input|Incomplete command|Ambiguous command)']
# Configuration backup command (--backup, <transaction backup="true">)
backup_command = "show running-config"

[enable]
command = "enable"
password_prompt = '(?i)password:\s*$'
```

The `host` group of the prompt avoids false positives: after the first prompt, only
lines with the same hostname are valid (a hostname change is accepted when the device
stops sending data).

## Adapters

Adapters use a `pongate-adapter.toml` manifest to add script tags and vendor
drivers. Device kinds (OLT, switch, router) come from inventory, not adapters.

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
See the [wire format](PLAN.md#813-native-adapters-in-v018).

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

Some adapters come with pongate and are installed by name, without downloading anything:

```bash
pongate adapter available          # name, version, if it is already installed
pongate adapter install datacom
```

```powershell
pongate adapter available --json | ConvertFrom-Json | Format-Table name, version, installed, description
pongate adapter install datacom
```

| Adapter | What brings |
| --- | --- |
| [`datacom`](adapters/datacom) | `datacom_dmos` driver (CLI with commit) and the `<datacom>` tag, which reads DmOS outputs (ONUs, alarms, RSSI, tables) in JSON |
| [`mysql`](adapters/mysql) | Tag `<mysql>`: queries and writes in MySQL/MariaDB from the script, with parameters, row limit and masked password |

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

Ready-made recipes in [`adapters/datacom/examples`](adapters/datacom/examples):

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
the [native wire format](PLAN.md#813-native-adapters-in-v018). Its tags run in
the adapter process, not as built-in Pongate transports. See the
[native MySQL adapter](adapters/mysql-native/) for a working example. Native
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
[native MySQL adapter](adapters/mysql-native/README.md) for Bash and PowerShell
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
[`adapters/mysql/examples/coleta.pg`](adapters/mysql/examples/coleta.pg) (records one
line per device and shows the latest ones).

### Write an adapter

For WASM adapters, the interface is the WIT file
[`crates/pongate-adapter-host/wit/adapter.wit`](crates/pongate-adapter-host/wit/adapter.wit)
(`pongate:adapter@0.1.0`): the adapter exports `execute(request)` and can call `log`,
`config`, `secret`, `http` and `sql` (MySQL/MariaDB, only for `permissions.db`
databases) from pongate. Any language that generates a WASM component will do; in Rust,
with `wit-bindgen`. The complete example is in
[`adapters/examples/texto`](adapters/examples/texto):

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

## Architecture

Workspace with a crate for responsibility. Today there are:

| Crate | What it does |
| --- | --- |
| [`pongate-core`](crates/pongate-core) | Domain types (`Device`, `Credential`, `Output`), `Secret` that never appears in logs, errors and the `Transport` trait |
| [`pongate-script`](crates/pongate-script) | Parser and AST of `.pg` scripts, with row and column errors |
| [`pongate-template`](crates/pongate-template) | `{{ var }}` interpolation with filters |
| [`pongate-drivers`](crates/pongate-drivers) | Manufacturer drivers in TOML and `CliSession` (prompt, paging, enable, config, errors) |
| [`pongate-snmp`](crates/transports/pongate-snmp) | SNMP v1/v2c transport with own BER (`get`, `get-next`, `walk`, `bulk-walk`, `set`) |
| [`pongate-ssh`](crates/transports/pongate-ssh) | SSH transport with PTY (password, keyboard-interactive, key, `known_hosts`) |
| [`pongate-netconf`](crates/transports/pongate-netconf) | NETCONF transport over SSH (framing 1.0 and 1.1, RFC 6241 operations, XML to JSON) |
| [`pongate-telnet`](crates/transports/pongate-telnet) | Telnet transport (option negotiation, `Username:`/`Password:` login) using the same `CliSession` as SSH |
| [`pongate-engine`](crates/pongate-engine) | Run the script on a device and save the outputs as variables |
| [`pongate-store`](crates/pongate-store) | Trait `Store` (inventory and history) and SQLite, PostgreSQL, MySQL/MariaDB and MongoDB databases |
| [`pongate-schedule`](crates/pongate-schedule) | Scheduling: script + device selector + cron, with limited parallelism |
| [`pongate-runner`](crates/pongate-runner) | Executes batches (script on N devices, maximum X at a time, recording in history) for the CLI, scheduler and API |
| [`pongate-auth`](crates/pongate-auth) | API keys: `read`/`run`/`admin` scopes, expiration, last use and only the hash in the database |
| [`pongate-api`](crates/pongate-api) | REST API (axum) with OpenAPI 3.1 |
| [`pongate-history`](crates/pongate-history) | Execution history: each execution and each step recorded in the database, with filters and retention |
| [`pongate-inventory`](crates/pongate-inventory) | Device, groups with inheritance, credential vault (AES-256-GCM) and YAML import/export |
| [`pongate-adapter-host`](crates/pongate-adapter-host) | Adapter manifests and registry, sandboxed WASM execution (Component Model, WIT) and trusted native workers (framed stdio) |
| [`pongate-testkit`](crates/pongate-testkit) | Fake Cisco IOS, SSH, Telnet and NETCONF servers and local SNMP agent for testing (unpublished) |
| [`pongate`](bins/pongate) | Binaries package: CLI `pongate` (`validate`, `run`, `rollback`, `device`, `group`, `kind`, `credential`, `vault`, `inventory`, `schedule`, `apikey`, `history`, `adapter`, `drivers`, `databases`) and the `pongated` daemon (REST API + scheduler in the same process, in `src/bin/pongated.rs`) |

The full architecture plan is in [PLAN.md](PLAN.md).

## Roadmap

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
| Fuzzing | [`fuzz/`](fuzz) with `cargo-fuzz` for the parser and templates |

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

## License

[Apache 2.0](LICENSE).
