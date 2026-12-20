# pongate

Automação de equipamentos de rede no estilo Ansible, escrita em Rust.

O pongate conecta em roteadores, switches e outros equipamentos por SSH,
Telnet, NETCONF e SNMP, executa scripts customizados e usa a saída de cada
comando como variável nos passos seguintes.

## Recursos planejados

- Inventário de equipamentos e credenciais cifradas.
- Scripts `.pg` com blocos `<ssh>`, `<telnet>`, `<netconf>` e `<snmp>`.
- Saídas viram variáveis (`as="ver"` → `{{ ver.raw }}`).
- Execução em paralelo em vários equipamentos.
- API REST e agendamento por cron.
- Plugins estilo NetBox (WASM) que adicionam tags, filtros e protocolos.

Veja o [PLAN.md](PLAN.md) para a arquitetura completa e o roadmap.

## Status

Fase 1 (fundação): workspace, `pongate-core` e o parser de scripts. Ainda não
conecta em equipamentos.

```sh
cargo run -p pongate -- validate examples/vlan.pg
cargo run -p pongate -- validate examples/vlan.pg --tree
```

## Estrutura

- `crates/pongate-core`: tipos de domínio, erros, `Secret` e a trait `Transport`.
- `crates/pongate-script`: parser e AST dos scripts `.pg`.
- `bins/pongate`: CLI.
- `examples/`: scripts de exemplo.

## Licença

Apache 2.0. Veja [LICENSE](LICENSE).
