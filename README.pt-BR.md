# pongate

Automação de equipamentos de rede multi-fabricante, escrita em Rust.
Conecta em roteadores, switches, OLTs e firewalls por **SSH**, **Telnet**,
**NETCONF** e **SNMP**, executa scripts customizados e usa a saída de cada
comando como variável nos passos seguintes. Tem inventário com credenciais
cifradas, API REST, agendamento por cron e um sistema de adapters.

[Read in English](README.md)

> **Status:** v0.19. Os quatro protocolos já rodam de ponta a ponta nos
> scripts: `<ssh>` e `<telnet>` (CLI em Cisco IOS/IOS-XE ou qualquer CLI
> com o driver `generic`, com modo de configuração e paginação automática),
> `<netconf>` (resposta convertida para JSON) e `<snmp>` v1/v2c (`get`,
> `walk`, `bulk-walk`, `set`). A saída de um protocolo pode ser usada no
> outro, e cada protocolo pode ter a sua credencial. Equipamentos, grupos e
> credenciais cifradas ficam no inventário, em SQLite, PostgreSQL,
> MySQL/MariaDB ou MongoDB, e toda execução fica gravada no
> [histórico](#histórico-de-execuções) no mesmo banco, com cada passo, saída
> e erro. Cada equipamento tem um [tipo](#tipos-de-dispositivo) (roteador,
> switch, OLT...), e os [agendamentos](#agendamentos) rodam um script por
> cron em todos os equipamentos de um tipo, plataforma, grupo ou tag, no
> máximo N por vez. A [API REST](#api-rest-e-pongated) do `pongated` faz
> tudo isso por HTTP, com chaves por escopo (`read`, `run`, `admin`), e
> roda o agendador no mesmo processo. Mudanças podem ir numa
> [transação](#transações-e-rollback-transaction) que se desfaz sozinha se
> algo falhar, e um [backup](#backup-e-pongate-rollback) da configuração
> fica no histórico para voltar depois com `pongate rollback`.
> [Adapters](#adapters) em WebAssembly trazem tags de script e drivers
> novos sem recompilar o pongate, isolados e só com a rede e os segredos
> liberados na instalação; o [adapter Datacom](#adapter-datacom-dmos) já
> vem no catálogo. Senhas podem ir escritas no script e nunca aparecem em
> logs, histórico ou erros ([senhas no script](#senhas-no-script)). Veja o
> [roadmap](#roadmap).

## Por que

- **Um script, vários protocolos.** Leia a versão por SSH, puxe a config por
  NETCONF, consulte o uptime por SNMP e decida o que fazer, tudo no mesmo
  arquivo.
- **Saída vira variável.** `<ssh as="ver">` guarda o retorno e os próximos
  blocos usam `{{ ver.raw }}`, `ver.lines` ou, no NETCONF e no SNMP, o
  resultado já estruturado em JSON.
- **Comandos crus.** O que está dentro de `<ssh>...</ssh>` vai para o
  equipamento como está: `|`, `>` e `<` não precisam de escape.
- **Feito para rede.** Drivers por fabricante cuidam de prompt, paginação e
  modo enable/config (Cisco, Huawei, Juniper, MikroTik, Datacom...).
- **Extensível.** Adapters WASM adicionam tags de script, filtros, protocolos,
  hooks e rotas de API, sem recompilar o pongate.

## Exemplo

```xml
<vars>
  vlan = 120
  description = CUSTOMER_{{ device.name | upper }}
</vars>

<ssh as="ver">
show version | include Model
</ssh>

<set var="model" from="ver" regex="Model number\s*:\s*(\S+)" />

<ssh as="cfg" mode="config" on_error="continue">
  vlan {{ vlan }}
   name {{ description }}
</ssh>

<netconf op="get-config" source="running" as="ifaces">
  <filter type="subtree">
    <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces"/>
  </filter>
</netconf>

<snmp op="get" as="uptime">1.3.6.1.2.1.1.3.0</snmp>

<if cond="model starts_with 'WS-C3850'">
  <ssh>write memory</ssh>
<else/>
  <log>{{ device.name }}: modelo {{ model }} não precisa salvar</log>
</if>

<for item="i" in="ifaces.structured.interfaces.interface">
  <ssh as="iface">show interface {{ i.name }}</ssh>
</for>

<zabbix:ack event="{{ vars.event_id }}" />
```

O arquivo completo está em [`examples/vlan.pg`](examples/vlan.pg).

## Início rápido

### 1. Instalar

Baixe o binário da sua plataforma na
[página de releases](https://github.com/Pedrvisk/pongate/releases) ou
compile:

```bash
git clone https://github.com/Pedrvisk/pongate
cd pongate
cargo install --path bins/pongate   # instala os dois: pongate (CLI) e pongated (API + agendador)
pongate validate examples/vlan.pg           # confere a sintaxe de um script
pongate validate examples/vlan.pg --tree    # mostra a árvore do script
```

### 2. Rodar um script num equipamento cadastrado (caminho recomendado)

O jeito normal de usar o pongate é cadastrar o equipamento e a credencial
uma vez e depois só chamar `pongate run --device NOME`. A senha fica
cifrada no cofre e não precisa ser digitada de novo.

**Linux / macOS (bash, zsh):**

```bash
# Cria a chave mestra do cofre e o banco (só na primeira vez)
pongate vault init

# Guarda usuário e senha. Sem variáveis de ambiente, o pongate pergunta a
# senha no terminal sem mostrar o que você digita
pongate credential add noc -u admin --enable

# Cadastra o switch usando essa credencial
pongate device add sw01 --host 10.0.0.1 --platform cisco_ios --credential noc

# Roda o script
pongate run examples/cisco_vlan.pg --device sw01 --var vlan=120
```

**Windows (PowerShell):**

```powershell
pongate vault init
pongate credential add noc -u admin --enable
pongate device add sw01 --host 10.0.0.1 --platform cisco_ios --credential noc
pongate run examples/cisco_vlan.pg --device sw01 --var vlan=120
```

Saída:

```text
    [8] description = "CUSTOMER_SW01"
==> [13] <ssh as="ver">
    Cisco IOS XE Software, Version 16.12.04
    ...
    Model number                    : WS-C3850-24T
    ok em 210 ms
    [17] model = "WS-C3850-24T"
==> [19] <ssh as="cfg">
    ok em 95 ms
==> [24] <ssh as="vlans">
    VLAN Name                             Status    Ports
    ...
    120  CUSTOMER_SW01                    active
    ok em 60 ms
--- [26] sw01 (WS-C3850-24T): VLAN 120 criada
```

Com `--json` o relatório completo (saída de cada bloco e todas as
variáveis) vai para o stdout. O código de saída é diferente de zero se algum
bloco falhar. Grupos, herança de variáveis e import/export estão em
[Inventário e credenciais](#inventário-e-credenciais).

### 3. Rodar sem cadastro (teste rápido)

Para um teste pontual dá para passar o equipamento direto com `--host`.
Aí o usuário vai em `-u` e a senha vem de uma **variável de ambiente**, não
de um argumento: o que você digita como argumento fica no histórico do
shell e aparece para outros usuários da máquina na lista de processos
(`ps`).

| O quê | Como informar | Obrigatório |
| --- | --- | --- |
| Usuário | `-u admin` (ou `PONGATE_USERNAME`) | sim |
| Senha | variável `PONGATE_PASSWORD` | sim, se não usar chave |
| Senha do modo enable | variável `PONGATE_ENABLE_PASSWORD` | só se o equipamento pedir `enable` |
| Chave SSH | `--key ~/.ssh/id_ed25519` (+ `PONGATE_KEY_PASSPHRASE` se a chave tiver senha) | no lugar da senha |
| Credencial do cofre | `--credential noc` | no lugar de tudo acima |

**Linux / macOS:**

```bash
export PONGATE_PASSWORD='minha-senha'
export PONGATE_ENABLE_PASSWORD='senha-enable'   # só se usar enable

pongate run examples/cisco_vlan.pg --host 10.0.0.1 --platform cisco_ios -u admin --var vlan=120

unset PONGATE_PASSWORD PONGATE_ENABLE_PASSWORD  # limpa ao terminar
```

**Windows (PowerShell):**

```powershell
$env:PONGATE_PASSWORD = 'minha-senha'
$env:PONGATE_ENABLE_PASSWORD = 'senha-enable'    # só se usar enable

pongate run examples/cisco_vlan.pg --host 10.0.0.1 --platform cisco_ios -u admin --var vlan=120

Remove-Item Env:PONGATE_PASSWORD, Env:PONGATE_ENABLE_PASSWORD   # limpa ao terminar
```

Com chave SSH em vez de senha:

```bash
pongate run examples/cisco_vlan.pg --host 10.0.0.1 --platform cisco_ios -u admin --key ~/.ssh/id_ed25519
```

### Opções do `pongate run`

| Opção | Para quê |
| --- | --- |
| `--device NOME` | Equipamento do inventário: host, porta, plataforma, variáveis e credencial vêm do cadastro |
| `--host ENDEREÇO` | Equipamento avulso, sem cadastro (use com `-u` e `--platform`) |
| `--credential NOME` | Usa uma credencial do cofre (com `--host` ou para trocar a do cadastro) |
| `--platform` | Driver de fabricante; `pongate drivers` lista os disponíveis (padrão `generic`) |
| `--port` | Porta SSH (padrão 22 ou a do cadastro) |
| `--telnet-port` | Porta Telnet (padrão 23 ou a do cadastro) |
| `--netconf-port` | Porta NETCONF (padrão 830 ou a do cadastro) |
| `--snmp-port` | Porta SNMP (padrão 161 ou a do cadastro) |
| `--credential-for snmp=NOME` | Credencial do cofre só para um protocolo (vence a do cadastro; pode repetir) |
| `PONGATE_SNMP_COMMUNITY` | Comunidade SNMP para os blocos `<snmp>` sem usar o cofre (variável de ambiente) |
| `--var nome=valor` | Variável do script; vence o valor do `<vars>` (pode repetir) |
| `--secret-var NOME` | Variável secreta: vai para o script como `--var`, mas aparece como `***` no histórico. Só o nome lê o valor de `PONGATE_SECRET_<NOME>` ou pergunta no terminal (o valor não fica na linha de comando); `NOME=VALOR` também funciona |
| `--host-key` | Verificação da chave do host: `accept-new` (padrão, grava no `known_hosts`), `strict` ou `accept-any` |
| `--host-key-fingerprint` | Aceita só a chave com esse `SHA256:...` |
| `--timeout`, `--connect-timeout` | Limites em segundos por comando ou RPC (30) e para conectar e fazer login (15), no SSH, Telnet e NETCONF |
| `--drivers-dir` | Diretório com drivers próprios em TOML |
| `--json` | Relatório completo em JSON no stdout (com o `history_id` da execução) |
| `--backup` | Guarda a configuração em uso no histórico antes do primeiro bloco (volta com [`pongate rollback`](#backup-e-pongate-rollback)) |
| `--no-history` | Não grava esta execução no [histórico](#histórico-de-execuções) |
| `--trigger`, `--trigger-name` | Origem gravada no histórico: `manual` (padrão), `schedule` ou `api`, e o nome do agendamento ou cliente |
| `--user` | Usuário gravado no histórico (padrão: o do sistema) |

## Inventário e credenciais

Equipamentos, grupos e credenciais ficam num banco; as senhas vão cifradas
para um cofre cuja chave mestra nunca entra no banco.

Os comandos básicos estão no [início rápido](#2-rodar-um-script-num-equipamento-cadastrado-caminho-recomendado).
Com grupos, a credencial e as variáveis passam a valer para vários
equipamentos de uma vez:

```bash
pongate group add core --credential noc --var site=sp
pongate device add sw02 --host 10.0.0.2 --platform cisco_ios \
  --kind switch --group core --tag prod --var uplink=Gi1/0/48
```

```text
$ pongate device show sw02
nome:        sw02
host:        10.0.0.2
tipo:        switch (Switch)
plataforma:  cisco_ios
grupos:      core
tags:        prod
credencial:  noc (group:core)
variáveis (já com as dos grupos):
  site = "sp"
  uplink = "Gi1/0/48"
```

| Comando | Para quê |
| --- | --- |
| `pongate vault init` / `status` | Cria a chave mestra; mostra banco, contagens e se a chave confere |
| `pongate credential add\|list\|show\|remove` | Credenciais `password` (com enable), `key` (chave SSH) e `snmp-community`. `--replace` troca a senha |
| `pongate group add\|edit\|list\|show\|remove` | Grupos com `--kind`, `--credential`, `--credential-for snmp=NOME`, `--var` e descrição |
| `pongate kind list\|show\|add\|edit\|remove` | [Tipos de dispositivo](#tipos-de-dispositivo): embutidos e personalizados |
| `pongate device add\|edit\|list\|show\|remove` | Equipamentos com `--kind`, `--platform`, `--port ssh=2222`, `--group`, `--tag`, `--var`, `--credential`, `--credential-for snmp=NOME` |
| `pongate inventory export\|import` | Inventário em YAML, sem segredos, para versionar em git ([exemplo](examples/inventory.yaml)) |
| `pongate run --device` | Usa host, porta, plataforma, variáveis e credencial do inventário |

**Herança:** o equipamento recebe as variáveis dos seus grupos, na ordem em
que eles aparecem (o último vence), e as próprias variáveis vencem as dos
grupos. A credencial é a do equipamento ou, se ele não tiver, a do primeiro
grupo que tiver uma; o tipo de dispositivo segue a mesma regra. Uma credencial própria de protocolo
(`--credential-for snmp=NOME`) segue a mesma regra e vale só para aquele
protocolo. No script, as variáveis ficam em `device.vars.*`.

### Tipos de dispositivo

Todo equipamento pode ter um tipo: roteador, switch, OLT, firewall... O
tipo serve para filtrar o inventário, aparece no script como
`{{ device.kind }}`, fica gravado no histórico e é por ele que os
agendamentos vão escolher os alvos ("todas as OLTs Huawei").

| Origem | Quais | Pode mudar? |
| --- | --- | --- |
| Embutido | `router`, `switch`, `firewall`, `olt`, `onu`, `access_point`, `wireless_controller`, `load_balancer`, `bras`, `radio`, `cpe`, `server`, `ups`, `other` | Não |
| Personalizado | Os que você cria com `pongate kind add` ou no YAML do inventário | Sim |

O tipo pode ficar no equipamento ou no grupo. Quem não tem tipo próprio
herda o do primeiro grupo que tiver um, então basta marcar o grupo
`olts` como `olt` para todas as OLTs dele ganharem o tipo.

```bash
# Tipos disponíveis e quantos equipamentos usam cada um
pongate kind list

# Um tipo seu, além dos embutidos
pongate kind add olt_xgs --label "OLT XGS-PON" --description "OLTs 10G"

# No grupo (vale para todos os membros) ou direto no equipamento
pongate group add olts --kind olt --credential noc
pongate device add olt-centro --host 10.20.0.1 --platform generic --group olts
pongate device add olt-norte --host 10.20.0.2 --platform generic --kind olt_xgs

# Só as OLTs (inclui quem herdou do grupo)
pongate device list --kind olt

# Trocar ou tirar o tipo próprio (volta a valer o do grupo)
pongate device edit olt-norte --kind olt
pongate device edit olt-norte --unset-kind
```

```powershell
pongate kind list
pongate kind add olt_xgs --label "OLT XGS-PON" --description "OLTs 10G"
pongate group add olts --kind olt --credential noc
pongate device add olt-centro --host 10.20.0.1 --platform generic --group olts
pongate device list --kind olt

# Em JSON para filtrar no PowerShell
pongate device list --kind olt --json | ConvertFrom-Json |
  Select-Object name, host, kind, platform
```

```text
$ pongate device list --kind olt
NOME        HOST       TIPO  PLATAFORMA  GRUPOS  TAGS  CREDENCIAL
olt-centro  10.20.0.1  olt   generic     olts          -
```

No script, o tipo ajuda a escolher o comando certo:

```xml
<log>Coletando {{ device.name }} ({{ device.kind }})</log>
<ssh as="optics">display ont info summary 0</ssh>
```

Um tipo que não existe é recusado no cadastro e no import, e um tipo
personalizado em uso não pode ser removido (`pongate kind show` diz quem
usa). No YAML do inventário, os tipos personalizados vão na lista `kinds`
([exemplo](examples/inventory.yaml)).

**Segurança do cofre:** cada segredo é cifrado com AES-256-GCM, com nonce
aleatório e amarrado ao nome da credencial (copiar o valor para outro
registro não decifra). Uma chave diferente da usada na criação é recusada.
A chave vem de `PONGATE_MASTER_KEY` (base64) ou do arquivo
`--master-key-file` / `PONGATE_MASTER_KEY_FILE`, gravado com permissão
0600. Faça backup dela: sem a chave, as credenciais não voltam.

### Bancos de dados

O banco é escolhido pela URL em `--db` ou `PONGATE_DB`. Sem nada, o
pongate usa um arquivo SQLite na pasta de dados do usuário.

| Banco | URL | Feature |
| --- | --- | --- |
| SQLite | `/caminho/pongate.db`, `sqlite:///caminho/pongate.db` | `sqlite` |
| PostgreSQL | `postgres://usuario:senha@host:5432/pongate` | `postgres` |
| MySQL / MariaDB | `mysql://usuario:senha@host:3306/pongate` | `mysql` |
| MongoDB | `mongodb://host:27017/pongate`, `mongodb+srv://...` | `mongodb` |

Os binários das releases vêm com os quatro (`pongate databases` lista os
compilados). Para um binário menor, compile só o que precisa:
`cargo build --release -p pongate --no-default-features --features sqlite`.
A tabela (ou coleção) é criada sozinha na primeira conexão. O arquivo
SQLite é criado com permissão `0600` (só o dono lê) no Linux e no macOS,
porque guarda o histórico (com configs dos equipamentos) e os hashes das
chaves da API; um banco antigo com permissão aberta é fechado para `0600`
na primeira conexão. No Windows o arquivo herda a permissão da pasta (o
perfil do usuário).

Binários prontos para Linux, macOS e Windows saem em cada
[GitHub Release](https://github.com/Pedrvisk/pongate/releases).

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
próximo disparo. Para deixar no ar, rode o [`pongated`](#api-rest-e-pongated)
como serviço (ele traz o agendador junto com a API) ou o
`pongate schedule daemon` (só o agendador), com as mesmas variáveis
`PONGATE_DB` e `PONGATE_MASTER_KEY_FILE`.

Para ver tudo o que uma rodada fez:

```bash
pongate history list --trigger schedule
pongate history show last   # mostra "origem schedule (backup-olts), rodada ..."
```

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

O nome da chave vai para o [histórico](#histórico-de-execuções): toda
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
  `rolled_back` quando uma [transação](#transações-e-rollback-transaction)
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

## Linguagem dos scripts

| Tag | O que faz |
| --- | --- |
| `<ssh>` / `<telnet>` | Envia comandos de CLI, um por linha. Atributos: `as`, `mode="config"`, `expect`, `timeout`, `on_error` |
| `<netconf>` | Operação NETCONF (`op="get-config"`, `edit-config`, `commit`, `lock` ... ou RPC livre) com o XML no corpo; resposta em JSON |
| `<snmp>` | SNMP v1/v2c: `op="get"`, `get-next`, `walk`, `bulk-walk` ou `set`, com os OIDs no corpo; resposta em JSON |
| `<vars>` | Variáveis do script, uma por linha: `nome = valor` |
| `<set/>` | Cria variável a partir de outra: `from`, `regex`, `value` |
| `<if cond>` / `<else/>` | Condicional |
| `<for item in>` | Repete o corpo para cada item de uma lista |
| `<wait>` | Pausa (`seconds`) ou repete os blocos de dentro até responderem, opcionalmente até a saída conter um texto (`until`) ou casar com uma regex (`regex`) |
| `<transaction>` | Mudanças que valem juntas: cada passo com seu `<rollback>`, `<verify>` no fim; se algo falha, desfaz tudo em ordem reversa ([detalhes](#transações-e-rollback-transaction)) |
| `<log>` | Mensagem no histórico da execução |
| `<rhai>` | Lógica livre na linguagem [Rhai](https://rhai.rs) |
| `<tag>` / `<adapter:tag>` | Tags dos [adapters](#adapters) ligados; o nome qualificado resolve tag repetida em dois adapters |

Atributos comuns a todo bloco: `as`, `device`/`group`, `timeout`,
`on_error="fail|continue|retry(3)"` e `parse="regex|json|xml|textfsm:..."`.
Variáveis disponíveis: `device.*`, `vars.*`, `env.*`, `run.*` e a saída de
cada bloco pelo nome dado em `as`.

A saída de `<ssh as="x">` fica em `x.raw` (texto sem eco e sem prompt),
`x.lines`, `x.status` (`ok`/`failed`) e `x.duration_ms`. Uma variável
indefinida no template é erro, para um nome digitado errado não virar um
comando incompleto no equipamento.

Regras que valem em qualquer script:

- **Corpo cru:** tudo entre `<ssh>` e `</ssh>` vai como está, inclusive
  `|`, `<`, `>`, `&`, aspas, XML e comentários `<!-- -->`. Só sai a
  indentação comum às linhas (o maior prefixo igual de espaços/tabs) e as
  linhas vazias das pontas; nenhum caractere do comando é cortado.
- **Arquivo:** UTF-8, com ou sem BOM (o Bloco de Notas e o PowerShell
  gravam com BOM), quebra de linha LF ou CRLF.
- **Valores:** `120` vira número, `007` e `10.0.0.1` continuam texto
  (zero à esquerda não some), em `<vars>`, `<set value>` e `--var`.
  No template, `true`/`false` saem minúsculos (como o XML do NETCONF
  espera) e um valor nulo sai vazio (`{% if x is none %}` testa).
- **Saída do equipamento não vira template:** um `{{ }}` que veio dentro
  de `x.raw` é inserido como texto no bloco seguinte.
- **Tags de adapter recebem o texto como está:** um valor com várias
  linhas (a saída de outro bloco) entra inteiro no corpo, porque o adapter
  não é uma CLI.
- **Variável não vira comando:** em `<ssh>`, `<telnet>` e `<snmp>` cada
  linha é um comando, então um valor com quebra de linha (ou outro
  caractere de controle) é recusado antes de qualquer envio. Sem isso, a
  variável `vlan` valendo `"10\nreload"` (por `--var` ou pela API) em
  `vlan {{ vlan }}` mandaria um `reload` ao equipamento. Quando o valor tem várias linhas de propósito (uma
  config montada antes, por exemplo), use `| safe`. As quebras de linha
  do próprio script e de `{% for %}` continuam valendo.
- **XML escapado no NETCONF:** em `<netconf>`, `&`, `<`, `>` e aspas de um
  valor viram entidades (`&lt;` ...), para uma descrição com `</config>`
  não mudar o RPC. Para inserir um pedaço de XML pronto, use `| safe`.
- **Segredo fora do histórico:** `{{ community | secret }}` manda o valor
  como está e troca ele por `***` no histórico (veja
  [Histórico de execuções](#histórico-de-execuções) e
  [senhas no script](#senhas-no-script)).
- **Limites:** até 64 tags de controle (`<if>`, `<for>`, `<wait>`,
  `<transaction>`) uma
  dentro da outra; um template que entra em laço gigante ou gera mais de
  16 MiB para com erro, em vez de travar a execução.

> Nesta versão o engine executa `<vars>`, `<ssh>`, `<telnet>`, `<netconf>`,
> `<snmp>`, `<set/>`, `<wait>`, `<transaction>`, `<log>` e as tags dos
> adapters ligados em um equipamento por vez. Scripts
> com `<if>`, `<for>`, `<rhai>`, tags de adapter ainda não instalados ou
> `device`/`group` são recusados com a linha exata antes de qualquer
> conexão.

### Senhas no script

Qualquer senha pode ir escrita no próprio script: ela vai para o
equipamento como está, mas sai como `***` no terminal, no relatório
`--json`, no histórico (inclusive no texto do script guardado), nos erros e
nas respostas da API. Vale para todas as tags (`<ssh>`, `<telnet>`,
`<netconf>`, `<snmp>` e adapters). O pongate reconhece a senha de três
jeitos:

| Como | Exemplo |
| --- | --- |
| Bloco `<secrets>` (igual ao `<vars>`, tudo secreto) | `<secrets>`<br>`  api = Tok3n-abc`<br>`</secrets>` |
| Nome de senha em `<vars>`, `<set>`, `--var` ou atributo de bloco | `senha`, `password`, `snmp_community`, `api_token`, `enable_pass`, `passphrase`, `private_key`... |
| Filtro `| secret` | `{{ valor | secret }}` |

```xml
<secrets>
  radius_key = Ch4ve-Radius
</secrets>
<vars>
  snmp_community = C0mmunity-RW
  vlan = 120
</vars>

<ssh mode="config">
  snmp-server community {{ snmp_community }} RW
  radius-server key {{ radius_key }}
</ssh>
<log>community {{ snmp_community }}</log>   <!-- aparece: community *** -->
```

O cofre (`pongate credential add`) continua sendo o lugar mais seguro: a
senha não fica no arquivo do script, no Git ou em backups. A senha de login
dos equipamentos vem sempre do cofre (ou de `-u` + `PONGATE_PASSWORD`);
senhas no script são para o que o script configura ou usa. A senha dentro
de uma URL (`mysql://usuario:senha@host/base`, `https://usuario:senha@...`)
também é reconhecida e mascarada. Valores com
menos de 3 caracteres só são mascarados pelo nome da variável, não dentro
dos textos.

### Telnet: `<telnet>`

Equipamentos antigos (ou sem SSH habilitado) são acessados por Telnet com
os mesmos atributos e o mesmo driver do `<ssh>`: `mode="config"`,
`expect`, `timeout`, `as` e `on_error`. O pongate negocia o terminal
(VT100, janela 200x24), responde às perguntas `Username:` e `Password:`
com a credencial do equipamento (usuário e senha; chave SSH não serve para
Telnet), entra no `enable` se a credencial tiver essa senha e desliga a
paginação. Login recusado vira erro de autenticação, e equipamentos que
pedem só a senha ou que já abrem no prompt também funcionam.

```xml
<!-- examples/telnet_ssh.pg: lê o modelo pelo SSH e cria a VLAN pelo Telnet -->
<ssh as="ver">show version</ssh>
<set var="model" from="ver" regex="Model number\s*:\s*(\S+)" />

<telnet as="cfg" mode="config">
  vlan {{ vlan }}
   name {{ model | replace("-", "_") }}
</telnet>

<telnet as="vlans">show vlan brief</telnet>
```

Cada protocolo abre a sua sessão na primeira vez que aparece e a mantém até
o fim do script. A porta vem do cadastro (`--port telnet=2323` no
`pongate device add`) ou de `--telnet-port` no `pongate run`.

**Linux / macOS:**

```bash
pongate device add sw-antigo --host 10.0.0.9 --platform cisco_ios --credential noc --port telnet=23
pongate run examples/telnet_ssh.pg --device sw-antigo --var vlan=120

# Sem cadastro
export PONGATE_PASSWORD='minha-senha'
pongate run examples/telnet_ssh.pg --host 10.0.0.9 --platform cisco_ios -u admin --telnet-port 23
```

**Windows (PowerShell):**

```powershell
pongate device add sw-antigo --host 10.0.0.9 --platform cisco_ios --credential noc --port telnet=23
pongate run examples/telnet_ssh.pg --device sw-antigo --var vlan=120

# Sem cadastro
$env:PONGATE_PASSWORD = 'minha-senha'
pongate run examples/telnet_ssh.pg --host 10.0.0.9 --platform cisco_ios -u admin --telnet-port 23
```

> O Telnet não cifra nada: usuário, senha e comandos passam em texto puro
> pela rede. Use só em rede de gerência isolada e prefira SSH sempre que o
> equipamento suportar.

### NETCONF: `<netconf>`

O NETCONF roda sobre SSH (subsistema `netconf`, porta 830) com a mesma
credencial e a mesma verificação de chave do host do `<ssh>`. O pongate
troca o `<hello>`, usa o framing do NETCONF 1.1 quando o equipamento
suporta (e o 1.0 quando não), e cada bloco vira um `<rpc>`. A resposta
fica em dois formatos:

- `x.raw`: o `<rpc-reply>` em XML, como o equipamento mandou;
- `x.structured`: a resposta em JSON. No `get` e no `get-config` é o
  conteúdo de `<data>`; nas operações que só confirmam, `{"ok": true}`.

Um `<rpc-error>` com severidade `error` faz o bloco falhar (com
`on_error="continue"` o erro fica em `x.error`); avisos são ignorados.

```xml
<!-- examples/netconf.pg -->
<ssh as="ver">show version</ssh>
<set var="model" from="ver" regex="Model number\s*:\s*(\S+)" />

<netconf op="lock" target="candidate" />
<netconf op="edit-config" target="candidate">
  <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces">
    <interface>
      <name>{{ iface }}</name>
      <description>gerenciado pelo pongate ({{ model | escape }})</description>
    </interface>
  </interfaces>
</netconf>
<netconf op="commit" />
<netconf op="unlock" target="candidate" />

<netconf op="get-config" as="cfg">
  <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces"/>
</netconf>

<!-- O JSON da resposta direto no template e no <set/> -->
<set var="hostname" from="cfg.structured.system.hostname" />
<ssh mode="config">
  interface {{ cfg.structured.interfaces.interface[0].name }}
   shutdown
</ssh>
```

| `op` | Corpo do bloco | Atributos |
| --- | --- | --- |
| `get` | filtro subtree (opcional) | `filter="xpath"` |
| `get-config` | filtro subtree (opcional) | `source` (padrão `running`), `filter` |
| `edit-config` | a configuração (com ou sem `<config>`) | `target` (padrão `running`), `default_operation`, `test_option`, `error_option` |
| `copy-config` | - | `source` (padrão `running`), `target` (padrão `startup`) |
| `delete-config` | - | `target` (padrão `startup`) |
| `lock` / `unlock` | - | `target` (padrão `running`) |
| `commit` | - | `confirmed="true"`, `confirm_timeout` (segundos) |
| `discard-changes` | - | - |
| `validate` | - | `source` (padrão `candidate`) |
| `capabilities` | - | não manda nada: devolve `session_id` e as capabilities do `<hello>` |
| `rpc` (padrão sem `op`) | a operação em XML, como vai dentro de `<rpc>` | - |

Como o XML vira JSON: o prefixo de namespace sai do nome (`nc:data` vira
`data`), elemento só com texto vira string (valores não viram número, para
não perder zeros à esquerda), elemento vazio vira `null`, nomes repetidos
viram lista e atributos aparecem como `"@nome"`. Variáveis colocadas dentro
do XML devem passar pelo filtro `escape` quando puderem ter `&`, `<` ou `>`.

**Linux / macOS:**

```bash
pongate device add r1 --host 10.0.0.1 --platform cisco_ios --credential noc --port netconf=830
pongate run examples/netconf.pg --device r1 --var iface=GigabitEthernet2

# Sem cadastro
export PONGATE_PASSWORD='minha-senha'
pongate run examples/netconf.pg --host 10.0.0.1 --platform cisco_ios -u admin --netconf-port 830
```

**Windows (PowerShell):**

```powershell
pongate device add r1 --host 10.0.0.1 --platform cisco_ios --credential noc --port netconf=830
pongate run examples/netconf.pg --device r1 --var iface=GigabitEthernet2

# Sem cadastro
$env:PONGATE_PASSWORD = 'minha-senha'
pongate run examples/netconf.pg --host 10.0.0.1 --platform cisco_ios -u admin --netconf-port 830
```

### SNMP: `<snmp>`

SNMP v1 e v2c sobre UDP (porta 161), implementado no próprio pongate (sem
bibliotecas nativas). O corpo tem um OID numérico por linha; no `set`, cada
linha é `OID TIPO VALOR`, com os tipos do net-snmp: `i` (inteiro), `u`
(Gauge32), `c` (Counter32), `t` (Timeticks), `s` (texto), `x` (hexa), `a`
(IPv4) e `o` (OID).

```xml
<!-- examples/snmp.pg -->
<snmp as="sys">
  1.3.6.1.2.1.1.5.0
  1.3.6.1.2.1.1.3.0
</snmp>

<snmp op="bulk-walk" as="ifaces">1.3.6.1.2.1.2.2.1.2</snmp>

<ssh mode="config">
  snmp-server location {{ local }} ({{ ifaces.structured.by_index | length }} interfaces)
</ssh>

<snmp op="set" as="contact">
  1.3.6.1.2.1.1.4.0 s "{{ contato }}"
</snmp>

<log>{{ sys.structured.values["1.3.6.1.2.1.1.5.0"] }}: uptime {{ sys.structured.varbinds[1].value // 100 }} s</log>
```

| Atributo | Padrão | Para quê |
| --- | --- | --- |
| `op` | `get` | `get`, `get-next`, `walk`, `bulk-walk` (v2c, mais rápido) ou `set` |
| `version` | `2c` | `1` ou `2c` (SNMPv3 ainda não) |
| `timeout` | 5 s | Espera por resposta em cada tentativa (`500ms`, `5s` ...) |
| `retries` | 2 | Novas tentativas quando a resposta não chega (UDP perde pacote) |
| `max_repetitions` | 10 | Linhas por pedido no `bulk-walk` |
| `max_rows` | 10000 | Limite de linhas de um walk |

A saída fica em `x.raw`, uma linha por valor no formato do net-snmp
(`1.3.6.1.2.1.1.5.0 = STRING: "R1"`), e em `x.structured`:

| Campo | O que tem |
| --- | --- |
| `varbinds` | Lista com `oid`, `type` (`INTEGER`, `STRING`, `Hex-STRING`, `Counter64`, `Timeticks` ...) e `value`; no walk também `index` |
| `values` | Valor por OID: `x.structured.values["1.3.6.1.2.1.1.5.0"]` |
| `value` | O valor, quando o bloco devolve um só |
| `by_index` | No walk, valor por índice da tabela: `ifaces.structured.by_index["2"]` |

Números (contadores, inteiros, timeticks) viram número no JSON; texto que
não é imprimível (MAC, por exemplo) vira hexa (`00 1A 2B 3C 4D 02`). No v2c
um OID que não existe volta com tipo `noSuchObject`/`noSuchInstance` e
valor `null`; no v1 isso é erro. `error-status` do agente (`noAccess`,
`notWritable` ...) faz o bloco falhar com o OID que causou o erro. Comunidade
errada não tem resposta: o bloco falha por tempo esgotado.

**Credencial por protocolo.** A comunidade fica no cofre como credencial
`snmp-community` e é ligada ao protocolo `snmp` com `--credential-for`, no
equipamento ou no grupo (o equipamento vence, depois o primeiro grupo que
tiver). Os outros protocolos continuam usando a credencial geral. Sem
credencial própria, o `<snmp>` usa a geral, então um equipamento só de SNMP
pode ter a comunidade como credencial principal.

**Linux / macOS:**

```bash
# A comunidade é pedida no terminal (ou vem de PONGATE_SNMP_COMMUNITY)
pongate credential add snmp-rw --type snmp-community

# Vale para todos os equipamentos do grupo
pongate group edit core --credential-for snmp=snmp-rw
# ... ou só para um equipamento
pongate device edit r1 --credential-for snmp=snmp-rw --port snmp=161

pongate run examples/snmp.pg --device r1

# Sem cadastro: só a comunidade, para um script que usa apenas <snmp>
export PONGATE_SNMP_COMMUNITY='public'
pongate run consulta.pg --host 10.0.0.1
```

**Windows (PowerShell):**

```powershell
pongate credential add snmp-rw --type snmp-community
pongate group edit core --credential-for snmp=snmp-rw
pongate device edit r1 --credential-for snmp=snmp-rw --port snmp=161

pongate run examples/snmp.pg --device r1

# Sem cadastro
$env:PONGATE_SNMP_COMMUNITY = 'public'
pongate run consulta.pg --host 10.0.0.1
```

> No SNMP v1/v2c a comunidade passa em texto puro pela rede. Prefira uma
> comunidade só de leitura e restrinja o acesso por ACL no equipamento.

### Esperando um retorno: `<wait>`

```xml
<!-- Pausa fixa -->
<wait seconds="10"/>

<!-- Sem padrão: repete até o bloco responder sem erro (ex.: após um reload) -->
<wait seconds="60" interval="10" timeout="600">
  <ssh>show clock</ssh>
</wait>

<!-- Com texto (ou regex="...") na saída do último bloco -->
<wait until="Success rate is 100 percent" timeout="120" as="ping">
  <ssh>ping 10.0.0.254</ssh>
</wait>
```

| Atributo | Padrão | Para quê |
| --- | --- | --- |
| `seconds` | - | Pausa fixa; com blocos dentro, é a espera antes da primeira tentativa |
| `until` | - | Texto que a saída precisa conter (opcional) |
| `regex` | - | Regex que a saída precisa casar (opcional, no lugar de `until`) |
| `from` | último bloco | Variável a conferir em vez da saída do último bloco |
| `interval` | 5 | Segundos entre tentativas |
| `timeout` | 300 | Tempo máximo; ao esgotar, o script para |
| `on_error` | `fail` | `continue` segue o script mesmo sem a condição |
| `as` | - | Guarda `matched`, `attempts`, `duration_ms` e `raw` |

Dentro do `<wait>`, um bloco que falha (comando inválido, conexão
recusada, timeout) não para o script: conta como tentativa e a sessão é
reaberta na próxima. Um bloco com `on_error="continue"` que falha não
estraga a tentativa, a não ser que seja o último (é a saída dele que o
`<wait>` confere). Todos os tempos aceitam fração e template
(`timeout="{{ vars.limite }}"`).

### Transações e rollback: `<transaction>`

Um `<transaction>` agrupa mudanças que valem juntas. Cada passo pode ter
um `<rollback>` logo depois, com o que o desfaz. Se qualquer passo falhar
(comando recusado, queda, timeout, `<wait>` esgotado), o pongate roda os
`<rollback>` dos passos que já tinham dado certo, **do último para o
primeiro**, e a execução fica com status `rolled_back` no histórico.

```xml
<vars>
vlan = 120
porta = Gi1/0/10
</vars>

<transaction backup="true">
  <ssh mode="config">vlan {{ vlan }}
 name CLIENTE_{{ vlan }}</ssh>
  <rollback><ssh mode="config">no vlan {{ vlan }}</ssh></rollback>

  <ssh mode="config">interface {{ porta }}
 switchport access vlan {{ vlan }}</ssh>
  <rollback><ssh mode="config">default interface {{ porta }}</ssh></rollback>

  <!-- Roda depois das mudanças; se falhar, tudo volta -->
  <verify>
    <wait until="active" timeout="60">
      <ssh>show vlan id {{ vlan }}</ssh>
    </wait>
  </verify>
</transaction>
```

- `<rollback>` vem logo depois do passo que ele desfaz; passo sem
  `<rollback>` não tem desfazer. O `<rollback>` do passo que falhou não
  roda (ele não aplicou), nem o de um passo com `on_error="continue"` que
  falhou.
- `<verify>` (opcional, sempre no fim) confere o resultado com as mudanças
  já aplicadas. Se ele falhar, a transação volta.
- Um `<rollback>` que falha não para os outros: todos são tentados, e a
  execução fica `failed` com a lista do que não voltou.
- `backup="true"` guarda a configuração em uso no histórico antes do
  primeiro passo (veja [Backup e `pongate rollback`](#backup-e-pongate-rollback)).
- Não pode haver `<transaction>` dentro de outra nem dentro de `<wait>`.

**NETCONF na candidate.** Num equipamento com `:candidate`, os
`<netconf op="edit-config">` da transação (sem `target`) vão para a
`candidate` e não precisam de `<rollback>`: o pongate trava `running` e
`candidate`, aplica com `commit confirmed` antes do `<verify>` e só
confirma no fim. Se algo falhar, ele descarta (`discard-changes`) ou
cancela o commit (`cancel-commit`). Se o pongate cair no meio, o próprio
equipamento volta sozinho quando o prazo vence.

```xml
<transaction confirm_timeout="120">
  <netconf op="edit-config">
    <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces">
      <interface>
        <name>GigabitEthernet2</name>
        <description>{{ descricao }}</description>
      </interface>
    </interfaces>
  </netconf>
  <verify>
    <netconf op="get-config" as="cfg"/>
  </verify>
</transaction>
```

| Atributo | Padrão | Para quê |
| --- | --- | --- |
| `backup` | `false` | `true` guarda a configuração em uso no histórico antes do primeiro passo |
| `confirm_timeout` | 120 | Segundos que o equipamento NETCONF espera a confirmação antes de voltar sozinho (1 a 86400) |

Sem `:confirmed-commit`, o commit acontece antes do `<verify>` e, se ele
falhar, valem os `<rollback>` escritos para os passos NETCONF. Dentro da
transação, `op="commit"`, `discard-changes`, `cancel-commit`, `lock` e
`unlock` são recusados (a transação cuida deles).

## Drivers de fabricante

O driver diz como conversar com a CLI de cada fabricante. Os embutidos são
`generic` (qualquer prompt terminando em `>`, `#`, `$` ou `%`) e
`cisco_ios` (IOS e IOS-XE). Um driver é um arquivo TOML; para adicionar um
fabricante basta criar o arquivo e passar `--drivers-dir`:

```toml
name = "cisco_ios"
prompt = '^(?P<host>[\w.\-@/:+]{1,63})(?:\([\w.\-@/:+ ]{1,40}\))?[>#]\s*$'
privileged_prompt = '#\s*$'
config_prompt = '\(config[^)]*\)#\s*$'
pager = '-+\s*More\s*-+'
disable_paging = ["terminal length 0", "terminal width 511"]
config_enter = ["configure terminal"]
config_exit = ["end"]
# Só em equipamentos com commit: descarta tudo se um comando ou o commit
# falhar (ex.: ["abort"] no DmOS). Vazio: usa config_exit.
config_abort = []
errors = ['^\s*% ?(?:Invalid input|Incomplete command|Ambiguous command)']
# Comando do backup da configuração (--backup, <transaction backup="true">)
backup_command = "show running-config"

[enable]
command = "enable"
password_prompt = '(?i)password:\s*$'
```

O grupo `host` do prompt evita falso positivo: depois do primeiro prompt
só valem linhas com o mesmo hostname (uma troca de hostname é aceita quando
o equipamento para de mandar dados).

## Adapters

Adapters acrescentam tags de script (um protocolo novo, a API de outro
sistema, um tratamento de texto) e drivers de fabricante sem recompilar o
pongate. Cada adapter é um componente WebAssembly (`.wasm`) com um
manifesto `pongate-adapter.toml`, e roda isolado no
[wasmtime](https://wasmtime.dev):

- memória própria a cada execução, com limite (64 MiB) e prazo por
  chamada (o `timeout` do bloco, 30 s por padrão), mesmo em laço infinito;
- sem disco, variáveis de ambiente ou sockets; HTTP só para os destinos de
  `permissions.net`, sem redirecionamento;
- segredos só os de `permissions.secrets`, lidos do cofre na hora (e
  mascarados no histórico como `***`);
- banco de dados só pela função `sql` do pongate e só para os bancos de
  `permissions.db`;
- pânico ou erro do adapter vira erro do bloco, nunca derruba o `pongated`.

O tipo do equipamento (OLT, switch...) continua vindo só do cadastro; o
adapter traz tags e drivers.

### Instalar e gerenciar

```bash
# Mostra o que o adapter pede (tags, drivers, rede, segredos) e confirma
pongate adapter install ./meu-adapter

# Em scripts e pipelines (sem terminal), a confirmação é explícita
pongate adapter install ./meu-adapter --yes

# Instalados, com versão e situação; detalhes e configuração de um
pongate adapter list
pongate adapter show texto

# Configuração (CHAVE= volta ao padrão do manifesto)
pongate adapter config texto prefixo='# '
pongate adapter config texto

# O segredo liberado vem da credencial de mesmo nome no cofre
PONGATE_PASSWORD='token-da-api' pongate credential add texto_token -u api

# Liberar mais (banco, destino HTTP, credencial do cofre) depois de
# instalar, e tirar de novo; o que o manifesto pede continua valendo
pongate adapter allow mysql --db 10.0.0.5:3306 --secret banco-noc
pongate adapter deny mysql --db 10.0.0.5:3306

# Desligar sem remover, ligar de novo, remover
pongate adapter disable texto
pongate adapter enable texto
pongate adapter remove texto --yes
```

```powershell
pongate adapter install .\meu-adapter --yes
pongate adapter list --json | ConvertFrom-Json | Format-Table name, version, enabled, tags
pongate adapter config texto "prefixo=# "
pongate adapter allow mysql --db 10.0.0.5:3306 --secret banco-noc

$env:PONGATE_PASSWORD = 'token-da-api'
pongate credential add texto_token -u api
Remove-Item Env:PONGATE_PASSWORD

pongate adapter remove texto --yes
```

Instalar de novo por cima atualiza o adapter e mantém a configuração, o
que foi liberado com `allow` e o ligado/desligado. Os adapters ficam em `adapters` na pasta de dados do
usuário (`--adapters-dir` ou `PONGATE_ADAPTERS_DIR` para outra pasta, a
mesma para a CLI e o `pongated`). O `pongated` carrega os adapters ligados
ao subir (reinicie depois de instalar ou mudar um) e lista os carregados
em `GET /api/v1/adapters`.

### Usar no script

```xml
<!-- Tag curta, ou adapter:tag se dois adapters tiverem a mesma -->
<texto as="up">show version</texto>
<texto:texto op="count" as="c">uma linha
outra linha</texto>

<!-- raw é o texto; structured, o JSON que o adapter devolver -->
<log>{{ up.raw }} / {{ c.structured.lines }} linhas</log>
```

O adapter recebe o corpo (já com os templates aplicados), os atributos e
as variáveis do script em JSON. Os atributos comuns (`as`, `timeout`,
`on_error`) valem como em qualquer bloco. Os drivers do adapter aparecem
em `pongate drivers` e servem de `platform` no cadastro.

### Catálogo: adapters oficiais

Alguns adapters vêm junto com o pongate e são instalados pelo nome, sem
baixar nada:

```bash
pongate adapter available          # nome, versão, se já está instalado
pongate adapter install datacom
```

```powershell
pongate adapter available --json | ConvertFrom-Json | Format-Table name, version, installed, description
pongate adapter install datacom
```

| Adapter | O que traz |
| --- | --- |
| [`datacom`](adapters/datacom) | Driver `datacom_dmos` (CLI com commit) e a tag `<datacom>`, que lê as saídas do DmOS (ONUs, alarmes, RSSI, tabelas) em JSON |
| [`mysql`](adapters/mysql) | Tag `<mysql>`: consultas e gravações em MySQL/MariaDB a partir do script, com parâmetros, limite de linhas e senha mascarada |

### Adapter Datacom (DmOS)

Para OLTs e switches Datacom com DmOS (DM4610, DM4615, DM4170...). Os
comandos vão pelo `<ssh>`/`<telnet>` com o driver `datacom_dmos`, ou pelo
`<netconf>`; a tag `<datacom>` transforma a saída em JSON.

```bash
pongate adapter install datacom
pongate device add olt-centro --host 10.0.0.20 --platform datacom_dmos \
  --kind olt --credential noc
pongate run adapters/datacom/examples/onus.pg --device olt-centro --var porta=1/1/1
# --- [15] olt-centro 1/1/1: 3 ONU(s): 2 up, 1 fora
# --- [16] fora: ONU 1 DACM00001A02 (cliente maria) motivo Dying gasp
```

```powershell
pongate adapter install datacom
pongate device add olt-centro --host 10.0.0.20 --platform datacom_dmos `
  --kind olt --credential noc
pongate run adapters\datacom\examples\onus.pg --device olt-centro --var porta=1/1/1
```

O driver entra em configuração com `config`, grava com `commit` e sai com
`end`. Se um comando ou o `commit` for recusado (`syntax error`,
`Error:`, `Aborted:`), ele manda `abort`: nada fica pela metade, e numa
`<transaction>` os `<rollback>` desfazem os passos anteriores. A
paginação sai com `paginate false`, e `--backup` guarda o
`show running-config`.

| `op` de `<datacom>` | Lê | `structured` |
| --- | --- | --- |
| `onus` | `show interface gpon <porta> onu` | `total`, `up`, `down`, `onus` e `down_onus` (id, serial, estado, motivo da queda, potências, nome) |
| `onu` | `show interface gpon <porta> onu <id>` | os campos `chave : valor` (sem o `Password` da ONU) |
| `rssi` | `show interface gpon <porta> onu <id> rssi` | `rssi_dbm` (RX na OLT) |
| `alarms` | `show alarm` | `total`, `critical` e `alarms` |
| `table` | qualquer tabela com linha de traços (`show platform`, `show firmware`...) | lista de linhas, com as colunas em `snake_case` |
| `kv` | qualquer saída `chave : valor` | objeto |

O texto vem de `from="variavel"` (a saída de um bloco anterior) ou do
corpo da tag. `N/A` vira nulo e números viram número.

```xml
<ssh as="tabela">show interface gpon {{ porta }} onu</ssh>
<datacom op="onus" from="tabela" as="pon"/>
<log>{{ pon.structured.down }} ONU(s) fora em {{ porta }}</log>
```

Receitas prontas em [`adapters/datacom/examples`](adapters/datacom/examples):

| Receita | O que faz |
| --- | --- |
| `onus.pg` | ONUs de uma porta: total, quantas estão fora e quem |
| `onu.pg` | Detalhe de uma ONU (modelo, distância, firmware, sinal) e o RX na OLT |
| `saude.pg` | Firmware ativo, placas e alarmes ativos |
| `descricao.pg` | Muda a descrição de uma interface com commit, rollback e `--backup` |
| `netconf.pg` | Configuração completa por NETCONF, em JSON |

> **O que foi validado:** os nomes dos comandos (`paginate false`,
> `show interface gpon ... onu`, `show alarm`, `show platform`,
> `show firmware`, `... rssi`) seguem a CLI do DmOS 12.6 de uma DM4610
> real. Os testes rodam contra um DmOS falso (`pongate-testkit`), cujas
> tabelas imitam o formato do DmOS mas não são cópia de um equipamento.
> Antes de usar em produção, confira num equipamento: o formato exato das
> tabelas da sua versão (a leitura usa a linha de traços, então colunas a
> mais ou a menos não quebram), as mensagens de erro do commit e os
> caminhos YANG se for filtrar o NETCONF.

### Adapter MySQL

`pongate adapter install mysql` prefere o pacote nativo do
[catálogo oficial](https://github.com/Pedrvisk/pongate-adapters) quando há uma
release para sua plataforma. O Pongate verifica o SHA-256 de cada arquivo antes
de pedir confirmação. O executável nativo roda sem sandbox, com as permissões da
sua conta. `--yes` não ignora essa confirmação.

Sem pacote compatível no catálogo, o Pongate usa o WASM embutido. Falhas de
download ou verificação interrompem a instalação. Os exemplos abaixo usam
`--bundled` para instalar o WASM sem acessar o GitHub.

Consulta e grava em MySQL ou MariaDB a partir do script: guardar o
resultado de uma coleta, ler a lista de clientes de um sistema, marcar o
que já foi feito. O corpo da tag é o comando SQL.

Depois de instalar, nenhum banco está liberado. O admin libera cada banco
(`host:porta`) e, se for usar o cofre, a credencial:

```bash
pongate adapter install mysql --bundled
pongate adapter allow mysql --db 10.0.0.5:3306 --secret banco-noc

# Usuário e senha do banco ficam no cofre (o jeito mais seguro)
PONGATE_PASSWORD='S3nha-do-banco' pongate credential add banco-noc -u coleta

# Opcional: URL e credencial padrão, para não repetir em toda tag
pongate adapter config mysql url=mysql://10.0.0.5:3306/inventario credential=banco-noc
```

```powershell
pongate adapter install mysql --bundled
pongate adapter allow mysql --db 10.0.0.5:3306 --secret banco-noc

$env:PONGATE_PASSWORD = 'S3nha-do-banco'
pongate credential add banco-noc -u coleta
Remove-Item Env:PONGATE_PASSWORD

pongate adapter config mysql url=mysql://10.0.0.5:3306/inventario credential=banco-noc
```

```xml
<!-- Coleta no equipamento e grava no banco -->
<ssh as="ver">show version</ssh>
<mysql url="mysql://10.0.0.5:3306/inventario" credential="banco-noc"
       p1="{{ device.name }}" p2="{{ ver.raw }}" as="gravou">
  INSERT INTO coletas (equipamento, versao, quando) VALUES (?, ?, NOW())
</mysql>
<log>{{ gravou.structured.affected }} linha(s), id {{ gravou.structured.last_insert_id }}</log>

<!-- Consulta: cada linha vira um objeto -->
<mysql p1="{{ device.name }}" as="clientes">
  SELECT nome, vlan FROM clientes WHERE olt = ? ORDER BY vlan
</mysql>
<for item="c" in="clientes.structured.rows">
  <log>{{ c.nome }} na vlan {{ c.vlan }}</log>
</for>
```

Além do cofre, a senha pode ir no próprio script, na URL ou no atributo
`password`. Ela é usada para conectar e sai como `***` no terminal, no
`--json`, no histórico (inclusive no texto do script) e nos erros:

```xml
<mysql url="mysql://coleta:S3nha-do-banco@10.0.0.5:3306/inventario">SELECT COUNT(*) AS n FROM clientes</mysql>
<mysql url="mysql://10.0.0.5/inventario" user="coleta" password="S3nha-do-banco">SELECT 1</mysql>
```

O cofre continua sendo o melhor lugar: a senha não fica no arquivo do
script, no Git nem em backups, e trocar a senha não exige mexer nos
scripts.

| Atributo | O que faz |
| --- | --- |
| `url` | `mysql://[usuario[:senha]@]host[:porta]/base` (`mariadb://` também vale; porta 3306 se faltar). Sem ela, vale `pongate adapter config mysql url=...` |
| `credential` | Credencial do cofre (usuário e senha), liberada com `allow --secret`. Vence `user`/`password` e a senha da URL |
| `user`, `password` | Usuário e senha escritos no script |
| `p1`, `p2`... | Valores dos `?` do comando, em ordem e sem buraco. Número vira número (`007` continua texto), vazio vira `NULL` |
| `params` | Os mesmos valores numa lista JSON: `params='["olt-1", 3]'` |
| `op` | `query` (devolve linhas) ou `exec` (devolve linhas afetadas). Sem ele, `SELECT`, `SHOW`, `WITH`, `DESCRIBE` e `EXPLAIN` são `query` |
| `limit` | Máximo de linhas da consulta (padrão 1000, até 100000; o padrão muda com `config mysql limit=...`) |
| `timeout` | Prazo da chamada ao banco: `500ms`, `10s`, `2m` (padrão 30 s) |

| Resultado | `raw` | `structured` |
| --- | --- | --- |
| Consulta | tabela em texto (`a \| b`) | `columns`, `rows` (lista de objetos), `count`, `first` (a primeira linha) e `truncated` (passou do `limit`) |
| Gravação | `N linha(s) afetada(s)` | `affected` e `last_insert_id` |

> **Nunca cole variáveis dentro do SQL.** Use `?` com `p1`, `p2`...: o
> valor vai separado do comando e o banco não confunde dado com SQL.
> `WHERE olt = '{{ device.name }}'` deixa um nome como `x' OR '1'='1`
> virar parte do comando; `WHERE olt = ?` com `p1="{{ device.name }}"`
> não deixa.

O adapter não abre conexões sozinho (o WASM não tem sockets): ele pede ao
pongate pela função `sql`, que confere o banco na lista liberada, conecta
(TLS quando o servidor oferece) e mantém a conexão aberta até o fim da
rodada no equipamento. Datas voltam como `2026-12-21 10:00:00`, `DECIMAL`
como texto (sem perder casas), `JSON` como objeto e binário como texto.
Os testes rodam contra um MySQL 8.4 de verdade no CI. Receita pronta em
[`adapters/mysql/examples/coleta.pg`](adapters/mysql/examples/coleta.pg)
(grava uma linha por equipamento e mostra as últimas).

### Escrever um adapter

A interface é o arquivo WIT
[`crates/pongate-adapter-host/wit/adapter.wit`](crates/pongate-adapter-host/wit/adapter.wit)
(`pongate:adapter@0.1.0`): o adapter exporta `execute(request)` e pode
chamar `log`, `config`, `secret`, `http` e `sql` (MySQL/MariaDB, só para
os bancos de `permissions.db`) do pongate. Qualquer linguagem
que gere componente WASM serve; em Rust, com `wit-bindgen`. O exemplo
completo está em [`adapters/examples/texto`](adapters/examples/texto):

```toml
# pongate-adapter.toml
[adapter]
name = "texto"
version = "0.1.0"
description = "Exemplo: tratamento de texto"
pongate = ">=0.15"          # versões do pongate aceitas (semver)
wasm = "adapter.wasm"

[provides]
tags = ["texto", "eco"]
drivers = ["texto_cli"]     # drivers/texto_cli.toml

[permissions]
net = ["127.0.0.1:*"]       # host:porta; *.dominio.com:443 também vale
secrets = ["texto_token"]
# db = ["10.0.0.5:3306"]    # bancos para a função sql (host:porta)

[config.prefixo]
type = "string"             # string, integer ou boolean
default = ">> "
description = "Texto posto antes de cada linha no op=prefix"
```

```bash
rustup target add wasm32-wasip2
cd adapters/examples/texto
cargo build --release --target wasm32-wasip2
cp target/wasm32-wasip2/release/pongate_adapter_texto.wasm adapter.wasm
pongate adapter install . --yes
```

```powershell
rustup target add wasm32-wasip2
Set-Location adapters\examples\texto
cargo build --release --target wasm32-wasip2
Copy-Item target\wasm32-wasip2\release\pongate_adapter_texto.wasm adapter.wasm
pongate adapter install . --yes
```

Nomes de tag dos blocos embutidos (`ssh`, `netconf`, `transaction`...) são
recusados no manifesto, e a mesma tag em dois adapters ligados é erro na
carga até um ser desligado (ou use sempre `<adapter:tag>`).

## Arquitetura

Workspace com um crate por responsabilidade. Hoje existem:

| Crate | O que faz |
| --- | --- |
| [`pongate-core`](crates/pongate-core) | Tipos de domínio (`Device`, `Credential`, `Output`), `Secret` que nunca aparece em logs, erros e a trait `Transport` |
| [`pongate-script`](crates/pongate-script) | Parser e AST dos scripts `.pg`, com erros de linha e coluna |
| [`pongate-template`](crates/pongate-template) | Interpolação `{{ var }}` com filtros |
| [`pongate-drivers`](crates/pongate-drivers) | Drivers de fabricante em TOML e a `CliSession` (prompt, paginação, enable, config, erros) |
| [`pongate-snmp`](crates/transports/pongate-snmp) | Transporte SNMP v1/v2c com BER próprio (`get`, `get-next`, `walk`, `bulk-walk`, `set`) |
| [`pongate-ssh`](crates/transports/pongate-ssh) | Transporte SSH com PTY (senha, keyboard-interactive, chave, `known_hosts`) |
| [`pongate-netconf`](crates/transports/pongate-netconf) | Transporte NETCONF sobre SSH (framing 1.0 e 1.1, operações do RFC 6241, XML para JSON) |
| [`pongate-telnet`](crates/transports/pongate-telnet) | Transporte Telnet (negociação de opções, login `Username:`/`Password:`) usando a mesma `CliSession` do SSH |
| [`pongate-engine`](crates/pongate-engine) | Executa o script num equipamento e guarda as saídas como variáveis |
| [`pongate-store`](crates/pongate-store) | Trait `Store` (inventário e histórico) e os bancos SQLite, PostgreSQL, MySQL/MariaDB e MongoDB |
| [`pongate-schedule`](crates/pongate-schedule) | Agendamentos: script + seletor de equipamentos + cron, com paralelismo limitado |
| [`pongate-runner`](crates/pongate-runner) | Executa rodadas (script em N equipamentos, no máximo X por vez, gravando no histórico) para a CLI, o agendador e a API |
| [`pongate-auth`](crates/pongate-auth) | Chaves da API: escopos `read`/`run`/`admin`, expiração, último uso e só o hash no banco |
| [`pongate-api`](crates/pongate-api) | API REST (axum) com OpenAPI 3.1 |
| [`pongate-history`](crates/pongate-history) | Histórico de execuções: cada execução e cada passo gravados no banco, com filtros e retenção |
| [`pongate-inventory`](crates/pongate-inventory) | Equipamentos, grupos com herança, cofre de credenciais (AES-256-GCM) e import/export YAML |
| [`pongate-adapter-host`](crates/pongate-adapter-host) | Adapters: manifesto, pasta dos instalados e execução isolada no wasmtime (Component Model, interface WIT) |
| [`pongate-testkit`](crates/pongate-testkit) | Cisco IOS falso, servidores SSH, Telnet e NETCONF e agente SNMP locais para os testes (não publicado) |
| [`pongate`](bins/pongate) | O pacote dos binários: a CLI `pongate` (`validate`, `run`, `rollback`, `device`, `group`, `kind`, `credential`, `vault`, `inventory`, `schedule`, `apikey`, `history`, `adapter`, `drivers`, `databases`) e o daemon `pongated` (API REST + agendador no mesmo processo, em `src/bin/pongated.rs`) |

O desenho completo está no [PLAN.md](PLAN.md).

## Roadmap

1. **Fundação**: workspace, core, parser de scripts, CI ✅
2. **SSH CLI** com drivers `generic` e `cisco_ios`; `pongate run` funcionando ✅
3. **Inventário e cofre** de credenciais (SQLite, PostgreSQL, MySQL, MongoDB) ✅
4. **Telnet** com a mesma CLI do SSH e uso cruzado entre protocolos (v0.5) ✅
5. **NETCONF** sobre SSH com saída estruturada em JSON (v0.6) ✅
6. **SNMP** v1/v2c com `get`, `walk` e `set` e credencial por protocolo (v0.7) ✅
7. **Histórico de execuções** no banco e `pongate history` (v0.8) ✅
8. **Motor de scripts à prova de falhas**: propriedade, fuzzing, modelo e cobertura no CI (v0.9) ✅
9. **Tipos de dispositivo** (OLT, switch, roteador...) no cadastro, com tipos personalizados (v0.10) ✅
10. **Agendamentos**: script + alvos ("todas as OLTs Huawei") + cron, com no máximo N equipamentos por vez (v0.11) ✅
11. **Rollback**: `<transaction>`/`<rollback>`/`<verify>`, NETCONF na candidate com confirmed-commit, backup no histórico e `pongate rollback` (v0.14) ✅
12. **`if`/`for`** no script, `<inventory>` e mais drivers (Huawei, Juniper, MikroTik)
13. **API REST e daemon** `pongated`, com chaves por escopo e OpenAPI (v0.12) ✅
14. **Agents distribuídos** em vários servidores, com atualização automática
15. **Adapters WASM**: tags e drivers em componentes isolados, com permissões no manifesto e `pongate adapter` (v0.15) ✅; catálogo e adapter Datacom (v0.16) ✅; adapter MySQL com a função `sql` do host (v0.17) ✅
16. **Parsing** com TextFSM, regex e JSON; `<rhai>`

## Build e testes

```bash
cargo build --workspace
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
```

Os testes de banco rodam sempre no SQLite. Para rodar a mesma bateria nos
outros bancos, suba os serviços e passe as URLs:

```bash
docker run -d -p 5432:5432 -e POSTGRES_PASSWORD=pongate -e POSTGRES_DB=pongate postgres:16-alpine
docker run -d -p 3306:3306 -e MYSQL_ROOT_PASSWORD=pongate -e MYSQL_DATABASE=pongate mysql:8.4
docker run -d -p 27017:27017 mongo:7

PONGATE_TEST_POSTGRES=postgres://postgres:pongate@127.0.0.1/pongate \
PONGATE_TEST_MYSQL=mysql://root:pongate@127.0.0.1/pongate \
PONGATE_TEST_MONGODB=mongodb://127.0.0.1/pongate_test \
  cargo test -p pongate-store -p pongate-inventory --all-features
```

Requer Rust 1.95+ (conferido no CI). O CI roda em Linux, macOS e Windows,
além da checagem de MSRV, do `cargo audit` e de um job com PostgreSQL,
MySQL e MongoDB reais. Os testes de SSH sobem um
servidor SSH local que se comporta como um Cisco IOS (login, enable,
`--More--`, modo de configuração, VLANs e erros), então nenhum teste
precisa de equipamento real.

### Publicar no crates.io

Cada crate do workspace é publicado separado, e o pacote `pongate` (com os
binários `pongate` e `pongated`) depende de todos. O workflow **Publicar no
crates.io** (Actions > Run workflow, no `main`) faz isso em ordem de
dependência com `cargo publish --workspace`. Por padrão ele só ensaia
(`--dry-run`: empacota e compila cada crate sem enviar); desmarcando "Só
ensaio", publica usando o secret `CARGO_REGISTRY_TOKEN`. Para ensaiar na
sua máquina:

```bash
cargo publish --workspace --dry-run
```

A versão das dependências internas fica no `Cargo.toml` da raiz
(`pongate-core = { version = "0.19.0", path = ... }`) e sobe junto com a
versão do workspace; o workflow confere isso antes de publicar. Uma versão
publicada não pode ser trocada, só retirada (`cargo yank`).

### Como o motor de scripts é testado

| Camada | O que é testado |
| --- | --- |
| Parser | Testes de propriedade com milhares de scripts gerados: um AST aleatório escrito como texto (indentação, CRLF, comentários, Unicode, `<`/`>`/`|` nos comandos) volta igual; qualquer texto dá script ou erro com linha e coluna válidas, nunca pânico. Mais os casos de borda um a um (BOM, aninhamento de 1 milhão de níveis, 200 mil blocos) |
| Templates | Qualquer valor entra sem escape nem reinterpretação; laços gigantes e saídas enormes param com erro |
| Engine | Transporte simulado (`MockProtocol` no `pongate-testkit`) que confere o contrato de cada sessão: variáveis entre SSH, NETCONF e SNMP, `on_error`, `retry(N)`, queda e reconexão, `<wait>` aninhado, erros de template, sessões sempre fechadas, 31 execuções simultâneas. Um teste por modelo compara o engine com um modelo independente em centenas de scripts aleatórios |
| Terminal | Saída picotada em pedaços de 1 a 64 bytes (UTF-8 cortado no meio), paginação de vários fabricantes, cores e títulos ANSI, prompt mudando, conexão caindo no meio do comando |
| Fuzzing | [`fuzz/`](fuzz) com `cargo-fuzz` para o parser e os templates |

```bash
# Propriedades com mais casos (o CI usa 10 mil)
PROPTEST_CASES=10000 cargo test --release -p pongate-script --test properties

# Cobertura (o CI publica o resumo e exige no mínimo 78% das linhas)
cargo install cargo-llvm-cov
cargo llvm-cov --workspace --summary-only

# Fuzzing (Rust nightly)
cargo install cargo-fuzz
cd fuzz && cargo +nightly fuzz run parse_script -- -max_total_time=300
```

```powershell
$env:PROPTEST_CASES = "10000"; cargo test --release -p pongate-script --test properties
cargo llvm-cov --workspace --summary-only
```

## Licença

[Apache 2.0](LICENSE).
