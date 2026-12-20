# pongate

Automação de equipamentos de rede multi-fabricante, escrita em Rust.
Conecta em roteadores, switches, OLTs e firewalls por **SSH**, **Telnet**,
**NETCONF** e **SNMP**, executa scripts customizados e usa a saída de cada
comando como variável nos passos seguintes. Tem inventário com credenciais
cifradas, API REST, agendamento por cron e um sistema de plugins.

> **Status:** fase 3 (v0.4). Scripts com blocos `<ssh>` já rodam de ponta a ponta
> em equipamentos Cisco IOS/IOS-XE (ou qualquer CLI com o driver
> `generic`), com variáveis, modo de configuração e paginação automática.
> Equipamentos, grupos e credenciais cifradas ficam no inventário, em
> SQLite, PostgreSQL, MySQL/MariaDB ou MongoDB. NETCONF, SNMP, Telnet,
> execução paralela e API chegam nas próximas fases. Veja o
> [roadmap](PLAN.md#10-roadmap).

## Por que

- **Um script, vários protocolos.** Leia a versão por SSH, puxe a config por
  NETCONF, consulte o uptime por SNMP e decida o que fazer, tudo no mesmo
  arquivo.
- **Saída vira variável.** `<ssh as="ver">` guarda o retorno e os próximos
  blocos usam `{{ ver.raw }}`, `ver.lines` ou, no NETCONF e no SNMP, o
  resultado já estruturado em JSON.
- **Comandos crus.** O que está dentro de `<ssh>...</ssh>` vai para o
  equipamento como está: `|`, `>` e `<` não precisam de escape.
- **Feito para rede.** Drivers por fabricante cuidam de prompt, paginação e
  modo enable/config (Cisco, Huawei, Juniper, MikroTik, Datacom...).
- **Extensível.** Plugins WASM adicionam tags de script, filtros, protocolos,
  hooks e rotas de API, sem recompilar o pongate.

## Exemplo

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

O arquivo completo está em [`examples/vlan.pg`](examples/vlan.pg).

## Início rápido

```bash
git clone https://github.com/Pedrvisk/pongate
cd pongate
cargo run -p pongate -- validate examples/vlan.pg
cargo run -p pongate -- validate examples/vlan.pg --tree   # mostra a árvore do script
```

### Rodando um script em um Cisco

```bash
export PONGATE_PASSWORD='senha'
export PONGATE_ENABLE_PASSWORD='senha-enable'   # opcional

pongate run examples/cisco_vlan.pg \
  --host 10.0.0.1 --name sw01 --platform cisco_ios \
  -u admin --var vlan=120
```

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

Com `--json` o relatório completo (saída de cada bloco e todas as
variáveis) vai para o stdout. O código de saída é diferente de zero se algum
bloco falhar.

| Opção | Para quê |
| --- | --- |
| `--platform` | Driver de fabricante (`pongate drivers` lista os disponíveis) |
| `-u`, `PONGATE_PASSWORD`, `PONGATE_ENABLE_PASSWORD` | Usuário, senha e senha de enable (prefira as variáveis de ambiente) |
| `--key arquivo` | Login por chave privada (OpenSSH ou PuTTY), com `PONGATE_KEY_PASSPHRASE` |
| `--var nome=valor` | Variável do script; vence o valor do `<vars>` |
| `--host-key` | `accept-new` (padrão, grava no `known_hosts`), `strict` ou `accept-any` |
| `--host-key-fingerprint` | Aceita só a chave com esse `SHA256:...` |
| `--timeout`, `--connect-timeout` | Limites em segundos por comando e para conectar |
| `--drivers-dir` | Diretório com drivers próprios em TOML |

## Inventário e credenciais

Equipamentos, grupos e credenciais ficam num banco; as senhas vão cifradas
para um cofre cuja chave mestra nunca entra no banco.

```bash
# 1. Gera a chave mestra (~/.config/pongate/master.key) e prepara o banco
pongate vault init

# 2. Guarda uma credencial. Segredos vêm de variáveis de ambiente ou são
#    digitados sem eco, nunca de argumentos da linha de comando
PONGATE_PASSWORD='senha' PONGATE_ENABLE_PASSWORD='enable' \
  pongate credential add noc -u admin

# 3. Grupo com credencial e variáveis herdadas pelos membros
pongate group add core --credential noc --var site=sp

# 4. Equipamento
pongate device add sw01 --host 10.0.0.1 --platform cisco_ios \
  --group core --tag prod --var uplink=Gi1/0/48

# 5. Roda o script usando o cadastro
pongate run examples/cisco_vlan.pg --device sw01 --var vlan=120
```

```text
$ pongate device show sw01
nome:        sw01
host:        10.0.0.1
plataforma:  cisco_ios
grupos:      core
tags:        prod
credencial:  noc (group:core)
variáveis (já com as dos grupos):
  site = "sp"
  uplink = "Gi1/0/48"
```

| Comando | Para quê |
| --- | --- |
| `pongate vault init` / `status` | Cria a chave mestra; mostra banco, contagens e se a chave confere |
| `pongate credential add\|list\|show\|remove` | Credenciais `password` (com enable), `key` (chave SSH) e `snmp-community`. `--replace` troca a senha |
| `pongate group add\|edit\|list\|show\|remove` | Grupos com `--credential`, `--var` e descrição |
| `pongate device add\|edit\|list\|show\|remove` | Equipamentos com `--platform`, `--port ssh=2222`, `--group`, `--tag`, `--var`, `--credential` |
| `pongate inventory export\|import` | Inventário em YAML, sem segredos, para versionar em git ([exemplo](examples/inventory.yaml)) |
| `pongate run --device` | Usa host, porta, plataforma, variáveis e credencial do inventário |

**Herança:** o equipamento recebe as variáveis dos seus grupos, na ordem em
que eles aparecem (o último vence), e as próprias variáveis vencem as dos
grupos. A credencial é a do equipamento ou, se ele não tiver, a do primeiro
grupo que tiver uma. No script, as variáveis ficam em `device.vars.*`.

**Segurança do cofre:** cada segredo é cifrado com AES-256-GCM, com nonce
aleatório e amarrado ao nome da credencial (copiar o valor para outro
registro não decifra). Uma chave diferente da usada na criação é recusada.
A chave vem de `PONGATE_MASTER_KEY` (base64) ou do arquivo
`--master-key-file` / `PONGATE_MASTER_KEY_FILE`, gravado com permissão
0600. Faça backup dela: sem a chave, as credenciais não voltam.

### Bancos de dados

O banco é escolhido pela URL em `--db` ou `PONGATE_DB`. Sem nada, o
pongate usa um arquivo SQLite na pasta de dados do usuário.

| Banco | URL | Feature |
| --- | --- | --- |
| SQLite | `/caminho/pongate.db`, `sqlite:///caminho/pongate.db` | `sqlite` |
| PostgreSQL | `postgres://usuario:senha@host:5432/pongate` | `postgres` |
| MySQL / MariaDB | `mysql://usuario:senha@host:3306/pongate` | `mysql` |
| MongoDB | `mongodb://host:27017/pongate`, `mongodb+srv://...` | `mongodb` |

Os binários das releases vêm com os quatro (`pongate databases` lista os
compilados). Para um binário menor, compile só o que precisa:
`cargo build --release -p pongate --no-default-features --features sqlite`.
A tabela (ou coleção) é criada sozinha na primeira conexão.

Binários prontos para Linux, macOS e Windows saem em cada
[GitHub Release](https://github.com/Pedrvisk/pongate/releases).

## Linguagem dos scripts

| Tag | O que faz |
| --- | --- |
| `<ssh>` / `<telnet>` | Envia comandos de CLI, um por linha. Atributos: `as`, `mode="config"`, `expect`, `timeout`, `on_error` |
| `<netconf>` | Operação NETCONF (`op="get-config"`, `edit-config`, `get`, RPC livre) com o XML no corpo |
| `<snmp>` | `op="get"`, `walk`, `set` com os OIDs no corpo |
| `<vars>` | Variáveis do script, uma por linha: `nome = valor` |
| `<set/>` | Cria variável a partir de outra: `from`, `regex`, `value` |
| `<if cond>` / `<else/>` | Condicional |
| `<for item in>` | Repete o corpo para cada item de uma lista |
| `<wait>` | Pausa (`seconds`) ou repete os blocos de dentro até responderem, opcionalmente até a saída conter um texto (`until`) ou casar com uma regex (`regex`) |
| `<log>` | Mensagem no histórico da execução |
| `<rhai>` | Lógica livre na linguagem [Rhai](https://rhai.rs) |
| `<plugin:tag>` | Qualquer outra tag é resolvida pelos plugins instalados |

Atributos comuns a todo bloco: `as`, `device`/`group`, `timeout`,
`on_error="fail|continue|retry(3)"` e `parse="regex|json|xml|textfsm:..."`.
Variáveis disponíveis: `device.*`, `vars.*`, `env.*`, `run.*` e a saída de
cada bloco pelo nome dado em `as`.

A saída de `<ssh as="x">` fica em `x.raw` (texto sem eco e sem prompt),
`x.lines`, `x.status` (`ok`/`failed`) e `x.duration_ms`. Uma variável
indefinida no template é erro, para um nome digitado errado não virar um
comando incompleto no equipamento.

> Nesta versão o engine executa `<vars>`, `<ssh>`, `<set/>`, `<wait>` e `<log>` em um
> equipamento por vez. Scripts com `<if>`, `<for>`, `<rhai>`, outros
> protocolos ou `device`/`group` são recusados com a linha exata antes de
> qualquer conexão; esses recursos chegam nas fases 4 a 9.

### Esperando um retorno: `<wait>`

```xml
<!-- Pausa fixa -->
<wait seconds="10"/>

<!-- Sem padrão: repete até o bloco responder sem erro (ex.: após um reload) -->
<wait seconds="60" interval="10" timeout="600">
  <ssh>show clock</ssh>
</wait>

<!-- Com texto (ou regex="...") na saída do último bloco -->
<wait until="Success rate is 100 percent" timeout="120" as="ping">
  <ssh>ping 10.0.0.254</ssh>
</wait>
```

| Atributo | Padrão | Para quê |
| --- | --- | --- |
| `seconds` | - | Pausa fixa; com blocos dentro, é a espera antes da primeira tentativa |
| `until` | - | Texto que a saída precisa conter (opcional) |
| `regex` | - | Regex que a saída precisa casar (opcional, no lugar de `until`) |
| `from` | último bloco | Variável a conferir em vez da saída do último bloco |
| `interval` | 5 | Segundos entre tentativas |
| `timeout` | 300 | Tempo máximo; ao esgotar, o script para |
| `on_error` | `fail` | `continue` segue o script mesmo sem a condição |
| `as` | - | Guarda `matched`, `attempts`, `duration_ms` e `raw` |

Dentro do `<wait>`, um bloco que falha (comando inválido, conexão
recusada, timeout) não para o script: conta como tentativa e a sessão é
reaberta na próxima. Todos os tempos aceitam fração e template
(`timeout="{{ vars.limite }}"`).

## Drivers de fabricante

O driver diz como conversar com a CLI de cada fabricante. Os embutidos são
`generic` (qualquer prompt terminando em `>`, `#`, `$` ou `%`) e
`cisco_ios` (IOS e IOS-XE). Um driver é um arquivo TOML; para adicionar um
fabricante basta criar o arquivo e passar `--drivers-dir`:

```toml
name = "cisco_ios"
prompt = '^(?P<host>[\w.\-@/:+]{1,63})(?:\([\w.\-@/:+ ]{1,40}\))?[>#]\s*$'
privileged_prompt = '#\s*$'
config_prompt = '\(config[^)]*\)#\s*$'
pager = '-+\s*More\s*-+'
disable_paging = ["terminal length 0", "terminal width 511"]
config_enter = ["configure terminal"]
config_exit = ["end"]
errors = ['^\s*% ?(?:Invalid input|Incomplete command|Ambiguous command)']

[enable]
command = "enable"
password_prompt = '(?i)password:\s*$'
```

O grupo `host` do prompt evita falso positivo: depois do primeiro prompt
só valem linhas com o mesmo hostname (uma troca de hostname é aceita quando
o equipamento para de mandar dados).

## Arquitetura

Workspace com um crate por responsabilidade. Hoje existem:

| Crate | O que faz |
| --- | --- |
| [`pongate-core`](crates/pongate-core) | Tipos de domínio (`Device`, `Credential`, `Output`), `Secret` que nunca aparece em logs, erros e a trait `Transport` |
| [`pongate-script`](crates/pongate-script) | Parser e AST dos scripts `.pg`, com erros de linha e coluna |
| [`pongate-template`](crates/pongate-template) | Interpolação `{{ var }}` com filtros |
| [`pongate-drivers`](crates/pongate-drivers) | Drivers de fabricante em TOML e a `CliSession` (prompt, paginação, enable, config, erros) |
| [`pongate-ssh`](crates/transports/pongate-ssh) | Transporte SSH com PTY (senha, keyboard-interactive, chave, `known_hosts`) |
| [`pongate-engine`](crates/pongate-engine) | Executa o script num equipamento e guarda as saídas como variáveis |
| [`pongate-store`](crates/pongate-store) | Trait `Store` e os bancos SQLite, PostgreSQL, MySQL/MariaDB e MongoDB |
| [`pongate-inventory`](crates/pongate-inventory) | Equipamentos, grupos com herança, cofre de credenciais (AES-256-GCM) e import/export YAML |
| [`pongate-testkit`](crates/pongate-testkit) | Cisco IOS falso e servidor SSH local para os testes (não publicado) |
| [`pongate`](bins/pongate) | CLI: `validate`, `run`, `drivers`, `device`, `group`, `credential`, `vault`, `inventory` e `databases` |

Planejados: `pongate-scheduler`,
`pongate-api`, os transportes `pongate-telnet`, `pongate-netconf`,
`pongate-snmp`, `pongate-plugin-api`, `pongate-plugin-host` e o daemon
`pongated`. O desenho completo está no [PLAN.md](PLAN.md).

## Roadmap

1. **Fundação**: workspace, core, parser de scripts, CI ✅
2. **SSH CLI** com drivers `generic` e `cisco_ios`; `pongate run` funcionando ✅
3. **Inventário e cofre** de credenciais (SQLite, PostgreSQL, MySQL, MongoDB) ✅
4. **Engine paralelo** com `if`/`for`/`set` e `on_error`
5. **NETCONF** e **SNMP**
6. **Telnet** e drivers Huawei, Juniper, MikroTik
7. **API REST, daemon e cron**
8. **Plugins WASM**
9. **Parsing** com TextFSM, regex e JSON; `<rhai>`

## Build e testes

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Os testes de banco rodam sempre no SQLite. Para rodar a mesma bateria nos
outros bancos, suba os serviços e passe as URLs:

```bash
docker run -d -p 5432:5432 -e POSTGRES_PASSWORD=pongate -e POSTGRES_DB=pongate postgres:16-alpine
docker run -d -p 3306:3306 -e MYSQL_ROOT_PASSWORD=pongate -e MYSQL_DATABASE=pongate mysql:8.4
docker run -d -p 27017:27017 mongo:7

PONGATE_TEST_POSTGRES=postgres://postgres:pongate@127.0.0.1/pongate \
PONGATE_TEST_MYSQL=mysql://root:pongate@127.0.0.1/pongate \
PONGATE_TEST_MONGODB=mongodb://127.0.0.1/pongate_test \
  cargo test -p pongate-store -p pongate-inventory --all-features
```

Requer Rust 1.94+ (conferido no CI). O CI roda em Linux, macOS e Windows,
além da checagem de MSRV, do `cargo audit` e de um job com PostgreSQL,
MySQL e MongoDB reais. Os testes de SSH sobem um
servidor SSH local que se comporta como um Cisco IOS (login, enable,
`--More--`, modo de configuração, VLANs e erros), então nenhum teste
precisa de equipamento real.

## Licença

[Apache 2.0](LICENSE).
