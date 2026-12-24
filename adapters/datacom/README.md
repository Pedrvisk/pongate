# Native Datacom (DmOS) adapter

The `datacom_dmos` driver supports OLTs and switches running DmOS, including
`config`/`commit`/`abort`, `paginate false`, and backups with `show running-config`.
The `<datacom>` tag parses command output into JSON (`onus`, `onu`, `rssi`,
`alarms`, `table`, `kv`). It needs no network access or secrets. Commands run
through Pongate's `<ssh>`, `<telnet>`, or `<netconf>` blocks.

## Install and run

```bash
pongate adapter install datacom
pongate run examples/onus.pg --device olt-centro --var porta=1/1/1
```

Review the native adapter and confirm installation at the interactive prompt.
See the [Datacom guide](../../docs/adapters.md#datacom-adapter-dmos) for inventory
and vault setup, plus [`examples/`](examples) for more recipes.

## Build from source

Run from this directory. The package needs the manifest, native executable,
and `drivers/` directory for the target platform.

```bash
cargo build --locked --release
mkdir -p dist
install -m 755 target/release/pongate-datacom dist/pongate-datacom
cp pongate-adapter.toml dist/
cp -R drivers dist/
pongate adapter install ./dist
```

```powershell
cargo build --locked --release
New-Item -ItemType Directory -Path dist -Force | Out-Null
Copy-Item target/release/pongate-datacom.exe dist/pongate-datacom.exe
Copy-Item pongate-adapter.windows.toml dist/pongate-adapter.toml
Copy-Item drivers dist/ -Recurse -Force
pongate adapter install ./dist
```

## Test

```bash
cargo test --locked
```

The commands follow the DmOS 12.6 CLI (DM4610). Tests use simulated output.
Check the exact table and `commit` message formats on a real device before
using the adapter in production.
