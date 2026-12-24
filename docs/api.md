# REST API and `pongated`

[README](../README.md) · [Português (Brasil)](api.pt-BR.md)

## REST API and `pongated`

`pongated` is pongate as a service: it serves the **REST API** and runs the
**scheduler** in the same process, using the same database, vault and CLI script folder. API
and scheduler divide the lock by device, so an API execution and a cron never affect the
same device at the same time.

### 1. Create a key

Every route (except `/health` and `/openapi.json`) requires a key. The key appears
**only once**, at creation; the database only keeps the hash.

| Scope | He can |
| --- | --- |
| `read` | View inventory, types, credentials (without secrets), scripts, schedules, batches and history |
| `run` | Everything from `read` + run the scripts from the scripts folder and run schedules now. Text script (`source`) and `host_key: accept-any` ask for `admin` (403 with `run`) |
| `admin` | Everything: register and change device, groups, types, credentials, scripts and schedules |

```bash
# Read-only dashboard, expiring in 90 days
pongate apikey create grafana --scope read --expires 90d --description "painel do NOC"
# pgk_Xa8bQ2rt_9hF... <- save now, it won't appear again

pongate apikey create ci --scope run
pongate apikey create ops --scope admin
pongate apikey list            # scope, status, expiration and last use
pongate apikey revoke grafana  # stops working, registration remains
pongate apikey delete grafana
```

```powershell
pongate apikey create grafana --scope read --expires 90d --description "painel do NOC"
$env:PONGATE_API_KEY = pongate apikey create ops --scope admin
pongate apikey list
pongate apikey revoke grafana
```

The key name goes to [history](operations.md#execution-history): every execution triggered by the API
has origin `api` and user = key name.

### 2. Start `pongated`

```bash
# Same variables as in the CLI; listens on 127.0.0.1:8080 by default
export PONGATE_DB=/var/lib/pongate/pongate.db
export PONGATE_MASTER_KEY_FILE=/etc/pongate/master.key
pongated --scripts-dir /var/lib/pongate/scripts
# pongated listening on http://127.0.0.1:8080/api/v1
```

```powershell
$env:PONGATE_DB = "C:\pongate\pongate.db"
$env:PONGATE_MASTER_KEY_FILE = "C:\pongate\master.key"
pongated --scripts-dir C:\pongate\scripts --listen 127.0.0.1:8080
```

| Option | Variable | Standard |
| --- | --- | --- |
| `--listen` | `PONGATE_LISTEN` | `127.0.0.1:8080` (use `0.0.0.0:8080` behind a proxy with TLS) |
| `--db` | `PONGATE_DB` | the same database as the CLI |
| `--master-key-file` | `PONGATE_MASTER_KEY_FILE` | the same file as the CLI (`PONGATE_MASTER_KEY` has priority) |
| `--scripts-dir` | `PONGATE_SCRIPTS_DIR` | `scripts` in pongate data folder |
| `--no-scheduler` |  | scheduler on |
| `--drivers-dir` |  | built-in drivers |
| `--known-hosts` | `PONGATE_KNOWN_HOSTS` | the service user's `~/.ssh/known_hosts` |

The `pongated` checks the master key when going up (wrong key doesn't go up). When
pressing Ctrl+C or SIGTERM (what `systemctl stop`, `docker stop` and `kill` send), it
stops accepting requests and waits to finish the batches in progress, those from the
scheduler and those triggered by the API. If the process dies without this chance (power
outage, `kill -9`), the API executions that were left open are closed as stopped when it
comes up again. To leave it online, run it as a service. Systemd unit example:

```ini
# /etc/systemd/system/pongated.service
[Unit]
Description=pongate (API REST + agendador)
After=network-online.target

[Service]
Environment=PONGATE_DB=/var/lib/pongate/pongate.db
Environment=PONGATE_MASTER_KEY_FILE=/etc/pongate/master.key
ExecStart=/usr/local/bin/pongated --scripts-dir /var/lib/pongate/scripts
Restart=on-failure
# Time for in-progress rounds to finish before systemd forces
TimeoutStopSec=15min
User=pongate

[Install]
WantedBy=multi-user.target
```

On Windows, use NSSM (`nssm install pongated C:\pongate\pongated.exe`) with the same
variables. Running the `pongated` and `pongate schedule daemon` in the same database does
not trigger anything twice: only one scheduler is active (the other is in reserve). To
separate for good, go up `pongated --no-scheduler`.

### 3. Use

The key goes to `Authorization: Bearer pgk_...` (or `X-API-Key: pgk_...`). Everything is
JSON; errors come as `{"error": "..."}` with the right HTTP status (400 invalid request,
401 no key, 403 insufficient scope, 404 does not exist, 409 already exists or in use).

```bash
API=http://127.0.0.1:8080/api/v1
KEY=pgk_...   # admin key
H="Authorization: Bearer $KEY"

# Credential (password goes in and never goes out), group and device
curl -s -X POST $API/credentials -H "$H" -H 'Content-Type: application/json' \
  -d '{"name":"noc","type":"password","username":"admin","password":"s3nha","enable":"en4ble"}'
curl -s -X POST $API/groups -H "$H" -H 'Content-Type: application/json' \
  -d '{"name":"olts","kind":"olt","credential":"noc"}'
curl -s -X POST $API/devices -H "$H" -H 'Content-Type: application/json' \
  -d '{"name":"olt-centro","host":"10.20.0.1","platform":"huawei_smartax","groups":["olts"]}'

# Filtered device (effective type, group, tag, platform; accept *)
curl -s "$API/devices?kind=olt&platform=huawei*" -H "$H"

# Writes a script to pongated folder (it is validated first)
curl -s -X PUT $API/scripts/backup -H "$H" -H 'Content-Type: application/json' \
  -d '{"source":"<ssh as=\"cfg\">display current-configuration</ssh>\n"}'

# Runs on all OLTs, 3 at a time, waiting for the end
curl -s -X POST $API/runs -H "$H" -H 'Content-Type: application/json' \
  -d '{"script":"backup","targets":{"kinds":["olt"]},"max_parallel":3,"wait":true}'

# All devices whose name starts with "olt-" (wildcard in devices)
curl -s -X POST $API/runs -H "$H" -H 'Content-Type: application/json' \
  -d '{"script":"backup","devices":["olt-*"],"wait":true}'

# Secret variable: arrives in the script, but remains in the history
curl -s -X POST $API/runs -H "$H" -H 'Content-Type: application/json' \
  -d '{"script":"snmp-community","devices":["olt-centro"],"secret_vars":{"community":"n0va-c0mmunity"},"wait":true}'

# Without "wait": responds 202 immediately; follow the round
curl -s -X POST $API/runs -H "$H" -H 'Content-Type: application/json' \
  -d '{"script":"backup","devices":["olt-centro"]}'
curl -s $API/runs/01a29c3e8f10-7d2c11aa -H "$H"

# Scheduling: every day at 3am at Huawei OLTs
curl -s -X POST $API/schedules -H "$H" -H 'Content-Type: application/json' \
  -d '{"name":"backup-olts","script":"backup.pg","cron":"0 3 * * *","timezone":"America/Sao_Paulo","targets":{"kinds":["olt"],"platforms":["huawei*"]},"max_parallel":3}'
curl -s -X POST "$API/schedules/backup-olts/run?wait=true" -H "$H"

# History: failures from the last 24 hours triggered by the API
curl -s "$API/history?trigger=api&status=failed&since=24h" -H "$H"
curl -s $API/history/01a2944f -H "$H"   # id or beginning of id
```

```powershell
$api = "http://127.0.0.1:8080/api/v1"
$h = @{ Authorization = "Bearer $env:PONGATE_API_KEY" }

Invoke-RestMethod "$api/credentials" -Method Post -Headers $h -ContentType 'application/json' `
  -Body (@{ name = "noc"; type = "password"; username = "admin"; password = "s3nha"; enable = "en4ble" } | ConvertTo-Json)
Invoke-RestMethod "$api/devices" -Method Post -Headers $h -ContentType 'application/json' `
  -Body (@{ name = "olt-centro"; host = "10.20.0.1"; platform = "huawei_smartax"; kind = "olt"; credential = "noc" } | ConvertTo-Json)

Invoke-RestMethod "$api/devices?kind=olt" -Headers $h | Format-Table name, host, platform, effective_kind

Invoke-RestMethod "$api/scripts/backup" -Method Put -Headers $h -ContentType 'application/json' `
  -Body (@{ source = (Get-Content .\scripts\backup.pg -Raw) } | ConvertTo-Json)

$run = @{ script = "backup"; targets = @{ kinds = @("olt") }; max_parallel = 3; wait = $true } | ConvertTo-Json
$r = Invoke-RestMethod "$api/runs" -Method Post -Headers $h -ContentType 'application/json' -Body $run
$r.devices | Where-Object status -eq 'failed' | Select-Object device, error

(Invoke-RestMethod "$api/history?trigger=api&since=24h" -Headers $h).items |
  Format-Table started_at, device, script, status, user
```

| Route | Methods | Scope |
| --- | --- | --- |
| `/health`, `/openapi.json` | GET | keyless |
| `/me` | GET | read |
| `/devices`, `/groups`, `/kinds`, `/credentials` | GET, POST | read/admin |
| `/devices/{nome}`, `/groups/{nome}`, `/kinds/{nome}`, `/credentials/{nome}` | GET, PUT, DELETE | read/admin |
| `/scripts`, `/scripts/{nome}` | GET, PUT, DELETE | read/admin |
| `/scripts/validate` | POST | read |
| `/runs` | GET, POST | read/run |
| `/runs/{rodada}` | GET | read |
| `/schedules`, `/schedules/{nome}` | GET, POST, PUT, DELETE | read/admin |
| `/schedules/{nome}/run` | POST (`?wait=true`) | run |
| `/history`, `/history/{id}` | GET (`device`, `script`, `status`, `trigger`, `since`, `until`, `limit`, `offset`) | read |

**Details:**

- `PUT /devices/{nome}` (and groups, types, credentials, schedules) creates or replaces;
  the name comes from the URL. `POST` refuses repeated name.
- `GET /devices/{nome}` brings the registration, the effective device (with what he
  inherited from the groups) and what credentials are valid, per protocol.
- `POST /runs` accepts `script` (name in the scripts folder) or `source` (the script
  text), and `devices` and/or `targets` (the same selector as schedules: `kinds`,
  `platforms`, `groups`, `tags`, `devices`). Also `vars`, `secret_vars` (go to the
  script as `vars`, but appear as `***` in the history), `max_parallel` (default 3),
  `timeout`, `connect_timeout`, `device_timeout` (maximum time for each device),
  `backup` (saves the configuration of each device in the history before the first
  block), `host_key` and `wait`. Each device returns with status `ok`, `failed` or
  `rolled_back` (transaction aborted). With scope `run`, only `script` (a file in the
  folder, which the admin reviewed) and without `host_key: accept-any`; `source` and
  `accept-any` order `admin`. In `devices`, name with `*` is wildcard (`["*"]` = all,
  `["olt-*"]`); exact name must exist. The last 200 batches of the API are in `/runs`;
  history holds everything.
- The batch always goes to the end, even with `wait: true` and the client giving up in
  the middle (curl timeout, proxy, Ctrl+C): the result stays in `/runs` and in the
  history.
- Schedules via the API only use scripts from the scripts folder.
- The full specification (OpenAPI 3.1) is in `GET /api/v1/openapi.json`; You can open it
  in Swagger UI, Postman or Insomnia.
