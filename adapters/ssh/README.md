# SSH adapter

Optional native worker for `<ssh>` blocks. It uses the inventory device's host,
SSH port (default 22), platform and selected username/password credential.

To supply a login in the script instead, set both attributes. Do not commit a
real password. Changing the login starts a new session.

```xml
<ssh user="operator" password="CHANGE-ME">
  show version
</ssh>
```

The worker does not support private keys, enable passwords or transactions.
Disable it to use the built-in transport for those operations.

## Install from source

From `adapters/ssh`, use Rust 1.94 or later. On Linux or macOS:

```sh
cargo build --locked --release
mkdir -p dist
install -m 755 target/release/pongate-ssh dist/pongate-ssh
cp pongate-adapter.toml dist/
```

On Windows (PowerShell):

```powershell
cargo build --locked --release
New-Item -ItemType Directory -Force dist | Out-Null
Copy-Item target/release/pongate-ssh.exe dist/
Copy-Item pongate-adapter.windows.toml dist/pongate-adapter.toml
```

The manifest grants no network access by default. In `dist/pongate-adapter.toml`,
set `net = ["router.example.com:22"]` under `[permissions]` to match your device.
Then install and run the example, replacing `router-01` with its inventory name:

```text
pongate adapter install ./dist
pongate run examples/show-version.pg --device router-01
```

Use `strict` for preverified host keys (`pongate adapter config ssh host_key_policy=strict`).
The default `accept-new` trusts the first key and rejects changes. `accept-any`
disables verification. Connection and command timeouts default to 15 and 30 seconds.
