# pongate

Automação de equipamentos de rede multi-fabricante, escrita em Rust.
Conecta em roteadores, switches, OLTs e firewalls por **SSH**, **Telnet**,
**NETCONF** e **SNMP**, executa scripts customizados e usa a saída de cada
comando como variável nos passos seguintes. Tem inventário com credenciais
cifradas, API REST, agendamento por cron e um sistema de plugins.

> **Status:** fase 1 (fundação). O parser de scripts e a CLI `validate` já
> funcionam; as conexões com equipamentos chegam nas próximas fases. Veja o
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

Binários prontos para Linux, macOS e Windows saem em cada
[GitHub Release](https://github.com/Pedrvisk/pongate/releases).

## Linguagem dos scripts

| Tag | O que faz |
| --- | --- |
| `<ssh>` / `<telnet>` | Envia comandos de CLI. Atributos: `as`, `mode="config"`, `expect`, `timeout`, `on_error` |
| `<netconf>` | Operação NETCONF (`op="get-config"`, `edit-config`, `get`, RPC livre) com o XML no corpo |
| `<snmp>` | `op="get"`, `walk`, `set` com os OIDs no corpo |
| `<vars>` | Variáveis do script, uma por linha: `nome = valor` |
| `<set/>` | Cria variável a partir de outra: `from`, `regex`, `value` |
| `<if cond>` / `<else/>` | Condicional |
| `<for item in>` | Repete o corpo para cada item de uma lista |
| `<log>` | Mensagem no histórico da execução |
| `<rhai>` | Lógica livre na linguagem [Rhai](https://rhai.rs) |
| `<plugin:tag>` | Qualquer outra tag é resolvida pelos plugins instalados |

Atributos comuns a todo bloco: `as`, `device`/`group`, `timeout`,
`on_error="fail|continue|retry(3)"` e `parse="regex|json|xml|textfsm:..."`.
Variáveis disponíveis: `device.*`, `vars.*`, `env.*`, `run.*` e a saída de
cada bloco pelo nome dado em `as`.

## Arquitetura

Workspace com um crate por responsabilidade. Hoje existem:

| Crate | O que faz |
| --- | --- |
| [`pongate-core`](crates/pongate-core) | Tipos de domínio (`Device`, `Credential`, `Output`), `Secret` que nunca aparece em logs, erros e a trait `Transport` |
| [`pongate-script`](crates/pongate-script) | Parser e AST dos scripts `.pg`, com erros de linha e coluna |
| [`pongate`](bins/pongate) | CLI (`validate`; `run`, `inventory` e `server` nas próximas fases) |

Planejados: `pongate-template`, `pongate-engine`, `pongate-inventory`,
`pongate-store`, `pongate-scheduler`, `pongate-api`, os transportes
`pongate-ssh`, `pongate-telnet`, `pongate-netconf`, `pongate-snmp`,
`pongate-drivers`, `pongate-plugin-api`, `pongate-plugin-host` e o daemon
`pongated`. O desenho completo está no [PLAN.md](PLAN.md).

## Roadmap

1. **Fundação**: workspace, core, parser de scripts, CI ✅
2. **SSH CLI** com drivers `generic` e `cisco_ios`; `pongate run` funcionando
3. **Inventário e cofre** de credenciais (SQLite)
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

Requer Rust 1.85+ (conferido no CI). O CI roda em Linux, macOS e Windows,
além da checagem de MSRV e do `cargo audit`.

## Licença

[Apache 2.0](LICENSE).
