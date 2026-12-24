# Pongate

[Português (Brasil)](README.pt-BR.md) · [Changelog](CHANGELOG.md)

Automate routers, switches, OLTs and firewalls over SSH, Telnet, NETCONF and SNMP. Run `.pg` scripts from the CLI, on a schedule or through the REST API. Reuse command output in later steps.

## Start here

Download `pongate` from [GitHub Releases](https://github.com/Pedrvisk/pongate/releases). Save this read-only example as `version.pg`:

```xml
<ssh>show version</ssh>
```

```sh
pongate validate version.pg
```

To run it on a Cisco IOS device, [set up the vault, credentials and inventory](docs/getting-started.md).

## Guides

| Topic | What it covers |
| --- | --- |
| [Quick start](docs/getting-started.md) | Install from source, register a device, run a script |
| [Configuration](docs/configuration.md) | Vault, SQLite and other databases, inventory, vendor drivers |
| [Scripting](docs/scripting.md) | Protocol tags, variables, timeouts, transactions |
| [Operations](docs/operations.md) | Cron schedules, execution history, backups and rollback |
| [REST API and daemon](docs/api.md) | API keys, service setup and requests |
| [Adapters](docs/adapters.md) | Install by name, use offline WASM, manage permissions |
| [Development](docs/development.md) | Architecture, build, tests and roadmap |

[Apache 2.0](LICENSE)
