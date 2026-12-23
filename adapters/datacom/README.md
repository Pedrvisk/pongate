# Datacom (DmOS) adapter

Official pongate adapter for Datacom OLTs and switches running DmOS. It
provides the `datacom_dmos` driver (CLI with `config`/`commit`/`abort`,
pagination disabled with `paginate false`, and backups via `show running-config`)
and the `<datacom>` tag, which parses DmOS output into JSON (`op` = `onus`,
`onu`, `rssi`, `alarms`, `table`, `kv`). It requires neither network access
nor secrets.

Installation (included in the pongate catalog):

```bash
pongate adapter install datacom
```

See [`examples/`](examples) for recipes and the
[pongate README](../../README.md#adapter-datacom-dmos) for full documentation.

## Build

```bash
rustup target add wasm32-wasip2
cargo test
cd .. && ./build-catalog.sh   # builds and updates bins/pongate/catalog
```

```powershell
rustup target add wasm32-wasip2
cargo test
cargo build --release --target wasm32-wasip2
Copy-Item target\wasm32-wasip2\release\pongate_adapter_datacom.wasm adapter.wasm
# then copy pongate-adapter.toml, adapter.wasm, and drivers\ to ..\..\bins\pongate\catalog\datacom
```

## What was tested

The commands follow the DmOS 12.6 CLI (DM4610). Tests use a simulated
DmOS device. Check the exact table and `commit` message formats on a real
device before using the adapter in production.
