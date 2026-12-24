# Configuration

[README](../README.md) · [Português (Brasil)](configuration.pt-BR.md)

Start with SQLite. Initialize the vault with `pongate vault init`. Follow the [quick start](getting-started.md) to add credentials and devices. To use another database or share it between the CLI and daemon, see [Databases](#databases).

## Inventory and credentials

Devices, groups and credentials are stored in a database. Passwords are encrypted in
the vault, whose master key is stored separately from the database.

The basic commands are on [quick
start](getting-started.md#2-run-a-script-on-an-inventory-device-recommended). With groups, the credential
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
| `pongate inventory export\|import` | Inventory in YAML, without secrets, for versioning in git ([example](../examples/inventory.yaml)) |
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
YAML, custom types go in the `kinds` ([example](../examples/inventory.yaml)) list.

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
