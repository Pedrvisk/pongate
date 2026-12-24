# Desenvolvimento

[README](../README.pt-BR.md) · [English](development.md)

## Arquitetura

Workspace com um crate por responsabilidade. Hoje existem:

| Crate | O que faz |
| --- | --- |
| [`pongate-core`](../crates/pongate-core) | Tipos de domínio (`Device`, `Credential`, `Output`), `Secret` que nunca aparece em logs, erros e a trait `Transport` |
| [`pongate-script`](../crates/pongate-script) | Parser e AST dos scripts `.pg`, com erros de linha e coluna |
| [`pongate-template`](../crates/pongate-template) | Interpolação `{{ var }}` com filtros |
| [`pongate-drivers`](../crates/pongate-drivers) | Drivers de fabricante em TOML e a `CliSession` (prompt, paginação, enable, config, erros) |
| [`pongate-snmp`](../crates/transports/pongate-snmp) | Transporte SNMP v1/v2c com BER próprio (`get`, `get-next`, `walk`, `bulk-walk`, `set`) |
| [`pongate-ssh`](../crates/transports/pongate-ssh) | Transporte SSH com PTY (senha, keyboard-interactive, chave, `known_hosts`) |
| [`pongate-netconf`](../crates/transports/pongate-netconf) | Transporte NETCONF sobre SSH (framing 1.0 e 1.1, operações do RFC 6241, XML para JSON) |
| [`pongate-telnet`](../crates/transports/pongate-telnet) | Transporte Telnet (negociação de opções, login `Username:`/`Password:`) usando a mesma `CliSession` do SSH |
| [`pongate-engine`](../crates/pongate-engine) | Executa o script num equipamento e guarda as saídas como variáveis |
| [`pongate-store`](../crates/pongate-store) | Trait `Store` (inventário e histórico) e os bancos SQLite, PostgreSQL, MySQL/MariaDB e MongoDB |
| [`pongate-schedule`](../crates/pongate-schedule) | Agendamentos: script + seletor de equipamentos + cron, com paralelismo limitado |
| [`pongate-runner`](../crates/pongate-runner) | Executa rodadas (script em N equipamentos, no máximo X por vez, gravando no histórico) para a CLI, o agendador e a API |
| [`pongate-auth`](../crates/pongate-auth) | Chaves da API: escopos `read`/`run`/`admin`, expiração, último uso e só o hash no banco |
| [`pongate-api`](../crates/pongate-api) | API REST (axum) com OpenAPI 3.1 |
| [`pongate-history`](../crates/pongate-history) | Histórico de execuções: cada execução e cada passo gravados no banco, com filtros e retenção |
| [`pongate-inventory`](../crates/pongate-inventory) | Equipamentos, grupos com herança, cofre de credenciais (AES-256-GCM) e import/export YAML |
| [`pongate-adapter-host`](../crates/pongate-adapter-host) | Adapters: manifesto, pasta dos instalados e execução isolada no wasmtime (Component Model, interface WIT) |
| [`pongate-testkit`](../crates/pongate-testkit) | Cisco IOS falso, servidores SSH, Telnet e NETCONF e agente SNMP locais para os testes (não publicado) |
| [`pongate`](../bins/pongate) | O pacote dos binários: a CLI `pongate` (`validate`, `run`, `rollback`, `device`, `group`, `kind`, `credential`, `vault`, `inventory`, `schedule`, `apikey`, `history`, `adapter`, `drivers`, `databases`) e o daemon `pongated` (API REST + agendador no mesmo processo, em `src/bin/pongated.rs`) |

O desenho completo está no [PLAN.md](../PLAN.md).

## Roadmap

### Proposta: adapters padrão de protocolo

Distribuir SSH, Telnet, NETCONF e SNMP junto com o Pongate para funcionar offline
desde a primeira instalação. Dar a cada adapter `name`, `version` (SemVer) e
`description`. Permitir atualização oficial explícita e retorno à versão
embutida sem mudar tags `.pg`, inventário ou credenciais existentes.

Começar pelo SNMP. A API atual de adapters executa um bloco por vez e componentes
WASM não abrem sockets. Validar a interface de transporte e a volta à versão
offline antes de migrar os demais. SSH, Telnet e NETCONF precisam manter sessões
entre blocos, inclusive durante transações e rollback.

1. **Fundação**: workspace, core, parser de scripts, CI ✅
2. **SSH CLI** com drivers `generic` e `cisco_ios`; `pongate run` funcionando ✅
3. **Inventário e cofre** de credenciais (SQLite, PostgreSQL, MySQL, MongoDB) ✅
4. **Telnet** com a mesma CLI do SSH e uso cruzado entre protocolos (v0.5) ✅
5. **NETCONF** sobre SSH com saída estruturada em JSON (v0.6) ✅
6. **SNMP** v1/v2c com `get`, `walk` e `set` e credencial por protocolo (v0.7) ✅
7. **Histórico de execuções** no banco e `pongate history` (v0.8) ✅
8. **Motor de scripts à prova de falhas**: propriedade, fuzzing, modelo e cobertura no CI (v0.9) ✅
9. **Tipos de dispositivo** (OLT, switch, roteador...) no cadastro, com tipos personalizados (v0.10) ✅
10. **Agendamentos**: script + alvos ("todas as OLTs Huawei") + cron, com no máximo N equipamentos por vez (v0.11) ✅
11. **Rollback**: `<transaction>`/`<rollback>`/`<verify>`, NETCONF na candidate com confirmed-commit, backup no histórico e `pongate rollback` (v0.14) ✅
12. **`if`/`for`** no script, `<inventory>` e mais drivers (Huawei, Juniper, MikroTik)
13. **API REST e daemon** `pongated`, com chaves por escopo e OpenAPI (v0.12) ✅
14. **Agents distribuídos** em vários servidores, com atualização automática
15. **Adapters WASM**: tags e drivers em componentes isolados, com permissões no manifesto e `pongate adapter` (v0.15) ✅; catálogo e adapter Datacom (v0.16) ✅; adapter MySQL com a função `sql` do host (v0.17) ✅
16. **Parsing** com TextFSM, regex e JSON; `<rhai>`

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

Requer Rust 1.95+ (conferido no CI). O CI roda em Linux, macOS e Windows,
além da checagem de MSRV, do `cargo audit` e de um job com PostgreSQL,
MySQL e MongoDB reais. Os testes de SSH sobem um
servidor SSH local que se comporta como um Cisco IOS (login, enable,
`--More--`, modo de configuração, VLANs e erros), então nenhum teste
precisa de equipamento real.

### Publicar no crates.io

Cada crate do workspace é publicado separado, e o pacote `pongate` (com os
binários `pongate` e `pongated`) depende de todos. O workflow **Publicar no
crates.io** (Actions > Run workflow, no `main`) faz isso em ordem de
dependência com `cargo publish --workspace`. Por padrão ele só ensaia
(`--dry-run`: empacota e compila cada crate sem enviar); desmarcando "Só
ensaio", publica usando o secret `CARGO_REGISTRY_TOKEN`. Para ensaiar na
sua máquina:

```bash
cargo publish --workspace --dry-run
```

A versão das dependências internas fica no `Cargo.toml` da raiz
(`pongate-core = { version = "0.19.0", path = ... }`) e sobe junto com a
versão do workspace; o workflow confere isso antes de publicar. Uma versão
publicada não pode ser trocada, só retirada (`cargo yank`).

### Como o motor de scripts é testado

| Camada | O que é testado |
| --- | --- |
| Parser | Testes de propriedade com milhares de scripts gerados: um AST aleatório escrito como texto (indentação, CRLF, comentários, Unicode, `<`/`>`/`|` nos comandos) volta igual; qualquer texto dá script ou erro com linha e coluna válidas, nunca pânico. Mais os casos de borda um a um (BOM, aninhamento de 1 milhão de níveis, 200 mil blocos) |
| Templates | Qualquer valor entra sem escape nem reinterpretação; laços gigantes e saídas enormes param com erro |
| Engine | Transporte simulado (`MockProtocol` no `pongate-testkit`) que confere o contrato de cada sessão: variáveis entre SSH, NETCONF e SNMP, `on_error`, `retry(N)`, queda e reconexão, `<wait>` aninhado, erros de template, sessões sempre fechadas, 31 execuções simultâneas. Um teste por modelo compara o engine com um modelo independente em centenas de scripts aleatórios |
| Terminal | Saída picotada em pedaços de 1 a 64 bytes (UTF-8 cortado no meio), paginação de vários fabricantes, cores e títulos ANSI, prompt mudando, conexão caindo no meio do comando |
| Fuzzing | [`fuzz/`](../fuzz) com `cargo-fuzz` para o parser e os templates |

```bash
# Propriedades com mais casos (o CI usa 10 mil)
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
