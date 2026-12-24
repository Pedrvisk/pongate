# API REST e `pongated`

[README](../README.pt-BR.md) · [English](api.md)

## API REST e `pongated`

O `pongated` é o pongate como serviço: serve a **API REST** e roda o
**agendador** no mesmo processo, usando o mesmo banco, cofre e pasta de
scripts da CLI. API e agendador dividem a trava por equipamento, então uma
execução pela API e um cron nunca mexem no mesmo equipamento ao mesmo tempo.

### 1. Criar uma chave

Toda rota (menos `/health` e `/openapi.json`) pede uma chave. A chave
aparece **uma vez só**, na criação; o banco guarda apenas o hash.

| Escopo | Pode |
| --- | --- |
| `read` | Consultar inventário, tipos, credenciais (sem segredos), scripts, agendamentos, rodadas e histórico |
| `run` | Tudo do `read` + executar os scripts da pasta de scripts e rodar agendamentos agora. Script em texto (`source`) e `host_key: accept-any` pedem `admin` (403 com `run`) |
| `admin` | Tudo: cadastrar e alterar equipamentos, grupos, tipos, credenciais, scripts e agendamentos |

```bash
# Painel só de leitura, vencendo em 90 dias
pongate apikey create grafana --scope read --expires 90d --description "painel do NOC"
# pgk_Xa8bQ2rt_9hF...   <- guarde agora, não aparece de novo

pongate apikey create ci --scope run
pongate apikey create ops --scope admin
pongate apikey list            # escopo, situação, vencimento e último uso
pongate apikey revoke grafana  # para de funcionar, registro fica
pongate apikey delete grafana
```

```powershell
pongate apikey create grafana --scope read --expires 90d --description "painel do NOC"
$env:PONGATE_API_KEY = pongate apikey create ops --scope admin
pongate apikey list
pongate apikey revoke grafana
```

O nome da chave vai para o [histórico](operations.pt-BR.md#histórico-de-execuções): toda
execução disparada pela API fica com origem `api` e usuário = nome da chave.

### 2. Subir o `pongated`

```bash
# Mesmas variáveis da CLI; escuta em 127.0.0.1:8080 por padrão
export PONGATE_DB=/var/lib/pongate/pongate.db
export PONGATE_MASTER_KEY_FILE=/etc/pongate/master.key
pongated --scripts-dir /var/lib/pongate/scripts
# pongated escutando em http://127.0.0.1:8080/api/v1
```

```powershell
$env:PONGATE_DB = "C:\pongate\pongate.db"
$env:PONGATE_MASTER_KEY_FILE = "C:\pongate\master.key"
pongated --scripts-dir C:\pongate\scripts --listen 127.0.0.1:8080
```

| Opção | Variável | Padrão |
| --- | --- | --- |
| `--listen` | `PONGATE_LISTEN` | `127.0.0.1:8080` (use `0.0.0.0:8080` atrás de um proxy com TLS) |
| `--db` | `PONGATE_DB` | o mesmo banco da CLI |
| `--master-key-file` | `PONGATE_MASTER_KEY_FILE` | o mesmo arquivo da CLI (`PONGATE_MASTER_KEY` tem prioridade) |
| `--scripts-dir` | `PONGATE_SCRIPTS_DIR` | `scripts` na pasta de dados do pongate |
| `--no-scheduler` | | agendador ligado |
| `--drivers-dir` | | drivers embutidos |
| `--known-hosts` | `PONGATE_KNOWN_HOSTS` | o `~/.ssh/known_hosts` do usuário do serviço |

O `pongated` confere a chave mestra ao subir (chave errada não sobe). No
Ctrl+C ou no SIGTERM (o que `systemctl stop`, `docker stop` e `kill`
mandam), ele para de aceitar pedidos e espera terminar as rodadas em
andamento, as do agendador e as disparadas pela API. Se o processo
morrer sem essa chance (queda de energia, `kill -9`), as execuções da
API que ficaram abertas são fechadas como interrompidas quando ele sobe
de novo. Para deixar no ar, rode como serviço. Exemplo de unidade
systemd:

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
# Tempo para as rodadas em andamento terminarem antes do systemd forçar
TimeoutStopSec=15min
User=pongate

[Install]
WantedBy=multi-user.target
```

No Windows, use o NSSM (`nssm install pongated C:\pongate\pongated.exe`)
com as mesmas variáveis. Rodar o `pongated` e o `pongate schedule daemon`
no mesmo banco não dispara nada duas vezes: só um agendador fica ativo
(o outro fica de reserva). Para separar de vez, suba o
`pongated --no-scheduler`.

### 3. Usar

A chave vai em `Authorization: Bearer pgk_...` (ou `X-API-Key: pgk_...`).
Tudo é JSON; erros vêm como `{"error": "..."}` com o status HTTP certo
(400 pedido inválido, 401 sem chave, 403 escopo insuficiente, 404 não
existe, 409 já existe ou em uso).

```bash
API=http://127.0.0.1:8080/api/v1
KEY=pgk_...   # chave admin
H="Authorization: Bearer $KEY"

# Credencial (a senha entra e nunca sai), grupo e equipamento
curl -s -X POST $API/credentials -H "$H" -H 'Content-Type: application/json' \
  -d '{"name":"noc","type":"password","username":"admin","password":"s3nha","enable":"en4ble"}'
curl -s -X POST $API/groups -H "$H" -H 'Content-Type: application/json' \
  -d '{"name":"olts","kind":"olt","credential":"noc"}'
curl -s -X POST $API/devices -H "$H" -H 'Content-Type: application/json' \
  -d '{"name":"olt-centro","host":"10.20.0.1","platform":"huawei_smartax","groups":["olts"]}'

# Equipamentos filtrados (tipo efetivo, grupo, tag, plataforma; aceitam *)
curl -s "$API/devices?kind=olt&platform=huawei*" -H "$H"

# Grava um script na pasta do pongated (é validado antes)
curl -s -X PUT $API/scripts/backup -H "$H" -H 'Content-Type: application/json' \
  -d '{"source":"<ssh as=\"cfg\">display current-configuration</ssh>\n"}'

# Executa em todas as OLTs, 3 por vez, esperando o fim
curl -s -X POST $API/runs -H "$H" -H 'Content-Type: application/json' \
  -d '{"script":"backup","targets":{"kinds":["olt"]},"max_parallel":3,"wait":true}'

# Todos os equipamentos cujo nome começa com "olt-" (curinga em devices)
curl -s -X POST $API/runs -H "$H" -H 'Content-Type: application/json' \
  -d '{"script":"backup","devices":["olt-*"],"wait":true}'

# Variável secreta: chega ao script, mas fica *** no histórico
curl -s -X POST $API/runs -H "$H" -H 'Content-Type: application/json' \
  -d '{"script":"snmp-community","devices":["olt-centro"],"secret_vars":{"community":"n0va-c0mmunity"},"wait":true}'

# Sem "wait": responde 202 na hora; acompanhe pela rodada
curl -s -X POST $API/runs -H "$H" -H 'Content-Type: application/json' \
  -d '{"script":"backup","devices":["olt-centro"]}'
curl -s $API/runs/01a29c3e8f10-7d2c11aa -H "$H"

# Agendamento: todo dia às 3h nas OLTs Huawei
curl -s -X POST $API/schedules -H "$H" -H 'Content-Type: application/json' \
  -d '{"name":"backup-olts","script":"backup.pg","cron":"0 3 * * *","timezone":"America/Sao_Paulo","targets":{"kinds":["olt"],"platforms":["huawei*"]},"max_parallel":3}'
curl -s -X POST "$API/schedules/backup-olts/run?wait=true" -H "$H"

# Histórico: falhas das últimas 24 h disparadas pela API
curl -s "$API/history?trigger=api&status=failed&since=24h" -H "$H"
curl -s $API/history/01a2944f -H "$H"   # id ou começo do id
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

| Rota | Métodos | Escopo |
| --- | --- | --- |
| `/health`, `/openapi.json` | GET | sem chave |
| `/me` | GET | read |
| `/devices`, `/groups`, `/kinds`, `/credentials` | GET, POST | read / admin |
| `/devices/{nome}`, `/groups/{nome}`, `/kinds/{nome}`, `/credentials/{nome}` | GET, PUT, DELETE | read / admin |
| `/scripts`, `/scripts/{nome}` | GET, PUT, DELETE | read / admin |
| `/scripts/validate` | POST | read |
| `/runs` | GET, POST | read / run |
| `/runs/{rodada}` | GET | read |
| `/schedules`, `/schedules/{nome}` | GET, POST, PUT, DELETE | read / admin |
| `/schedules/{nome}/run` | POST (`?wait=true`) | run |
| `/history`, `/history/{id}` | GET (`device`, `script`, `status`, `trigger`, `since`, `until`, `limit`, `offset`) | read |

**Detalhes:**

- `PUT /devices/{nome}` (e grupos, tipos, credenciais, agendamentos) cria
  ou substitui; o nome vem da URL. `POST` recusa nome repetido.
- `GET /devices/{nome}` traz o cadastro, o equipamento efetivo (com o que
  herdou dos grupos) e quais credenciais vale, por protocolo.
- `POST /runs` aceita `script` (nome na pasta de scripts) ou `source` (o
  texto do script), e `devices` e/ou `targets` (o mesmo seletor dos
  agendamentos: `kinds`, `platforms`, `groups`, `tags`, `devices`). Também
  `vars`, `secret_vars` (vão para o script como `vars`, mas aparecem como
  `***` no histórico), `max_parallel` (padrão 3), `timeout`,
  `connect_timeout`, `device_timeout` (tempo máximo de cada equipamento),
  `backup` (guarda a configuração de cada equipamento no histórico antes do
  primeiro bloco), `host_key` e `wait`. Cada equipamento volta com status
  `ok`, `failed` ou `rolled_back` (transação desfeita). Com escopo `run`, só `script` (um arquivo da pasta,
  que o admin revisou) e sem `host_key: accept-any`; `source` e
  `accept-any` pedem `admin`. Em `devices`, nome com `*` é curinga
  (`["*"]` = todos, `["olt-*"]`); nome exato tem que existir. As últimas
  200 rodadas da API ficam em `/runs`; o histórico guarda tudo.
- A rodada sempre vai até o fim, mesmo com `wait: true` e o cliente
  desistindo no meio (timeout do curl, proxy, Ctrl+C): o resultado fica
  em `/runs` e no histórico.
- Agendamentos pela API usam só scripts da pasta de scripts.
- A especificação completa (OpenAPI 3.1) está em
  `GET /api/v1/openapi.json`; dá para abrir no Swagger UI, Postman ou
  Insomnia.
