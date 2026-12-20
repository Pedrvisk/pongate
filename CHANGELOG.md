# Changelog

Todas as mudanças relevantes do pongate. As versões valem para todos os
crates do workspace.

## [Unreleased]

## [0.2.0] - 2026-12-20

### Adicionado

- `pongate-drivers`: drivers de fabricante em TOML (`generic` e
  `cisco_ios` embutidos, mais os do usuário via `--drivers-dir`) com regex de
  prompt, paginação, enable, modo de configuração e padrões de erro.
- `CliSession`: diálogo com CLI interativa sobre qualquer fluxo de bytes.
  Detecta o fim do comando pelo prompt, responde `--More--` sozinha, remove
  o eco, trata `\r`/backspace/ANSI, acompanha troca de hostname e
  transforma `% Invalid input` e afins em erro do bloco.
- `pongate-ssh`: transporte SSH com PTY sobre `russh`. Login por senha,
  `keyboard-interactive` e chave privada; senha de enable; verificação da
  chave do host (`accept-new`, `strict`, fingerprint fixo ou `accept-any`).
  Atributos `mode="config"`, `timeout` e `expect` no `<ssh>`.
- `pongate-template`: interpolação `{{ var }}` com filtros Jinja; variável
  indefinida é erro.
- `pongate-engine`: executa `<vars>`, `<ssh>`, `<set/>` e `<log>` em um
  equipamento, com a saída de cada bloco em `as="x"` (`x.raw`, `x.lines`,
  `x.status`, `x.duration_ms`), `on_error="fail|continue|retry(N)"` e
  eventos ao vivo. Recursos ainda não suportados são recusados antes de
  conectar.
- CLI `pongate run script.pg --host ... --platform cisco_ios` (saída legível
  ou `--json`) e `pongate drivers`.
- `pongate-testkit` (não publicado): Cisco IOS falso e servidor SSH local
  para testar tudo sem equipamento.
- Exemplo `examples/cisco_vlan.pg`.

### Alterado

- `Device` ganhou `ports` (porta por protocolo) e a trait `Transport`
  ganhou `default_port()`.
- MSRV agora é Rust 1.89 (exigido pelo `russh`).

## [0.1.0] - 2026-12-20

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
