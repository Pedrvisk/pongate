# Quick start

[README](../README.md) · [Português (Brasil)](getting-started.pt-BR.md)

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
import/export are in [Inventory and credentials](configuration.md#inventory-and-credentials).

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
| `--backup` | Saves the configuration in use in the history before the first block (returns with [`pongate rollback`](operations.md#backup-and-pongate-rollback)) |
| `--no-history` | Do not record this run on [history](operations.md#execution-history) |
| `--trigger`, `--trigger-name` | Source recorded in history: `manual` (default), `schedule` or `api`, and the name of the schedule or customer |
| `--user` | User recorded in history (default: system) |
