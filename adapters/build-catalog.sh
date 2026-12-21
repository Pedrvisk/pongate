#!/usr/bin/env bash
# Compila os adapters oficiais e copia para o catálogo embutido no binário
# (bins/pongate/catalog). Rode depois de mudar um adapter oficial.
set -euo pipefail
cd "$(dirname "$0")"
for name in datacom; do
  crate="pongate_adapter_${name//-/_}"
  (cd "$name" && cargo build --release --target wasm32-wasip2)
  cp "$name/target/wasm32-wasip2/release/$crate.wasm" "$name/adapter.wasm"
  dest="../bins/pongate/catalog/$name"
  rm -rf "$dest"
  mkdir -p "$dest/drivers"
  cp "$name/pongate-adapter.toml" "$name/adapter.wasm" "$dest/"
  if compgen -G "$name/drivers/*.toml" > /dev/null; then
    cp "$name"/drivers/*.toml "$dest/drivers/"
  fi
  echo "catálogo: $name atualizado"
done
