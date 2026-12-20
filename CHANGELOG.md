# Changelog

Todas as mudanças relevantes do pongate. As versões valem para todos os
crates do workspace.

## [Unreleased]

### Adicionado

- Workspace Cargo com `crates/` e `bins/`, lints compartilhados
  (`unsafe_code` proibido, `unwrap`/`expect` só em testes).
- `pongate-core`: `Device`, `Credential` (senha, chave SSH, SNMP v2c e v3),
  `Secret` que nunca aparece em logs, `Output`, `Error` e a trait `Transport`.
- `pongate-script`: parser dos scripts `.pg` com blocos de conteúdo cru,
  `<vars>`, `<set>`, `<if>`/`<else/>`, `<for>`, `<log>`, `<rhai>`, tags de
  plugin (`<zabbix:ack/>`) e erros com linha e coluna.
- CLI `pongate validate` para checar scripts.
- CI em Linux, macOS e Windows, MSRV, auditoria de dependências e
  workflows de release com binários para 5 plataformas.
