# pongate — Plano

Automação para equipamentos de rede multi-fabricante, escrita em Rust, com
suporte a vários protocolos (SSH, Telnet, NETCONF, SNMP e outros), API HTTP,
agendamento por cron e scripts totalmente customizáveis.

## 1. Objetivo

- Cadastrar equipamentos (inventário) e as credenciais de login de cada um.
- Escrever **scripts de execução** que misturam blocos de protocolo
  (`<ssh>`, `<telnet>`, `<netconf>`, `<snmp>` ...) e usam a saída de cada
  bloco como **variável** nos blocos seguintes.
- Rodar scripts sob demanda (CLI ou API) ou **agendados por cron**.
- Executar em muitos equipamentos em paralelo, com histórico de execuções.
- Ser extensível com **plugins**: vários plugins instalados ao
  mesmo tempo, cada um podendo adicionar tags de script, protocolos, drivers,
  filtros, rotas de API e dados próprios (seção 8).

## 2. Arquitetura (workspace de crates)

```
pongate/
├── Cargo.toml                 # [workspace], versões compartilhadas
├── crates/
│   ├── pongate-core/          # tipos de domínio, erros, trait Transport
│   ├── pongate-script/        # parser dos scripts (<ssh>, <netconf> ...) + AST
│   ├── pongate-template/      # variáveis e templates ({{ var }}), filtros
│   ├── pongate-engine/        # executor: roda o AST nos dispositivos
│   ├── pongate-inventory/     # equipamentos, grupos, credenciais (cofre)
│   ├── pongate-store/         # trait Store + SQLite (padrão), PostgreSQL, MySQL/MariaDB, MongoDB
│   ├── pongate-history/       # histórico de execuções no banco
│   ├── pongate-scheduler/     # cron, fila de jobs
│   ├── pongate-api/           # API REST (axum) + OpenAPI
│   ├── transports/
│   │   ├── pongate-ssh/       # SSH CLI interativo (russh)
│   │   ├── pongate-telnet/    # Telnet (implementação própria sobre tokio)
│   │   ├── pongate-netconf/   # NETCONF sobre subsistema SSH (RFC 6241/6242)
│   │   └── pongate-snmp/      # SNMP v1/v2c/v3
│   ├── pongate-drivers/       # perfis por fabricante + CliSession (prompt, paginação, enable)
│   └── pongate-testkit/       # equipamentos e servidores falsos para os testes (não publicado)
└── bins/
    ├── pongate/               # CLI: run, validate, inventory, server
    └── pongated/              # daemon: API + scheduler + workers
```

Regras de dependência (de baixo para cima, sem ciclos):

- `pongate-core` não depende de nenhum outro crate do projeto.
- Os transports dependem só de `core` (e `drivers` para SSH/Telnet).
- `engine` depende de `core`, `script`, `template` e dos transports por
  *feature flags* (`ssh`, `telnet`, `netconf`, `snmp`), assim dá para compilar
  só o que precisa.
- `store` só depende de crates externos; `inventory` depende de `core` e
  `store`.
- `api` e `scheduler` dependem de `engine`, `inventory` e `store`.
- `plugin-host` depende de `core` e expõe um `Registry` que o `engine`, a
  `api` e o `scheduler` consultam. Os protocolos nativos se registram no mesmo
  `Registry`, então plugin e built-in são tratados igual.
- Os binários só fazem a "colagem".

### 2.1 Trait de transporte

Todo protocolo implementa a mesma interface, o engine não sabe qual é:

```rust
#[async_trait]
pub trait Transport: Send {
    async fn connect(&mut self, target: &Target, creds: &Credential) -> Result<()>;
    async fn execute(&mut self, block: &Block, vars: &Vars) -> Result<Output>;
    async fn close(&mut self) -> Result<()>;
}
```

`Output` guarda `raw: String`, `lines`, `structured: Option<serde_json::Value>`
(XML do NETCONF e varbinds do SNMP viram JSON), `duration` e `status`.

Uma sessão por (dispositivo, protocolo) é aberta sob demanda e reaproveitada
durante o script inteiro.

## 3. Formato do script

Arquivo `.pg` (texto). Tags de protocolo com conteúdo **cru**: tudo entre
`<ssh>` e `</ssh>` é enviado como está (após interpolar `{{ }}`), então
comandos com `<`, `>` ou `|` não quebram o parser.

```xml
<vars>
  vlan = 120
</vars>

<ssh as="ver">
show version
</ssh>

<set var="model" from="ver" regex="Model number\s*:\s*(\S+)" />

<ssh as="cfg" mode="config">
vlan {{ vlan }}
 name CUSTOMER_{{ device.name | upper }}
</ssh>

<netconf op="get-config" source="running" as="ifaces">
  <filter type="subtree">
    <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces"/>
  </filter>
</netconf>

<snmp op="get" as="uptime">
1.3.6.1.2.1.1.3.0
</snmp>

<if cond="model starts_with 'WS-C3850'">
  <ssh>write memory</ssh>
</if>

<for item="i" in="ifaces.interfaces.interface">
  <ssh>show interface {{ i.name }}</ssh>
</for>

<log>{{ device.name }}: {{ model }}, uptime {{ uptime.value }}</log>
```

Atributos comuns em todo bloco: `as` (nome da variável de saída),
`device`/`group` (alvo, padrão = dispositivo atual), `timeout`,
`on_error="fail|continue|retry(3)"`, `expect` (regex de prompt, SSH/Telnet),
`parse="textfsm:template|regex|json|xml"`.

Variáveis disponíveis: `device.*` (dados do inventário), `vars.*`, saídas
anteriores por nome (`ver.raw`, `ver.lines[0]`, `ifaces.structured...`),
`env.*` e `run.*` (id, horário, quem disparou).

Espera: `<wait seconds="N"/>` pausa; `<wait> blocos </wait>` repete os
blocos até responderem sem erro e, se houver `until="texto"` ou
`regex="..."`, até a saída (do último bloco ou da variável em `from`)
bater. `interval`, `timeout`, `on_error="fail|continue"` e `as`. Erro de
bloco dentro do `<wait>` vira nova tentativa com sessão reaberta.

Lógica: `<if>`, `<for>`, `<set>` cobrem o básico. Para lógica mais pesada,
um bloco `<rhai>...</rhai>` (linguagem embutida Rhai) com acesso às mesmas
variáveis. Assim não inventamos uma linguagem de programação dentro das tags.

## 4. Inventário e credenciais

- `Device { name, host, platform, ports, groups, tags, vars }` + credencial
  própria opcional (por nome).
- `Group { name, description, credential, vars }`.
- `Credential { name, kind: Password | Key | SnmpCommunity | SnmpV3{...} }`
- Herança grupo → equipamento: variáveis dos grupos na ordem da lista (o
  último vence), variáveis do equipamento vencem as dos grupos; credencial
  do equipamento ou do primeiro grupo que tiver uma.
- `platform` escolhe o driver (`cisco_ios`, `huawei_vrp`, `juniper_junos`,
  `mikrotik_routeros`, `generic` ...).
- Segredos cifrados em repouso com AES-256-GCM: nonce aleatório por valor,
  formato versionado (`1 || nonce || cifrado`) e o nome da credencial como
  dado associado. Chave mestra de 256 bits fora do banco (arquivo 0600 ou
  `PONGATE_MASTER_KEY`), com um valor de verificação no banco para recusar
  chave errada. Nunca aparecem em logs, no export nem na API.
- As referências (grupo de um equipamento, credencial de um grupo) são
  conferidas no `pongate-inventory`, não por chave estrangeira, para valer
  igual em todos os bancos.
- Import/export em YAML (sem segredos) para versionar o inventário em git.

### 4.1 Bancos de dados

`pongate-store` define a trait `Store`: registros JSON identificados por
nome dentro de uma coleção (`devices`, `groups`, `credentials`, `meta`, e
depois `runs`, `schedules`, dados de plugins). Toda regra de negócio fica
acima dela, então qualquer banco que guarde um documento por chave serve.

| Banco | Implementação | Feature |
| --- | --- | --- |
| SQLite (padrão) | `sqlx`, SQLite embutido, arquivo local em WAL | `sqlite` |
| PostgreSQL | `sqlx` + rustls | `postgres` |
| MySQL / MariaDB | `sqlx` + rustls, nomes com `utf8mb4_bin` | `mysql` |
| MongoDB | driver oficial `mongodb`, documento nativo | `mongodb` |

SQL usa uma tabela `pongate_records (collection, name, data)`; o MongoDB usa
uma coleção `pongate_<coleção>` com o nome em `_id`. O histórico de
execuções tem tabela própria, `pongate_runs (id, started_at, device,
script, status, trigger, data)`, com índices nas colunas de filtro e o
documento completo em `data` (no MongoDB, a coleção `pongate_runs`). O banco é escolhido
pela URL (`--db`/`PONGATE_DB`). A mesma bateria de testes roda nos quatro
(SQLite sempre; os outros no CI com serviços reais).

## 5. Drivers de fabricante (SSH/Telnet)

O ponto mais difícil de CLI interativa é saber quando o comando terminou.
Cada driver define:

- regex de prompt (normal, enable, config);
- comando para desligar paginação (`terminal length 0`, `screen-length 0 temporary` ...);
- como entrar/sair do modo enable/config;
- padrões de erro (`% Invalid input`, `Error:`) que viram falha do bloco.

Drivers em TOML embutidos (`crates/pongate-drivers/drivers/*.toml`) +
possibilidade de o usuário cadastrar os próprios sem recompilar
(`--drivers-dir`). A lógica de diálogo com a CLI (`CliSession`) fica no
`pongate-drivers` e funciona sobre qualquer fluxo de bytes, então SSH e
Telnet usam o mesmo código.

## 6. API (pongated)

REST com axum, autenticação por token (depois RBAC):

- `GET/POST/PUT/DELETE /api/v1/devices`, `/groups`, `/credentials`
- `GET/POST /api/v1/scripts`, `POST /api/v1/scripts/validate`
- `POST /api/v1/runs` (script + alvos + vars) → `run_id`
- `GET /api/v1/runs/{id}`, `GET /api/v1/runs/{id}/events` (SSE/WebSocket ao vivo)
- `GET/POST/DELETE /api/v1/schedules` (cron + script + alvos)
- `/openapi.json` gerado (utoipa)

## 7. Agendamento

- Expressões cron com segundos e fuso horário (crate `croner`).
- Schedules persistidos no banco; o daemon recarrega ao iniciar.
- Política de sobreposição: `skip`, `queue` ou `parallel`.
- Limite de concorrência global e por dispositivo (evita duas sessões
  mexendo no mesmo equipamento ao mesmo tempo).
- Toda execução agendada grava no histórico (`pongate-history`) com
  origem `schedule` e o nome do agendamento; retenção configurável usando
  o mesmo `prune` da CLI.

## 6.1 Histórico de execuções (v0.8)

`pongate-history` grava cada execução no banco do inventário, nos quatro
bancos. A execução entra com status `running` antes do primeiro bloco e é
atualizada no fim, então uma execução interrompida continua visível.

- Origem: `manual` (CLI), `schedule` (cron) ou `api`, com nome do
  agendamento/cliente, usuário e máquina.
- Script (nome, caminho e conteúdo na hora), equipamento, nomes das
  credenciais (geral e por protocolo; nunca o segredo), variáveis de
  entrada, início, fim, duração, status (`running`, `ok`, `failed`) e erro.
- Passos na ordem: blocos (o que foi enviado já com as variáveis,
  atributos, saída bruta e estruturada, erro, tentativas que falharam,
  duração), variáveis definidas, `<log>` e andamento do `<wait>`. Saídas
  acima de 1 MiB são cortadas com aviso.
- Ids ordenáveis pelo tempo (`<ms em hexa>-<aleatório>`); consulta por id,
  começo do id ou `last`; filtros por equipamento, script, status, origem e
  período, com paginação. É a mesma consulta que a API vai expor em
  `GET /api/v1/runs`.
- CLI: `pongate history list|show|prune`; `pongate run` grava por padrão
  (`--no-history`, `--trigger`, `--trigger-name`, `--user`).

## 8. Plugins

Ideia: o núcleo só sabe executar blocos e falar com o `Registry`. Tudo que é
"extra" chega por plugin, e vários plugins rodam juntos.

### 8.1 O que um plugin pode registrar

| Ponto de extensão | Exemplo de uso no script |
|---|---|
| **Tag de bloco** | `<zabbix op="ack" as="r">...</zabbix>`, `<http url="...">` |
| **Transporte** | um protocolo novo (gNMI, RESTCONF, API proprietária) |
| **Driver de fabricante** | `platform: datacom_dmos` |
| **Filtro/função de template** | `{{ ver.raw \| parse_huawei_version }}` |
| **Parser** | `parse="myplugin:interfaces"` |
| **Hook de execução** | `before_run`, `after_block`, `on_error` (ex.: notificar Telegram) |
| **Rotas de API** | `/api/v1/plugins/backup/...` |
| **Modelos/dados próprios** | tabelas com prefixo do plugin, migrations do plugin |
| **Fonte de inventário** | sincronizar equipamentos de um IPAM, CMDB ou planilha |

### 8.2 Formato: WebAssembly (Component Model)

- Plugin = arquivo `.wasm` + `pongate-plugin.toml` (nome, versão, versão mínima
  do pongate, permissões pedidas, config com schema).
- Interface definida em **WIT** (`pongate-plugin-api`); o SDK em Rust gera os
  bindings, mas dá para escrever plugin em qualquer linguagem que compile para
  componente WASM (Go, Python, JS, C).
- Rodam em `wasmtime`, isolados: sem acesso a rede, disco ou segredos, a não
  ser o que o manifesto pede e o admin aprova (`net = ["10.0.0.0/8:443"]`,
  `secrets = ["zabbix_token"]`). Um plugin com bug não derruba o daemon.
- Instalar/atualizar sem recompilar o pongate: `pongate plugin install
  ./backup.wasm`, ou via API. Ativar/desativar e configurar por plugin.
- Alternativas consideradas: `.so`/`dylib` nativo (rápido, mas ABI de Rust é
  instável e sem isolamento) e só Rhai (simples, mas fraco para protocolos).
  Os protocolos nativos (SSH, NETCONF...) continuam crates Rust compiladas,
  só registradas pelo mesmo `Registry`.
- Plugin "leve" em Rhai também é aceito, para filtros e hooks simples.

### 8.3 Exemplo de manifesto

```toml
[plugin]
name = "zabbix"
version = "0.1.0"
pongate = ">=0.3"

[provides]
tags = ["zabbix"]
filters = ["zbx_severity"]
hooks = ["on_error"]

[permissions]
net = ["zabbix.example.local:443"]
secrets = ["zabbix_token"]

[config]
url = { type = "string", required = true }
```

### 8.4 Regras

- Nome de tag/filtro com conflito entre plugins: erro na carga, a não ser que
  o usuário use o nome qualificado (`<zabbix:ack>`).
- Versão da interface WIT semântica; o host recusa plugin incompatível com
  mensagem clara.
- Cada chamada de plugin tem timeout e limite de memória/combustível.
- `pongate script validate` conhece as tags dos plugins instalados.

## 9. Stack sugerida

| Área | Crate |
|---|---|
| Async | `tokio` |
| SSH / NETCONF | `russh` (puro Rust) |
| Telnet | implementação própria (negociação IAC simples) |
| SNMP | `snmp2` (v1/v2c/v3) |
| XML | `quick-xml` |
| Templates | `minijinja` |
| Lógica embutida | `rhai` |
| Plugins | `wasmtime` (Component Model, WIT) |
| API | `axum` + `utoipa` |
| Banco | `sqlx` (SQLite / PostgreSQL / MySQL) e `mongodb` |
| Cofre | `aes-gcm` (AES-256-GCM), `zeroize` |
| Cron | `croner` |
| CLI | `clap` |
| Logs | `tracing` |
| Erros | `thiserror` (libs), `anyhow` (bins) |

## 10. Roadmap

1. ✅ **Fundação**: workspace, `core`, CI (fmt, clippy, test), parser de
   script com testes de snapshot.
2. ✅ **SSH CLI**: `pongate-ssh` + drivers `generic` e `cisco_ios`; `pongate run
   script.pg --host x` funcionando com variáveis.
3. ✅ **Inventário e cofre**: CRUD, grupos com herança, credenciais
   cifradas, import/export YAML; SQLite, PostgreSQL, MySQL/MariaDB e MongoDB.
4. ✅ **Telnet** (v0.5): `pongate-telnet` com negociação de opções e
   login, reaproveitando a `CliSession` do SSH; um script pode misturar
   `<ssh>` e `<telnet>` no mesmo equipamento.
5. ✅ **NETCONF** (v0.6): `pongate-netconf` sobre o subsistema SSH `netconf`,
   framing 1.0 e 1.1, `get`, `get-config`, `edit-config`, `commit`,
   `lock`/`unlock` e RPC livre, com a resposta convertida para JSON.
6. ✅ **SNMP** (v0.7): `pongate-snmp` v1/v2c com `get`, `get-next`, `walk`,
   `bulk-walk` e `set`; credencial por protocolo no inventário.
7. ✅ **Histórico de execuções** (v0.8): cada execução e cada passo gravados
   no banco (origem manual/agendada/API, usuário, tempos, status, saídas e
   variáveis, sem segredos) e `pongate history`.
8. **Engine paralelo**: muitos dispositivos, `if/for`, relatório; mais
   drivers (Huawei, Juniper, MikroTik).
9. **API + daemon + scheduler**.
10. **Plugins**: `plugin-api` (WIT + SDK), `plugin-host`, tags e filtros
   de plugin no script; depois hooks, rotas de API e dados próprios.
11. **Parsing**: TextFSM/regex/JSON, `<rhai>`.
12. Extras (muitos como plugins): SFTP/SCP para backup, gNMI, RESTCONF, UI web, notificações (webhook, e-mail).

## 11. Regras do repositório

- Todo commit com autor `Pedrvisk <pedrobrbrpedro@gmail.com>`.
- Idioma: variáveis, funções, tipos, nomes de crates, tags e atributos de
  script em **inglês**. Comentários no código, `README.md` e mensagens de
  commit em **português**.
- `agents.md` é local e está no `.gitignore`.
- `cargo fmt` e `cargo clippy -D warnings` limpos antes de commitar.
