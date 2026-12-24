# Configuração

[README](../README.pt-BR.md) · [English](configuration.md)

Use SQLite no primeiro teste. Inicialize o cofre com `pongate vault init`. Cadastre credenciais e equipamentos pelo [guia inicial](getting-started.pt-BR.md). Para configurar outro banco ou compartilhar o mesmo banco entre CLI e daemon, veja [Bancos de dados](#bancos-de-dados).

## Inventário e credenciais

Equipamentos, grupos e credenciais ficam num banco; as senhas vão cifradas
para um cofre cuja chave mestra nunca entra no banco.

Os comandos básicos estão no [início rápido](getting-started.pt-BR.md#2-rodar-um-script-num-equipamento-cadastrado-caminho-recomendado).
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
| `pongate inventory export\|import` | Inventário em YAML, sem segredos, para versionar em git ([exemplo](../examples/inventory.yaml)) |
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
([exemplo](../examples/inventory.yaml)).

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
