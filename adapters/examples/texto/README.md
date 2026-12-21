# Adapter de exemplo: `texto`

Adapter mínimo do pongate em Rust, usado também nos testes. Traz as tags
`<texto>` e `<eco>` e o driver `texto_cli`.

| `op` de `<texto>` | O que faz |
| --- | --- |
| `upper` (padrão) | Corpo em maiúsculas |
| `count` | Linhas e palavras; `structured` = `{"lines": N, "words": N}` |
| `prefix` | Põe a configuração `prefixo` antes de cada linha |
| `device` | Nome do equipamento, lido das variáveis |
| `secret` | Tamanho do segredo `texto_token` (nunca o valor) |
| `http` | GET na URL do atributo `url` (só destinos liberados) |
| `fail` | Erro de equipamento com o corpo como mensagem |
| `loop`, `panic`, `memory` | Testam o prazo, o isolamento e o limite de memória |

`<eco>` devolve o corpo como chegou.

## Compilar e instalar

```bash
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
cp target/wasm32-wasip2/release/pongate_adapter_texto.wasm adapter.wasm
pongate adapter install . --yes
```

```powershell
rustup target add wasm32-wasip2
cargo build --release --target wasm32-wasip2
Copy-Item target\wasm32-wasip2\release\pongate_adapter_texto.wasm adapter.wasm
pongate adapter install . --yes
```

O `adapter.wasm` já compilado fica no repositório para os testes do
pongate não precisarem do alvo `wasm32-wasip2`. Depois de mudar o
`src/lib.rs`, compile e copie de novo.
