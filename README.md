# Pongate

[Português (Brasil)](README.pt-BR.md) · [Changelog](CHANGELOG.md)

Automate routers, switches, OLTs and firewalls over SSH, Telnet, NETCONF and SNMP. Run `.pg` scripts from the CLI, on a schedule or through the REST API. Reuse command output in later steps.

## Start here

Download `pongate` from [GitHub Releases](https://github.com/Pedrvisk/pongate/releases). Save this read-only example as `version.pg`:

```xml
<ssh>show version</ssh>
```

On a new installation, run these commands in Bash or PowerShell. Replace the example address with your device. The credential command prompts for the password.

```text
pongate vault init
pongate credential add noc -u admin
pongate device add sw01 --host 10.0.0.1 --platform cisco_ios --credential noc
pongate run version.pg --device sw01
```

See the [quick start](docs/getting-started.md) for more options.

## Guides

| Topic | What it covers |
| --- | --- |
| [Quick start](docs/getting-started.md) | Install from source, register a device, run a script |
| [Configuration](docs/configuration.md) | Vault, SQLite and other databases, inventory, vendor drivers |
| [Scripting](docs/scripting.md) | Protocol tags, variables, timeouts, transactions |
| [Operations](docs/operations.md) | Cron schedules, execution history, backups and rollback |
| [REST API and daemon](docs/api.md) | API keys, service setup and requests |
| [Adapters](docs/adapters.md) | Native packages, online or offline installation, permissions, worker concurrency |
| [SNMP adapter source](adapters/snmp/) | Installable native SNMP worker example |
| [Development](docs/development.md) | Architecture, build, tests and roadmap |

[Apache 2.0](LICENSE)
