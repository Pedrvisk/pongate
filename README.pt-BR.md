# Pongate

[English](README.md) · [Changelog](CHANGELOG.md)

Automatize roteadores, switches, OLTs e firewalls por SSH, Telnet, NETCONF e SNMP. Execute scripts `.pg` pela CLI, em agendamentos ou pela API REST. Reaproveite a saída dos comandos nos próximos passos.

## Comece aqui

Baixe o `pongate` nas [releases do GitHub](https://github.com/Pedrvisk/pongate/releases). Salve este exemplo de leitura como `version.pg`:

```xml
<ssh>show version</ssh>
```

Em uma instalação nova, execute no Bash ou no PowerShell. Troque o endereço de exemplo pelo do seu equipamento. O comando de credencial pede a senha.

```text
pongate vault init
pongate credential add noc -u admin
pongate device add sw01 --host 10.0.0.1 --platform cisco_ios --credential noc
pongate run version.pg --device sw01
```

Veja outras opções no [início rápido](docs/getting-started.pt-BR.md).

## Guias

| Tópico | O que cobre |
| --- | --- |
| [Início rápido](docs/getting-started.pt-BR.md) | Compilar, cadastrar um equipamento e rodar um script |
| [Configuração](docs/configuration.pt-BR.md) | Cofre, SQLite e outros bancos, inventário e drivers |
| [Scripts](docs/scripting.pt-BR.md) | Tags de protocolo, variáveis, timeouts e transações |
| [Operação](docs/operations.pt-BR.md) | Agendamentos cron, histórico, backup e rollback |
| [API REST e daemon](docs/api.pt-BR.md) | Chaves da API, configuração do serviço e requisições |
| [Adapters](docs/adapters.pt-BR.md) | Pacotes nativos, instalação online ou offline, permissões e concorrência de workers |
| [Código do adapter SNMP](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/snmp/) | Exemplo de worker SNMP nativo instalável |
| [Adapter SSH](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/ssh/) | Sessões CLI com credenciais do cofre ou do bloco |
| [Criar um adapter da comunidade](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/README.md) | Tutorial Rust, manifest, testes, PR e manutenção pelo autor |
| [Desenvolvimento](docs/development.pt-BR.md) | Arquitetura, build, testes e roadmap |

Com o adapter SSH instalado e o destino autorizado, use a credencial do dispositivo no cofre pelo Bash ou PowerShell:

```bash
git clone https://github.com/Pedrvisk/pongate-adapters.git
pongate run pongate-adapters/adapters/ssh/examples/show-version.pg --device sw01
```

```powershell
git clone https://github.com/Pedrvisk/pongate-adapters.git
pongate run .\pongate-adapters\adapters\ssh\examples\show-version.pg --device sw01
```

Cada adapter compila na própria pasta com as dependências declaradas. Só os workers que mantêm sessões precisam da feature `session` do SDK.

Mantenha `PONGATE_DB` definido para o inventário. Só o `--db` após `adapter allow` ou `adapter deny` seleciona um destino de banco do adapter. Exemplo: `pongate adapter allow mysql --db db.example.com:3306`.

Os pacotes, a validação e as releases ficam em [pongate-adapters](https://github.com/Pedrvisk/pongate-adapters), incluindo [Telnet](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/telnet) e [NETCONF](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/netconf).

Instale apenas executáveis confiáveis. Adapters nativos podem receber a senha ou a comunidade SNMP selecionada para o dispositivo. Com Pongate 1.6 e `provides.device_credentials`, o SSH também pode receber chave e frase secreta do cofre, e SSH ou Telnet podem receber a senha de enable. Credenciais no script ficam em texto puro. Não versione valores reais.

[Apache 2.0](LICENSE)
