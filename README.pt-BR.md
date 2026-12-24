# Pongate

[English](README.md) · [Changelog](CHANGELOG.md)

Automatize roteadores, switches, OLTs e firewalls por SSH, Telnet, NETCONF e SNMP. Execute scripts `.pg` pela CLI, em agendamentos ou pela API REST. Reaproveite a saída dos comandos nos próximos passos.

## Comece aqui

Baixe o `pongate` nas [releases do GitHub](https://github.com/Pedrvisk/pongate/releases). Salve este exemplo de leitura como `version.pg`:

```xml
<ssh>show version</ssh>
```

```sh
pongate validate version.pg
```

Para executar em um Cisco IOS, [configure o cofre, as credenciais e o inventário](docs/getting-started.pt-BR.md).

## Guias

| Tópico | O que cobre |
| --- | --- |
| [Início rápido](docs/getting-started.pt-BR.md) | Compilar, cadastrar um equipamento e rodar um script |
| [Configuração](docs/configuration.pt-BR.md) | Cofre, SQLite e outros bancos, inventário e drivers |
| [Scripts](docs/scripting.pt-BR.md) | Tags de protocolo, variáveis, timeouts e transações |
| [Operação](docs/operations.pt-BR.md) | Agendamentos cron, histórico, backup e rollback |
| [API REST e daemon](docs/api.pt-BR.md) | Chaves da API, configuração do serviço e requisições |
| [Adapters](docs/adapters.pt-BR.md) | Instalação por nome, WASM offline e permissões |
| [Desenvolvimento](docs/development.pt-BR.md) | Arquitetura, build, testes e roadmap |

[Apache 2.0](LICENSE)
