# Adapter Datacom (DmOS)

Adapter oficial do pongate para OLTs e switches Datacom com DmOS. Traz o
driver `datacom_dmos` (CLI com `config`/`commit`/`abort`, paginação
`paginate false`, backup por `show running-config`) e a tag `<datacom>`,
que lê as saídas do DmOS em JSON (`op` = `onus`, `onu`, `rssi`,
`alarms`, `table`, `kv`). Não pede rede nem segredos.

Instalação (vem no catálogo do pongate):

```bash
pongate adapter install datacom
```

Receitas em [`examples/`](examples). Documentação completa no
[README do pongate](../../README.md#adapter-datacom-dmos).

## Compilar

```bash
rustup target add wasm32-wasip2
cargo test
cd .. && ./build-catalog.sh   # compila e atualiza bins/pongate/catalog
```

```powershell
rustup target add wasm32-wasip2
cargo test
cargo build --release --target wasm32-wasip2
Copy-Item target\wasm32-wasip2\release\pongate_adapter_datacom.wasm adapter.wasm
# depois copie pongate-adapter.toml, adapter.wasm e drivers\ para ..\..\bins\pongate\catalog\datacom
```

## O que foi validado

Os comandos seguem a CLI do DmOS 12.6 (DM4610). Os testes usam um DmOS
falso; o formato exato das tabelas e das mensagens do `commit` deve ser
conferido num equipamento antes de usar em produção.
