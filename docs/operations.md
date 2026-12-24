# Operations

[README](../README.md) · [Português (Brasil)](operations.pt-BR.md)

## Schedules

A schedule defines **a script**, **target devices** and **when to run**. At each
trigger, pongate resolves the selector against current inventory, then runs the script
on at most N devices at a time. One device can fail without stopping the others.
Each device run appears in [execution history](#execution-history) with source `schedule`.

```bash
# Run daily at 3 a.m. Brasília time on OLTs with a huawei* platform, three at a time
pongate schedule add backup-olts --script scripts/backup.pg \
  --cron "0 3 * * *" --timezone America/Sao_Paulo \
  --kind olt --platform 'huawei*' --max-parallel 3

# List current targets without running the script
pongate schedule run-now backup-olts --dry-run

# Test the schedule by triggering it now
pongate schedule run-now backup-olts

# List schedules or show details for one schedule
pongate schedule list
pongate schedule show backup-olts

# Keep the scheduler running. Press Ctrl+C to stop it.
pongate schedule daemon
```

```powershell
pongate schedule add backup-olts --script scripts\backup.pg `
  --cron "0 3 * * *" --timezone America/Sao_Paulo `
  --kind olt --platform 'huawei*' --max-parallel 3
pongate schedule run-now backup-olts --dry-run
pongate schedule run-now backup-olts

# Round result as object in PowerShell
$r = pongate schedule run-now backup-olts --json | ConvertFrom-Json
$r.devices | Where-Object status -eq 'failed' | Select-Object device, error

# Secret variable (is *** in the history)
$run = @{ script = "snmp-community"; devices = @("olt-centro"); secret_vars = @{ community = $env:NOVA_COMMUNITY }; wait = $true } | ConvertTo-Json
Invoke-RestMethod "$api/runs" -Method Post -Headers $h -ContentType 'application/json' -Body $run

# Wildcard in devices: all devices starting with "olt-"
$run = @{ script = "backup"; devices = @("olt-*"); wait = $true } | ConvertTo-Json
Invoke-RestMethod "$api/runs" -Method Post -Headers $h -ContentType 'application/json' -Body $run

pongate schedule daemon
```

```text
$ pongate schedule run-now backup-olts
rodada 01a29c3e8f10-7d2c11aa de backup-olts: 5 equipamento(s), até 3 por vez
[olt-centro] começou
[olt-norte] começou
[olt-sul] começou
[olt-norte] ok em 4.2s
[olt-leste] começou
[olt-sul] falhou: falha de autenticação em 10.20.0.3:22
[olt-oeste] começou
...
rodada 01a29c3e8f10-7d2c11aa de backup-olts: 4 ok, 1 falha(s) de 5 em 9.8s
```

**What device:** `--kind` (your own type or inherited from the group), `--platform`,
`--group`, `--tag`, `--device` or `--all`. Different criteria add up (`--kind olt --tag
prod` = OLTs with the prod tag), and the same repeated criteria is valid either
(`--platform 'huawei*' --platform 'zte*'`). The `*` works on everyone. Type, group or
device written incorrectly will be rejected at the time of registration. The logic that
changes from one device to another is in the script (`{{ device.kind }}`, `{{
device.platform }}`, `{{ device.vars.* }}`).

**When:** use five cron fields (`minute hour day-of-month month day-of-week`), six
fields with seconds first, or shortcuts such as `@daily` and `@hourly`. Examples:
`"0 3 * * *"` runs daily at 3 a.m., `"*/15 * * * *"` every 15 minutes,
`"0 6 * * MON-FRI"` on weekdays at 6 a.m., and `"0 2 1 * *"` on the first day of each
month at 2 a.m. Without `--timezone`, pongate uses the machine's local time zone.

| Command | Purpose |
| --- | --- |
| `pongate schedule add NOME --script --cron ...` | Create. Also `--var`, `--max-parallel` (1 to 64, pattern 3), `--timeout`, `--connect-timeout`, `--device-timeout` (maximum time for each device, connection and all blocks), `--backup` (saves the configuration of each device in the history before the first block), `--host-key`, `--description`, `--disabled` |
| `pongate schedule edit NOME ...` | Change; informed targets replace previous ones (`--backup true\|false` turns backup on or off) |
| `pongate schedule list` / `show NAME` | Next trigger, last batch (ok/total), next five run times and current target devices |
| `pongate schedule enable\|disable NAME` | Enable or disable a schedule without deleting it |
| `pongate schedule run-now NOME` | Runs instantly (`--dry-run` only lists; `--progress` shows each block; `--json` gives the report) |
| `pongate schedule daemon` | Fires on time; rereads the schedules alone, without restarting (`--known-hosts ARQUIVO` to not use `~/.ssh/known_hosts`) |
| `pongate schedule remove NOME` | Erase |

**Daemon rules:** if the previous batch of a schedule has not yet finished, the next
batch is skipped (with warning), and two schedules never touch the same device at the
same time: the second waits. If the machine was stopped (or the database went offline) and missed
triggers, it runs once when service resumes. Only one scheduler triggers per database: if
there are two (two `pongated` in the same PostgreSQL, or a `pongated` and a `schedule
daemon`), the second one remains in reserve and takes over alone if the active one stops
for more than 90 s. Each device runs on its own task, in true parallel on the various
cores, up to the `--max-parallel`. The script is read again each batch, so editing `.pg`
applies to the next trigger. To leave it live, run [`pongated`](api.md#rest-api-and-pongated) as
a service (it brings the scheduler along with the API) or `pongate schedule daemon`
(just the scheduler), with the same variables `PONGATE_DB` and
`PONGATE_MASTER_KEY_FILE`.

To see everything a batch did:

```bash
pongate history list --trigger schedule
pongate history show last   # shows "origin schedule (backup-olts), round..."
```

## Execution history

Every execution of `pongate run` is recorded in the same inventory database (any of the
four), without having to configure anything. The register enters as `running` before the
first block and is updated at the end, so even an interrupted execution appears. It is
saved:

- **who and where from:** origin `manual` (command line), `schedule` (schedule/cron) or
  `api`, name of the schedule or client, user and machine;
- **what:** script (name, path and exact content at the time), device, name of
  credentials used and input variables;
- **when and how it ended:** start, end, duration, status (`ok`, `failed`, `rolled_back`
  when a [transaction](scripting.md#transactions-and-rollback-transaction) was completely undone, or
  `running`) and the error, if any;
- **each step:** in each block, what was sent (already with the variables applied),
  attributes, raw and structured output (JSON from NETCONF and SNMP), error, failed
  attempts and duration; also the defined variables, the `<log>` and the progress of the
  `<wait>` and `<transaction>`;
- **backup:** the configuration in use before the changes, when requested (`--backup` or
  `<transaction backup="true">`).

Passwords, keys and communities never enter the history: credentials appear only by
name. If the device returns a secret from the vault (to the community on a `show
running-config`, for example), it becomes `***`. For secret values that the script
uses and are not in the vault (an API token, a new community), there are three ways to
hide:

- `pongate run --secret-var token` (the value comes from `PONGATE_SECRET_TOKEN` or is
  asked in the terminal);
- `"secret_vars": {"token": "..."}` in `POST /api/v1/runs`;
- `{{ community | secret }}` in the script itself.

In all three cases, the value goes to the device as it is, and `***` appears in its
place in the history: in the variable, in the commands sent, in the outputs and in
errors. Secrets with less than 3 characters are only hidden by the variable name
(changing `1` for `***` would ruin the entire output).

**Linux / macOS (bash, zsh):**

```bash
# Runs normally; at the end the execution id appears
pongate run examples/cisco_vlan.pg --device sw01 --var vlan=120
# history: execution 01a2944f7c1e-3b9d07aa (ok)

# Latest runs (20 by default)
pongate history list

# Only those who failed sw01 in the last 7 days
pongate history list --device sw01 --status failed --since 7d

# Details of the last execution, with each step and the output of each block
pongate history show
pongate history show 01a2944f7c1e --full

# For another system to read (reports, dashboards, scripts)
pongate history show last --json
pongate history list --since 2026-12-01 --limit 0 --json > execucoes.json

# Deletes executions older than 90 days
pongate history prune --older-than 90d

# Secret value: goes to the device, but appears as *** in the history
export PONGATE_SECRET_COMMUNITY='n0va-c0mmunity'
pongate run snmp.pg --device sw01 --secret-var community
```

**Windows (PowerShell):**

```powershell
pongate run examples\cisco_vlan.pg --device sw01 --var vlan=120

pongate history list --device sw01 --status failed --since 7d
pongate history show last --full

# JSON becomes an object in PowerShell
$run = pongate history show last --json | ConvertFrom-Json
$run.status
$run.steps | Where-Object kind -eq 'block' | Select-Object line, tag, status, duration_ms

pongate history prune --older-than 90d

# Secret value: goes to the device, but appears as *** in the history
$env:PONGATE_SECRET_COMMUNITY = 'n0va-c0mmunity'
pongate run snmp.pg --device sw01 --secret-var community
```

```text
$ pongate history list
ID                 INÍCIO                   STATUS  ORIGEM    EQUIPAMENTO  SCRIPT          DURAÇÃO  BLOCOS OK
01a2944f7c1e-3b9d  2026-12-20 16:40:12 UTC  ok      manual    sw01         cisco_vlan.pg   1.8 s    3/3
01a2943a10b2-77c0  2026-12-20 03:00:00 UTC  falhou  schedule  olt-02       backup.pg       30.2 s   1/2
```

Anyone who triggers pongate from another system (a system cron, a pipeline) can mark the
source, and anyone who doesn't want to record can turn it off:

```bash
pongate run backup.pg --device olt-02 --trigger schedule --trigger-name backup-noturno
pongate run teste.pg --host 10.0.0.9 -u admin --no-history
```

| Command | Purpose |
| --- | --- |
| `pongate history list` | List from newest to oldest. Filters `--device`, `--script` (file name), `--status`, `--trigger`, `--since`, `--until`; `--limit` (20, `0` = all), `--offset`, `--json` |
| `pongate history show [ID]` | An execution with all the steps. Accepts the id, its beginning (just be unique) or `last` (default). `--full` shows the entire outputs and the script; `--json` gives the complete record |
| `pongate history backup [ID]` | Prints the configuration saved in the execution backup (`--index N` when there is more than one) |
| `pongate history prune --older-than QUANDO` | Deletes executions that started before this |

Dates in `--since`, `--until`, and `--older-than` accept backward duration (`30m`,
`24h`, `7d`, `2w`) or UTC date (`2026-12-01`, `2026-12-01T10:00`). Outputs greater than
1 MiB are trimmed in the history, with a warning, and an entire execution is left with a
maximum of 8 MiB: beyond that, the largest outputs are reduced (marked with
`"truncated": true`). Thus, the same execution writes the same in the four databases
(MongoDB does not accept documents larger than 16 MB). If the seat doesn't open, the
`run` warns you and runs anyway, without recording.

The `--device`/`--script` filter differentiates capital letters and accents in all databases
(`R1` and `r1` are different devices). MySQL databases created up to v0.12.0 are
converted alone on the first connection.

## Backup and `pongate rollback`

With `--backup` in `pongate run` (or `backup="true"` in `<transaction>`, `--backup` in
scheduling, `"backup": true` in API), the configuration in use is saved in the history
**before the first block**. It is read by NETCONF (`get-config` from `running`) when the
script uses `<netconf>`, otherwise by SSH or Telnet with the driver command (`show
running-config` from `cisco_ios`). Vault secrets that appear in the configuration become
`***`, like the rest of the history.

`pongate rollback EXECUÇÃO` compares the backup with the current configuration, shows
the difference and, after confirmation, returns the device to the backup. The
restoration becomes a new execution in the history, linked to the original, and saves
the current configuration (you can also undo the rollback).

**Linux / macOS (bash, zsh):**

```bash
# Changes with backup before
pongate run mudanca.pg --device r1 --backup
# history: execution 01a2944f7c1e-3b9d07aa (ok)

# What was saved
pongate history backup 01a2944f7c1e-3b9d

# Just the difference between the backup and the device now
pongate rollback 01a2944f7c1e-3b9d --diff

# Return (question before; --yes for scripts and pipelines)
pongate rollback 01a2944f7c1e-3b9d
pongate rollback 01a2944f7c1e-3b9d --yes

# Transactions canceled in the last 7 days
pongate history list --status rolled_back --since 7d
```

**Windows (PowerShell):**

```powershell
pongate run mudanca.pg --device r1 --backup

pongate history backup 01a2944f7c1e-3b9d | Out-File backup-r1.xml
pongate rollback 01a2944f7c1e-3b9d --diff
pongate rollback 01a2944f7c1e-3b9d --yes

# Daily backup of all OLTs, without changing anything (the script only reads)
pongate schedule add backup-olts --script C:\pongate\show-version.pg --cron "0 2 * * *" --kind olt --backup
```

| `rollback` Option | Purpose |
| --- | --- |
| `--diff` | It only shows what has changed (current `-`, `+` backup), without touching the device |
| `--yes`, `-y` | Apply without asking (required outside of a terminal) |
| `--index N` | Which backup to run, when there is more than one (default 1, the one before everything) |
| `--host-key`, `--known-hosts`, `--timeout`, `--connect-timeout`, `--drivers-dir` | As in `pongate run` |

The device needs to be in the inventory (the credential comes from there). Automatic
restoration uses NETCONF (`edit-config` with `default-operation=replace`, by `candidate`
with commit when the device has it). For backups made via SSH/Telnet, `rollback` shows
the diff and stops: changing the entire configuration via the CLI depends on the
manufacturer and is not automatic yet. A backup that has a masked secret (`***`) or that
is more than 4 MiB is not applied.
