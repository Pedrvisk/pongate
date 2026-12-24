# Adapters

[README](../README.pt-BR.md) · [English](adapters.md)

## Adapters

Adapters acrescentam tags de script e drivers de fabricante sem recompilar o
Pongate. Defina `name`, `version` (SemVer) e `description` em `[adapter]` no
manifesto `pongate-adapter.toml`. Consulte os campos com `pongate adapter show NOME --json`.

Adapters WebAssembly (`.wasm`) rodam isolados no [wasmtime](https://wasmtime.dev):

- memória própria a cada execução, com limite (64 MiB) e prazo por
  chamada (o `timeout` do bloco, 30 s por padrão), mesmo em laço infinito;
- sem disco, variáveis de ambiente ou sockets; HTTP só para os destinos de
  `permissions.net`, sem redirecionamento;
- segredos só os de `permissions.secrets`, lidos do cofre na hora (e
  mascarados no histórico como `***`);
- banco de dados só pela função `sql` do pongate e só para os bancos de
  `permissions.db`;
- pânico ou erro do adapter vira erro do bloco, nunca derruba o `pongated`.

Um adapter nativo roda como processo separado, **sem sandbox**, com as permissões
da conta que executa o Pongate. Instale apenas executáveis de fontes confiáveis.
A instalação ou atualização nativa exige confirmação interativa. `--yes` não
dispensa essa confirmação.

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

A instalação por nome consulta primeiro o [catálogo do Pongate](https://github.com/Pedrvisk/pongate-adapters).
Sem pacote compatível, usa o WASM embutido quando disponível. Falhas de download
ou integridade interrompem a instalação. Use `--bundled` para instalar offline.

```bash
pongate adapter available          # nome, versão, se já está instalado
pongate adapter install datacom --bundled
```

```powershell
pongate adapter available --json | ConvertFrom-Json | Format-Table name, version, installed, description
pongate adapter install datacom
```

| Adapter | O que traz |
| --- | --- |
| [`datacom`](../adapters/datacom) | Driver `datacom_dmos` (CLI com commit) e a tag `<datacom>`, que lê as saídas do DmOS (ONUs, alarmes, RSSI, tabelas) em JSON |
| [`mysql`](../adapters/mysql) | Tag `<mysql>`: consultas e gravações em MySQL/MariaDB a partir do script, com parâmetros, limite de linhas e senha mascarada |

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

Receitas prontas em [`adapters/datacom/examples`](../adapters/datacom/examples):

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
[`adapters/mysql/examples/coleta.pg`](../adapters/mysql/examples/coleta.pg)
(grava uma linha por equipamento e mostra as últimas).

### Escrever um adapter

A interface é o arquivo WIT
[`crates/pongate-adapter-host/wit/adapter.wit`](../crates/pongate-adapter-host/wit/adapter.wit)
(`pongate:adapter@0.1.0`): o adapter exporta `execute(request)` e pode
chamar `log`, `config`, `secret`, `http` e `sql` (MySQL/MariaDB, só para
os bancos de `permissions.db`) do pongate. Qualquer linguagem
que gere componente WASM serve; em Rust, com `wit-bindgen`. O exemplo
completo está em [`adapters/examples/texto`](../adapters/examples/texto):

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
