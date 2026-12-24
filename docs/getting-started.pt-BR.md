# Início rápido

[README](../README.pt-BR.md) · [English](getting-started.md)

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
[Inventário e credenciais](configuration.pt-BR.md#inventário-e-credenciais).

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
| `--backup` | Guarda a configuração em uso no histórico antes do primeiro bloco (volta com [`pongate rollback`](operations.pt-BR.md#backup-e-pongate-rollback)) |
| `--no-history` | Não grava esta execução no [histórico](operations.pt-BR.md#histórico-de-execuções) |
| `--trigger`, `--trigger-name` | Origem gravada no histórico: `manual` (padrão), `schedule` ou `api`, e o nome do agendamento ou cliente |
| `--user` | Usuário gravado no histórico (padrão: o do sistema) |
