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
- Ser extensível com **adapters**: vários adapters instalados ao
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
│   ├── pongate-schedule/      # agendamentos: seletor + cron + paralelismo limitado
│   ├── pongate-runner/        # execução de rodadas (CLI, agendador e API)
│   ├── pongate-auth/          # chaves da API (escopos, hash, expiração)
│   ├── pongate-api/           # API REST (axum) + OpenAPI
│   ├── transports/
│   │   ├── pongate-ssh/       # SSH CLI interativo (russh)
│   │   ├── pongate-telnet/    # Telnet (implementação própria sobre tokio)
│   │   ├── pongate-netconf/   # NETCONF sobre subsistema SSH (RFC 6241/6242)
│   │   └── pongate-snmp/      # SNMP v1/v2c/v3
│   ├── pongate-drivers/       # perfis por fabricante + CliSession (prompt, paginação, enable)
│   └── pongate-testkit/       # equipamentos e servidores falsos para os testes (não publicado)
└── bins/
    └── pongate/               # pacote dos binários: CLI `pongate` (run, validate, inventory,
                               # schedule, apikey ...) e `src/bin/pongated.rs` (API + agendador)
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
- `adapter-host` depende de `core` e expõe um `Registry` que o `engine`, a
  `api` e o `scheduler` consultam. Os protocolos nativos se registram no mesmo
  `Registry`, então adapter e built-in são tratados igual.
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

Escape por destino (v0.12.1): no corpo de `<ssh>`, `<telnet>` e `<snmp>`
(uma linha por comando) um valor com quebra de linha ou caractere de
controle é erro, para uma variável não virar comando extra; no corpo de
`<netconf>` o valor é escapado como XML. `| safe` libera de propósito.
Atributos, `<log>` e `<set>` não mudam.

Transação: `<transaction>` com passos, `<rollback>` logo depois de cada
passo que se desfaz e `<verify>` opcional no fim (seção 12).

Espera: `<wait seconds="N"/>` pausa; `<wait> blocos </wait>` repete os
blocos até responderem sem erro e, se houver `until="texto"` ou
`regex="..."`, até a saída (do último bloco ou da variável em `from`)
bater. `interval`, `timeout`, `on_error="fail|continue"` e `as`. Erro de
bloco dentro do `<wait>` vira nova tentativa com sessão reaberta.

Lógica: `<if>`, `<for>`, `<set>` cobrem o básico. Para lógica mais pesada,
um bloco `<rhai>...</rhai>` (linguagem embutida Rhai) com acesso às mesmas
variáveis. Assim não inventamos uma linguagem de programação dentro das tags.

## 4. Inventário e credenciais

- `Device { name, host, platform, kind, ports, groups, tags, vars }` +
  credencial própria opcional (por nome).
- `Group { name, description, credential, kind, vars }`.
- **Tipos de dispositivo** (v0.10): `DeviceKind { name, label, description,
  source }`, onde `source` é `builtin` (router, switch, firewall, olt, onu,
  access_point, wireless_controller, load_balancer, bras, radio, cpe,
  server, ups, other) ou `custom` (coleção `device_kinds` no banco, criado
  pela CLI/API/import). Embutidos são só leitura. O tipo é do cadastro e
  não vem de adapter: a lógica por tipo de equipamento fica no script. O equipamento herda o `kind` do primeiro
  grupo que tiver um quando não tem o próprio; `kind` desconhecido é
  recusado; tipo em uso não pode ser removido. Fica em `device.kind` no
  script e no histórico, e é o principal seletor de alvos dos
  agendamentos (seção 7).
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
depois `runs`, `schedules`, dados de adapters). Toda regra de negócio fica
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

No Unix o arquivo SQLite é criado com permissão 0600 (só o dono); um
arquivo que já existe é apertado para 0600 quando possível (v0.13).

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

## 6. API (pongated) (v0.12)

`pongated` serve a API REST (axum) e roda o agendador no mesmo processo,
com a mesma trava por equipamento (`DeviceLocks`): API e cron nunca mexem
no mesmo equipamento ao mesmo tempo. A execução fica no crate
`pongate-runner`, usado pela CLI, pelo agendador e pela API.

- Tudo em `/api/v1`, JSON nos dois sentidos, erros como `{"error": "..."}`.
- Autenticação por chave (`pongate-auth`): `pgk_<prefixo>_<segredo>` em
  `Authorization: Bearer` ou `X-API-Key`. O banco guarda nome, escopo,
  prefixo, SHA-256, expiração, último uso e revogação (coleção `api_keys`);
  a chave só aparece na criação (`pongate apikey create`).
- Escopos: `read` (consulta), `run` (consulta + `POST /runs` e
  `POST /schedules/{name}/run`), `admin` (tudo, inclusive cadastro,
  credenciais e scripts).
- Rotas: `/health` e `/openapi.json` (sem chave), `/me`,
  `/devices`, `/groups`, `/kinds`, `/credentials` (CRUD; segredos entram e
  nunca saem), `/scripts` (pasta de scripts do daemon; `PUT` valida antes de
  gravar) e `/scripts/validate`, `/runs` (script da pasta ou texto + alvos
  por nome ou seletor; `wait` ou 202 e andamento em `/runs/{batch}`),
  `/schedules` (CRUD com próximo disparo e alvos atuais) e
  `/schedules/{name}/run`, `/history` (filtros e paginação) e
  `/history/{id}`.
- Toda rodada da API roda numa tarefa própria (também com `wait`), então
  o cliente desistir não corta a execução; o `pongated` para no Ctrl+C ou
  SIGTERM esperando as rodadas da API e do agendador, e ao subir fecha
  como interrompidas as execuções da API desta máquina que ficaram
  `running` (v0.12.1).
- O último uso de uma chave fica em `meta` (`api_key_used:<nome>`), fora do
  registro da chave: a conferência nunca regrava a chave e não desfaz uma
  revogação feita ao mesmo tempo (v0.12.1).
- Execuções da API vão para o histórico com origem `api` e o nome da chave
  como usuário; o disparo manual de um agendamento fica com origem
  `schedule` e o nome da chave como usuário.
- v0.13: a chave `run` só roda scripts da pasta do daemon; `source` (texto
  livre) e `host_key: accept-any` exigem `admin`. `secret_vars` entram no
  template mas saem mascaradas (`***`) do histórico. A conferência da chave
  busca pelo prefixo num índice em memória (renovado a cada 5 s), sem ler
  todas as chaves a cada pedido. API e agendador dividem um pool só de
  conexões. `--known-hosts`/`PONGATE_KNOWN_HOSTS` define o arquivo de chaves
  de host; leitura e escrita dele rodam fora do runtime, uma escrita por vez.
  Gravação de script é atômica (arquivo temporário + rename).
- OpenAPI 3.1 escrita à mão (`crates/pongate-api/src/openapi.json`); um
  teste confere que toda rota da especificação existe no router.
- Depois: eventos ao vivo (SSE) em `/runs/{batch}/events`, RBAC por grupo
  de equipamentos, rotas de adapters.

## 7. Agendamento (v0.11)

- Um agendamento liga **um script** a **um seletor de equipamentos** e a
  **uma expressão cron** (crate `pongate-schedule`, coleção `schedules`
  no banco do inventário). O seletor (`pongate_inventory::Selector`) é
  resolvido no banco a cada disparo, então um equipamento novo entra
  sozinho na próxima rodada: `kind` (efetivo, com herança do grupo),
  `platform`, `group`, `tag` e nome. Critérios diferentes se somam (E), o
  mesmo critério repetido vale qualquer valor (OU), e os valores aceitam
  `*` (`huawei*`). Tipo, grupo e equipamento escritos errado são
  recusados no cadastro.
- Concorrência limitada por agendamento (`max_parallel`, padrão 3, até
  64): `buffer_unordered` sobre a lista de equipamentos; quando um termina,
  o próximo entra. Falha num equipamento (sem credencial, plataforma
  desconhecida, bloco com erro, rede) vira resultado `failed` e não para
  os outros.
- Cron de 5 campos (minuto) ou 6 (segundo primeiro), `@daily` etc., com
  fuso opcional (`chrono-tz`); sem fuso vale o horário local da máquina.
- `pongate schedule daemon` relê a lista a cada volta (no máximo 30 s),
  então edições valem sem reiniciar. Disparos perdidos com a máquina
  parada viram uma rodada só (a mais recente). Um agendamento que ainda
  está rodando tem o disparo pulado (sem fila). Uma trava por equipamento
  impede dois agendamentos de mexerem no mesmo equipamento ao mesmo
  tempo. Ctrl+C espera as rodadas em andamento.
- v0.13: uma tarefa por equipamento (com semáforo de `max_parallel`), então
  o paralelismo é real; a trava do equipamento é tomada antes de contar o
  tempo, e `device_timeout` corta um equipamento travado sem parar os
  outros. Com `pongated` e `schedule daemon` no mesmo banco, só um líder
  dispara (registro `scheduler_leader` em `meta`, renovado a cada volta,
  assumido por outro depois de 90 s sem renovação; é uma trava de melhor
  esforço, sem compare-and-swap). Com o banco fora, o agendador não avança
  o último disparo e tenta de novo na próxima volta.
- Cada equipamento da rodada vira uma execução no histórico com origem
  `schedule`, `trigger_name` = nome do agendamento e `batch` = id da
  rodada; o resumo da última rodada fica no próprio agendamento
  (`last_run`).
- CLI: `pongate schedule add|edit|list|show|enable|disable|remove|run-now|daemon`;
  `run-now --dry-run` mostra quem entraria.
- Depois: serviço `pongated` com a API; política de sobreposição
  configurável (`skip`/`queue`); `<inventory kind="olt" as="olts"/>` +
  `<for>` dentro do script para casos avançados.

## 7.1 Histórico de execuções (v0.8)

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
  acima de 1 MiB são cortadas com aviso, e a execução inteira fica com no
  máximo 8 MiB (as maiores saídas são reduzidas), para caber no limite de
  16 MB do MongoDB (v0.12.1).
- Status `rolled_back` (v0.14) quando uma `<transaction>` foi desfeita
  por completo; `backups` com a configuração guardada antes das mudanças
  e `rollback_of` na execução que restaurou um backup (seção 12).
- Segredos fora do histórico (v0.13): senhas, enable, community e
  passphrases da credencial usada, valores de `--secret-var`/`secret_vars`
  e o que passar pelo filtro `| secret` viram `***` em comandos, saídas,
  variáveis e erros antes de gravar (valores com menos de 3 caracteres não
  são mascarados).
- Filtros diferenciam maiúsculas e acentos em todos os bancos (no MySQL as
  colunas `device`/`script` são `utf8mb4_bin`, com migração automática).
- Ids ordenáveis pelo tempo (`<ms em hexa>-<aleatório>`); consulta por id,
  começo do id ou `last`; filtros por equipamento, script, status, origem e
  período, com paginação. É a mesma consulta que a API vai expor em
  `GET /api/v1/runs`.
- CLI: `pongate history list|show|prune`; `pongate run` grava por padrão
  (`--no-history`, `--trigger`, `--trigger-name`, `--user`).

## 8. Adapters (v0.15)

O núcleo executa blocos; o que é "extra" chega por adapter, e vários
adapters rodam juntos. Um adapter traz **tags de script** (protocolo novo,
API de outro sistema, tratamento de texto) e **drivers de fabricante**. O
tipo do equipamento NÃO vem de adapter: fica no cadastro (seção 4).

### 8.1 Feito na v0.15

- Crate `pongate-adapter-host`: manifesto (`pongate-adapter.toml`), pasta
  dos instalados (`Registry`, um `state.toml` por adapter com ligado,
  permissões liberadas e configuração) e execução no wasmtime 48 LTS
  (Component Model). Interface WIT `pongate:adapter@0.1.0`
  (`wit/adapter.wit`): o adapter exporta `execute(block-request) ->
  result<block-output, block-error>` e importa `log`, `config`, `secret`
  e `http`.
- Cada tag vira um transporte registrado no engine
  (`Engine::register_transport`), pela tag curta e por `adapter:tag`.
  Tag repetida entre adapters ligados é erro na carga; tags dos blocos
  embutidos são recusadas no manifesto.
- Isolamento: uma instância por execução do script (memória própria),
  `StoreLimits` de 64 MiB, interrupção por época (relógio de 20 ms) com o
  `timeout` do bloco, WASI sem sockets, disco ou ambiente; HTTP feito pelo
  host (ureq + rustls/ring) só para `permissions.net` (`host:porta`,
  `*.dominio:443`, porta `*`), sem redirecionamento, corpo até 8 MiB.
  Armadilha (pânico, memória, prazo) descarta a instância.
- Segredos: só os nomes em `permissions.secrets`; o valor é o primeiro
  segredo da credencial de mesmo nome no cofre, buscado a cada rodada e
  mascarado no histórico.
- CLI `pongate adapter install|list|show|enable|disable|config|remove`;
  `--adapters-dir`/`PONGATE_ADAPTERS_DIR`; `GET /api/v1/adapters`.
- Exemplo em `adapters/examples/texto` (Rust + wit-bindgen, alvo
  `wasm32-wasip2`), com o `.wasm` no repositório para os testes.

### 8.1.1 Feito na v0.16

- Catálogo embutido no binário (`bins/pongate/catalog`, copiado de
  `adapters/<nome>` por `adapters/build-catalog.sh`; um teste confere que
  as cópias batem): `pongate adapter available` e `install <nome>`.
- Adapter oficial `datacom`: driver `datacom_dmos` (com `config_abort`) e
  tag `<datacom>` que lê saídas do DmOS (tabelas pela linha de traços,
  `chave : valor`, RSSI) em JSON. O adapter não fala com o equipamento
  (WASM sem sockets): os comandos vão pelo `<ssh>`/`<netconf>` e o adapter
  trata o texto (`from="var"`).

### 8.1.2 Feito na v0.17

- Função `sql` do host (`query`/`execute`, sqlx MySQL), só para os bancos
  de `permissions.db`. Login: credencial liberada do cofre (usuário e
  senha) > `user`/`password` > URL. Conexão guardada por rodada; limites de
  linhas, bytes e tempo. O SQL é o que o autor escreveu; valores só como
  parâmetros.
- `State.allowed`: o admin libera rede, bancos e segredos depois de
  instalar (`pongate adapter allow|deny`).
- Adapter oficial `mysql` (tag `<mysql>`). PostgreSQL e outros bancos
  podem entrar na mesma função `sql` pelo esquema da URL.

### 8.2 Próximos pontos de extensão

| Ponto de extensão | Exemplo |
|---|---|
| **Filtro/função de template** | `{{ ver.raw \| parse_huawei_version }}` |
| **Parser** | `parse="myadapter:interfaces"` |
| **Hook de execução** | `before_run`, `after_block`, `on_error` (ex.: notificar Telegram) |
| **Rotas de API** | `/api/v1/adapters/backup/...` |
| **Dados próprios** | coleções com prefixo do adapter |
| **Fonte de inventário** | sincronizar equipamentos de um IPAM, CMDB ou planilha |
| **Instalação pela API** | `POST /api/v1/adapters` com o pacote |
| **Cache do compilado** | guardar o código nativo do cranelift por versão |

### 8.3 Regras

- Versão da interface WIT semântica; mudança incompatível sobe o pacote
  (`pongate:adapter@0.2.0`) e o host recusa componente que não fala a
  interface na instalação.
- Cada chamada tem prazo e limite de memória; adapter com bug não derruba
  o daemon.
- O adapter recebe as variáveis do script; segredo de cofre só por
  `secret()` com permissão.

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
| Adapters | `wasmtime` (Component Model, WIT) |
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
8. ✅ **Motor de scripts à prova de falhas** (v0.9): testes de propriedade
   e fuzzing do parser e dos templates, teste por modelo do engine com
   transporte simulado, terminal com saída picotada e sequências ANSI,
   cobertura medida no CI.
9. ✅ **Tipos de dispositivo** (v0.10): OLT, switch, roteador, firewall...
   no cadastro (próprio ou herdado do grupo), filtráveis
   (`pongate device list --kind olt`); tipos personalizados no banco.
10. ✅ **Agendamentos** (v0.11, seção 7): script + seletor de
    equipamentos (tipo, plataforma, grupo, tag) + cron, com no máximo N
    equipamentos ao mesmo tempo, `pongate schedule daemon` e histórico com
    origem `schedule`.
11. ✅ **Rollback** (v0.14, seção 12): `<transaction>`/`<rollback>`/
    `<verify>`, candidate e confirmed-commit no NETCONF, backup antes da
    mudança e `pongate rollback`.
12. **Engine**: `if/for`, `<inventory>`; mais drivers (Huawei, Juniper,
    MikroTik).
13. ✅ **API + daemon** (v0.12, seção 6): API REST com chaves por escopo,
    OpenAPI e o `pongated` com o agendador junto.
14. **Agents distribuídos** (seção 13): execução a partir de servidores
    diferentes, com atualização automática.
15. ✅ **Adapters** (v0.15, seção 8): `pongate-adapter-host` (WIT,
    wasmtime, permissões), tags e drivers de adapter e `pongate adapter`;
    depois filtros, hooks, rotas de API e dados próprios.
16. **Parsing**: TextFSM/regex/JSON, `<rhai>`.
17. Extras (muitos como adapters): SFTP/SCP para backup, gNMI, RESTCONF, UI web, notificações (webhook, e-mail).

## 11. Regras do repositório

- Todo commit com autor `Pedrvisk <pedrobrbrpedro@gmail.com>`.
- Idioma: variáveis, funções, tipos, nomes de crates, tags e atributos de
  script em **inglês**. Comentários no código, `README.md` e mensagens de
  commit em **português**.
- `agents.md` é local e está no `.gitignore`.
- `cargo fmt` e `cargo clippy -D warnings` limpos antes de commitar.

## 12. Rollback (v0.14)

Desfazer uma mudança que deu errado, em três níveis.

1. **`<transaction>` com `<rollback>` e `<verify>`** no script. Cada passo
   pode ter o seu desfazer logo depois; se um passo (ou o `<verify>` do
   fim) falha, o engine roda os `<rollback>` dos passos que já tinham dado
   certo, em ordem inversa, e a execução termina como `rolled_back` no
   histórico (`failed` se algum `<rollback>` falhar; todos são tentados).
   O `<rollback>` do passo que falhou e o de um passo `on_error="continue"`
   que falhou não rodam. Sem transação dentro de transação nem dentro de
   `<wait>` (lá falha vira tentativa). O AST tem `Node::Transaction` com
   `steps: Vec<TxStep { node, rollback }>` e `verify`.

   ```xml
   <transaction backup="true">
     <ssh mode="config">vlan {{ vlan }}</ssh>
     <rollback><ssh mode="config">no vlan {{ vlan }}</ssh></rollback>

     <ssh mode="config">interface Gi1/0/1
      switchport access vlan {{ vlan }}</ssh>
     <rollback><ssh mode="config">default interface Gi1/0/1</ssh></rollback>

     <verify><ssh>show vlan id {{ vlan }}</ssh></verify>
   </transaction>
   ```

2. **Transação nativa no transporte.** A trait `Transport` ganhou
   `tx_begin`/`tx_prepare`/`tx_commit`/`tx_abort` (padrão: sem transação
   nativa). O engine chama `tx_begin` na primeira vez que um protocolo é
   usado dentro da transação. No NETCONF com `:candidate`: `lock` em
   `running` e `candidate`, `discard-changes` para começar limpo,
   `edit-config` sem `target` vai para a `candidate`; antes do `<verify>`,
   `commit confirmed` com `confirm_timeout` (padrão 120 s) quando há
   `:confirmed-commit`, senão `commit`; no fim, `commit` de confirmação e
   `unlock`. Falha antes do commit = `discard-changes`; depois do commit
   confirmado = `cancel-commit` (1.1) ou fechar a sessão (1.0, o
   equipamento volta sozinho). Os `<rollback>` dos passos num protocolo
   desfeito nativamente são pulados; se o protocolo não conseguiu desfazer
   (commit sem confirmed), eles rodam. Dentro da transação, `op="commit"`,
   `discard-changes`, `cancel-commit`, `lock` e `unlock` são recusados.
   Sessão que cai no meio da transação nativa vira erro (as mudanças
   pendentes se perderam) e a transação volta.

3. **Backup e restauração.** `Transport::backup` (NETCONF: `get-config`
   da `running`, só o conteúdo de `<data>`; SSH/Telnet: `backup_command`
   do driver, `show running-config` no `cisco_ios`) e
   `Transport::restore` (NETCONF: `edit-config` com
   `default-operation=replace`, pela `candidate` + `commit` quando existe;
   os outros ainda não restauram). Pedido por `--backup` (CLI, agendamento,
   `backup` na API: antes do primeiro bloco) ou `<transaction
   backup="true">` (antes do primeiro passo); o protocolo é o NETCONF se o
   script usa, senão o primeiro bloco que não é SNMP. Fica em
   `Run.backups` (até 4 MiB cada, mascarado como o resto) com o evento
   `Event::Backup`. `pongate rollback <execução>` lê o backup, busca a
   configuração atual (`Engine::fetch_config`), mostra o diff e, com
   confirmação (`--yes` fora de terminal), chama
   `Engine::restore_config`, que guarda a configuração do momento antes e
   grava a restauração como execução nova com `rollback_of` apontando
   para a original. Backup cortado ou com `***` não é aplicado.

Depois: restauração por CLI com `configure replace` por fabricante (o
driver dizendo como), rollback pela API (`POST /history/{id}/rollback`) e
diff semântico de XML.

## 13. Agents distribuídos (planejado)

O servidor central (`pongated`) não precisa alcançar todos os
equipamentos. Agents rodam em servidores espalhados (um por site, por
cliente, dentro de cada rede isolada) e executam a partir dali.

- **Agent** = o mesmo binário em modo `pongate agent`, com o engine e os
  transportes. Ele **abre a conexão** para o central (WebSocket/gRPC sobre
  TLS, com mTLS ou token de registro), então não precisa de porta aberta
  no site.
- **Atribuição**: cada dispositivo ou grupo tem um campo `agent` (com
  herança igual à da credencial). Sem agent, roda no próprio central.
  Um grupo de agents pode dividir a carga e servir de reserva.
- **Despacho**: o central monta o job (script, variáveis, credenciais
  decifradas só para aquele job, cifradas com a chave do agent) e envia; o
  agent devolve os eventos ao vivo, que vão para o histórico do central.
  Segredos nunca ficam gravados no agent.
- **Agendamento**: o cron do central despacha para o agent certo; se o
  agent estiver offline, o job espera numa fila com prazo ou falha com
  `agent_offline`, conforme a política do agendamento.
- **Atualização automática**: o agent informa versão e plataforma; o
  central oferece a versão nova (binário assinado das GitHub Releases ou
  espelho interno), o agent baixa, confere a assinatura, troca o binário e
  reinicia fora de uma execução, com volta automática se não subir.
  Canal `stable`/`beta` e janela de manutenção configuráveis.
- **Saúde**: heartbeat, versão, carga e alcance (testes de conexão) de
  cada agent na API e na CLI (`pongate agent list`).
