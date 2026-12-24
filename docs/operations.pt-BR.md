# Operação

[README](../README.pt-BR.md) · [English](operations.md)

## Agendamentos

Um agendamento junta **um script**, **quais equipamentos** e **quando**.
A cada disparo o pongate procura no inventário os equipamentos que casam
(um equipamento cadastrado depois entra sozinho) e roda o script neles,
**no máximo N ao mesmo tempo**: quando um termina, o próximo entra. Se um
falhar, os outros seguem. Cada equipamento vira uma execução no
[histórico](#histórico-de-execuções) com origem `schedule`.

```bash
# Todo dia às 3h (horário de Brasília), em todas as OLTs de plataforma
# huawei*, 3 por vez
pongate schedule add backup-olts --script scripts/backup.pg \
  --cron "0 3 * * *" --timezone America/Sao_Paulo \
  --kind olt --platform 'huawei*' --max-parallel 3

# Quem entraria agora, sem rodar nada
pongate schedule run-now backup-olts --dry-run

# Roda agora, igual ao disparo do horário (bom para testar)
pongate schedule run-now backup-olts

# Lista com o próximo disparo e a última rodada; detalhes de um
pongate schedule list
pongate schedule show backup-olts

# Deixa rodando: dispara cada agendamento no horário (Ctrl+C para)
pongate schedule daemon
```

```powershell
pongate schedule add backup-olts --script scripts\backup.pg `
  --cron "0 3 * * *" --timezone America/Sao_Paulo `
  --kind olt --platform 'huawei*' --max-parallel 3
pongate schedule run-now backup-olts --dry-run
pongate schedule run-now backup-olts

# Resultado da rodada como objeto no PowerShell
$r = pongate schedule run-now backup-olts --json | ConvertFrom-Json
$r.devices | Where-Object status -eq 'failed' | Select-Object device, error

# Variável secreta (fica *** no histórico)
$run = @{ script = "snmp-community"; devices = @("olt-centro"); secret_vars = @{ community = $env:NOVA_COMMUNITY }; wait = $true } | ConvertTo-Json
Invoke-RestMethod "$api/runs" -Method Post -Headers $h -ContentType 'application/json' -Body $run

# Curinga em devices: todos os que começam com "olt-"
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

**Quais equipamentos:** `--kind` (o tipo próprio ou o herdado do grupo),
`--platform`, `--group`, `--tag`, `--device` ou `--all`. Critérios
diferentes se somam (`--kind olt --tag prod` = OLTs com a tag prod), e o
mesmo critério repetido vale qualquer um (`--platform 'huawei*' --platform
'zte*'`). O `*` funciona em todos. Tipo, grupo ou equipamento escrito
errado é recusado na hora do cadastro. A lógica que muda de um equipamento
para outro fica no script (`{{ device.kind }}`, `{{ device.platform }}`,
`{{ device.vars.* }}`).

**Quando:** cron de 5 campos (`minuto hora dia mês dia-da-semana`) ou de 6
com o segundo na frente, e atalhos como `@daily` e `@hourly`. Exemplos:
`"0 3 * * *"` todo dia às 3h, `"*/15 * * * *"` a cada 15 minutos,
`"0 6 * * MON-FRI"` dias úteis às 6h, `"0 2 1 * *"` todo dia 1º às 2h. Sem
`--timezone`, vale o fuso da máquina.

| Comando | Para quê |
| --- | --- |
| `pongate schedule add NOME --script --cron ...` | Cria. Também `--var`, `--max-parallel` (1 a 64, padrão 3), `--timeout`, `--connect-timeout`, `--device-timeout` (tempo máximo de cada equipamento, conexão e todos os blocos), `--backup` (guarda a configuração de cada equipamento no histórico antes do primeiro bloco), `--host-key`, `--description`, `--disabled` |
| `pongate schedule edit NOME ...` | Altera; alvos informados substituem os anteriores (`--backup true\|false` liga ou desliga o backup) |
| `pongate schedule list` / `show NOME` | Próximo disparo, última rodada (ok/total), próximos 5 horários e os equipamentos que entrariam agora |
| `pongate schedule enable\|disable NOME` | Liga ou desliga sem apagar |
| `pongate schedule run-now NOME` | Roda na hora (`--dry-run` só lista; `--progress` mostra cada bloco; `--json` dá o relatório) |
| `pongate schedule daemon` | Dispara no horário; relê os agendamentos sozinho, sem reiniciar (`--known-hosts ARQUIVO` para não usar o `~/.ssh/known_hosts`) |
| `pongate schedule remove NOME` | Apaga |

**Regras do daemon:** se a rodada anterior de um agendamento ainda não
terminou, o disparo seguinte é pulado (com aviso), e dois agendamentos
nunca mexem no mesmo equipamento ao mesmo tempo: o segundo espera. Se a
máquina ficou parada (ou o banco caiu) e perdeu disparos, roda uma vez só
ao voltar. Só um agendador dispara por banco: se houver dois (dois
`pongated` no mesmo PostgreSQL, ou um `pongated` e um `schedule daemon`),
o segundo fica de reserva e assume sozinho se o ativo parar por mais de
90 s. Cada equipamento roda numa tarefa própria, em paralelo de verdade
nos vários núcleos, até o `--max-parallel`. O script é lido de novo a cada rodada, então editar o `.pg` vale para o
próximo disparo. Para deixar no ar, rode o [`pongated`](api.pt-BR.md#api-rest-e-pongated)
como serviço (ele traz o agendador junto com a API) ou o
`pongate schedule daemon` (só o agendador), com as mesmas variáveis
`PONGATE_DB` e `PONGATE_MASTER_KEY_FILE`.

Para ver tudo o que uma rodada fez:

```bash
pongate history list --trigger schedule
pongate history show last   # mostra "origem schedule (backup-olts), rodada ..."
```

## Histórico de execuções

Toda execução do `pongate run` fica gravada no mesmo banco do inventário
(qualquer um dos quatro), sem precisar configurar nada. O registro entra
como `running` antes do primeiro bloco e é atualizado no fim, então até uma
execução interrompida aparece. Fica guardado:

- **quem e de onde:** origem `manual` (linha de comando), `schedule`
  (agendamento/cron) ou `api`, nome do agendamento ou cliente, usuário e
  máquina;
- **o quê:** script (nome, caminho e o conteúdo exato na hora), equipamento,
  nome das credenciais usadas e variáveis de entrada;
- **quando e como terminou:** início, fim, duração, status (`ok`, `failed`,
  `rolled_back` quando uma [transação](scripting.pt-BR.md#transações-e-rollback-transaction)
  foi desfeita por completo, ou `running`) e o erro, se houve;
- **cada passo:** em cada bloco, o que foi enviado (já com as variáveis
  aplicadas), atributos, saída bruta e estruturada (JSON do NETCONF e do
  SNMP), erro, tentativas que falharam e duração; também as variáveis
  definidas, os `<log>` e o andamento dos `<wait>` e das `<transaction>`;
- **backup:** a configuração em uso antes das mudanças, quando pedida
  (`--backup` ou `<transaction backup="true">`).

Senhas, chaves e comunidades nunca entram no histórico: as credenciais
aparecem só pelo nome. Se o equipamento devolver um segredo do cofre (a
community num `show running-config`, por exemplo), ele vira `***`. Para
valores secretos que o script usa e não estão no cofre (um token de
API, uma community nova), há três jeitos de esconder:

- `pongate run --secret-var token` (o valor vem de `PONGATE_SECRET_TOKEN`
  ou é perguntado no terminal);
- `"secret_vars": {"token": "..."}` no `POST /api/v1/runs`;
- `{{ community | secret }}` no próprio script.

Nos três casos o valor vai para o equipamento como está, e no histórico
aparece `***` no lugar dele: na variável, nos comandos enviados, nas
saídas e nos erros. Segredos com menos de 3 caracteres só são escondidos
pelo nome da variável (trocar `1` por `***` estragaria toda a saída).

**Linux / macOS (bash, zsh):**

```bash
# Roda normalmente; no fim aparece o id da execução
pongate run examples/cisco_vlan.pg --device sw01 --var vlan=120
# histórico: execução 01a2944f7c1e-3b9d07aa (ok)

# Últimas execuções (20 por padrão)
pongate history list

# Só as que falharam no sw01 nos últimos 7 dias
pongate history list --device sw01 --status failed --since 7d

# Detalhes da última execução, com cada passo e a saída de cada bloco
pongate history show
pongate history show 01a2944f7c1e --full

# Para outro sistema ler (relatórios, painéis, scripts)
pongate history show last --json
pongate history list --since 2026-12-01 --limit 0 --json > execucoes.json

# Apaga execuções com mais de 90 dias
pongate history prune --older-than 90d

# Valor secreto: vai para o equipamento, mas aparece como *** no histórico
export PONGATE_SECRET_COMMUNITY='n0va-c0mmunity'
pongate run snmp.pg --device sw01 --secret-var community
```

**Windows (PowerShell):**

```powershell
pongate run examples\cisco_vlan.pg --device sw01 --var vlan=120

pongate history list --device sw01 --status failed --since 7d
pongate history show last --full

# O JSON vira objeto no PowerShell
$run = pongate history show last --json | ConvertFrom-Json
$run.status
$run.steps | Where-Object kind -eq 'block' | Select-Object line, tag, status, duration_ms

pongate history prune --older-than 90d

# Valor secreto: vai para o equipamento, mas aparece como *** no histórico
$env:PONGATE_SECRET_COMMUNITY = 'n0va-c0mmunity'
pongate run snmp.pg --device sw01 --secret-var community
```

```text
$ pongate history list
ID                 INÍCIO                   STATUS  ORIGEM    EQUIPAMENTO  SCRIPT          DURAÇÃO  BLOCOS OK
01a2944f7c1e-3b9d  2026-12-20 16:40:12 UTC  ok      manual    sw01         cisco_vlan.pg   1.8 s    3/3
01a2943a10b2-77c0  2026-12-20 03:00:00 UTC  falhou  schedule  olt-02       backup.pg       30.2 s   1/2
```

Quem dispara o pongate por outro sistema (um cron do sistema, um pipeline)
pode marcar a origem, e quem não quer gravar pode desligar:

```bash
pongate run backup.pg --device olt-02 --trigger schedule --trigger-name backup-noturno
pongate run teste.pg --host 10.0.0.9 -u admin --no-history
```

| Comando | Para quê |
| --- | --- |
| `pongate history list` | Lista da mais recente para a mais antiga. Filtros `--device`, `--script` (nome do arquivo), `--status`, `--trigger`, `--since`, `--until`; `--limit` (20, `0` = todas), `--offset`, `--json` |
| `pongate history show [ID]` | Uma execução com todos os passos. Aceita o id, o começo dele (basta ser único) ou `last` (padrão). `--full` mostra as saídas inteiras e o script; `--json` dá o registro completo |
| `pongate history backup [ID]` | Imprime a configuração guardada no backup da execução (`--index N` quando há mais de um) |
| `pongate history prune --older-than QUANDO` | Apaga execuções que começaram antes disso |

Datas em `--since`, `--until` e `--older-than` aceitam duração para trás
(`30m`, `24h`, `7d`, `2w`) ou data UTC (`2026-12-01`, `2026-12-01T10:00`).
Saídas maiores que 1 MiB são cortadas no histórico, com aviso, e uma
execução inteira fica com no máximo 8 MiB: passando disso, as maiores
saídas são reduzidas (marcadas com `"truncated": true`). Assim a mesma
execução grava igual nos quatro bancos (o MongoDB não aceita documentos
acima de 16 MB). Se o banco não abrir, o `run` avisa e roda mesmo assim,
sem gravar.

O filtro `--device`/`--script` diferencia maiúsculas e acentos em todos
os bancos (`R1` e `r1` são equipamentos diferentes). Bancos MySQL criados
até a v0.12.0 são convertidos sozinhos na primeira conexão.

## Backup e `pongate rollback`

Com `--backup` no `pongate run` (ou `backup="true"` no `<transaction>`,
`--backup` no agendamento, `"backup": true` na API), a configuração em uso
fica guardada no histórico **antes do primeiro bloco**. Ela é lida por
NETCONF (`get-config` da `running`) quando o script usa `<netconf>`, senão
pelo SSH ou Telnet com o comando do driver (`show running-config` no
`cisco_ios`). Segredos do cofre que aparecem na configuração viram `***`,
como no resto do histórico.

`pongate rollback EXECUÇÃO` compara o backup com a configuração atual,
mostra a diferença e, depois da confirmação, devolve o equipamento ao
backup. A restauração vira uma execução nova no histórico, ligada à
original, e guarda antes a configuração do momento (dá para desfazer o
rollback também).

**Linux / macOS (bash, zsh):**

```bash
# Muda com backup antes
pongate run mudanca.pg --device r1 --backup
# histórico: execução 01a2944f7c1e-3b9d07aa (ok)

# O que foi guardado
pongate history backup 01a2944f7c1e-3b9d

# Só a diferença entre o backup e o equipamento agora
pongate rollback 01a2944f7c1e-3b9d --diff

# Volta (pergunta antes; --yes para scripts e pipelines)
pongate rollback 01a2944f7c1e-3b9d
pongate rollback 01a2944f7c1e-3b9d --yes

# Transações desfeitas nos últimos 7 dias
pongate history list --status rolled_back --since 7d
```

**Windows (PowerShell):**

```powershell
pongate run mudanca.pg --device r1 --backup

pongate history backup 01a2944f7c1e-3b9d | Out-File backup-r1.xml
pongate rollback 01a2944f7c1e-3b9d --diff
pongate rollback 01a2944f7c1e-3b9d --yes

# Backup diário de todas as OLTs, sem mudar nada (o script só lê)
pongate schedule add backup-olts --script C:\pongate\show-version.pg --cron "0 2 * * *" --kind olt --backup
```

| Opção do `rollback` | Para quê |
| --- | --- |
| `--diff` | Só mostra o que mudou (`-` atual, `+` backup), sem mexer no equipamento |
| `--yes`, `-y` | Aplica sem perguntar (obrigatório fora de um terminal) |
| `--index N` | Qual backup da execução, quando há mais de um (padrão 1, o de antes de tudo) |
| `--host-key`, `--known-hosts`, `--timeout`, `--connect-timeout`, `--drivers-dir` | Como no `pongate run` |

O equipamento precisa estar no inventário (a credencial vem de lá). A
restauração automática usa NETCONF (`edit-config` com
`default-operation=replace`, pela `candidate` com commit quando o
equipamento tem). Para backups feitos por SSH/Telnet, o `rollback` mostra
o diff e para: a troca da configuração inteira pela CLI depende do
fabricante e ainda não é automática. Um backup que tenha segredo
mascarado (`***`) ou que tenha passado de 4 MiB não é aplicado.
