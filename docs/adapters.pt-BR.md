# Adapters

[README](../README.pt-BR.md) · [English](adapters.md)

Adapters adicionam tags `.pg` e podem trazer drivers de CLI. O tipo do equipamento continua vindo do inventário. Adapters rodam **somente como executáveis nativos**, em processo separado, com a conta do `pongate` ou do `pongated`. **Não há sandbox.** O manifesto e as liberações da CLI definem as credenciais e listas de destinos que o Pongate envia ao processo, não os arquivos ou redes que o sistema operacional permite acessar. Instale apenas binários de fontes confiáveis. Use uma conta de serviço restrita no daemon.

## Instalar e gerenciar

O repositório pongate-adapters inclui um adapter SNMP instalável em `adapters/snmp`. O manifest usa
`127.0.0.1:161` como destino de exemplo. Antes de instalar para um equipamento, compile
o executável para a plataforma de destino e ajuste `permissions.net` no manifest ao
host e à porta UDP desejados. O worker recebe a comunidade SNMP selecionada e o destino
pela requisição do adapter, e confere o destino contra a permissão declarada.
Veja o [guia com login e cinco exemplos SNMP](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/snmp/examples/README.md).

Instale por nome a partir do [catálogo oficial](https://github.com/Pedrvisk/pongate-adapters), quando houver um pacote compatível. O índice aponta para os arquivos da release de cada plataforma. O Pongate verifica o tamanho e o SHA-256 dos arquivos antes de pedir confirmação. Se não houver pacote, ou se o download ou a verificação falhar, o Pongate interrompe a instalação. Para instalar offline, salve o manifesto como `pongate-adapter.toml` e o executável com o nome de `adapter.native` (com permissão de execução no Unix) na mesma pasta e indique a pasta ou o `pongate-adapter.toml` do pacote. **Toda instalação ou atualização exige confirmação em um terminal interativo**, inclusive offline. Não há modo de instalação sem confirmação.

Escolha um comando de instalação:

```bash
pongate adapter install mysql
# Alternativa offline, depois de preparar o pacote:
pongate adapter install ./mysql-package
```

```powershell
pongate adapter install mysql
# Alternativa offline, depois de preparar o pacote:
pongate adapter install .\mysql-package
```

Os demais comandos funcionam no Bash e no PowerShell:

```text
pongate adapter list
pongate adapter available
pongate adapter show mysql
pongate adapter config mysql
pongate adapter config mysql limit=500
pongate adapter config mysql limit=
pongate adapter allow mysql --db db.example.com:3306 --secret noc-db
pongate adapter deny mysql --db db.example.com:3306
pongate adapter disable mysql
pongate adapter enable mysql
pongate adapter remove mysql
```

`CHAVE=` restaura o padrão do manifesto. Uma atualização preserva a configuração, as liberações e o estado de ativação. `deny` remove uma liberação adicional, não uma permissão declarada no manifesto. Para ver os detalhes em JSON, use `pongate adapter show mysql --json`.

Por padrão, os adapters ficam na subpasta `adapters` da pasta de dados do usuário. Para compartilhar a pasta entre a CLI e o daemon, use `--adapters-dir` ou `PONGATE_ADAPTERS_DIR` com o mesmo caminho. Configure `--adapter-workers N` ou `PONGATE_ADAPTER_WORKERS=N` para definir o máximo de processos workers nativos concorrentes por adapter. O padrão é 4; valores permitidos vão de 1 a 64. O limite é independente para cada adapter. Reinicie o `pongated` após instalar ou alterar um adapter. `GET /api/v1/adapters` lista os adapters carregados.

`available` consulta o catálogo para a plataforma atual. Instalações WASM antigas não são carregadas nem aparecem em `list`. Instale um pacote nativo com o mesmo nome para manter a configuração salva ou use `remove NOME` para apagar a instalação.

## Datacom (DmOS)

O adapter Datacom fornece o driver de CLI `datacom_dmos` e o analisador `<datacom>` para equipamentos DmOS como DM4610, DM4615 e DM4170. Os comandos continuam sendo executados por SSH, Telnet ou NETCONF. `<datacom>` só interpreta o texto da saída.

Prepare `datacom-package` com o manifesto, o executável e `drivers/datacom_dmos.toml`. Execute na pasta que contém o clone de `pongate-adapters`:

```bash
pongate adapter install ./datacom-package
pongate device add olt-centro --host 10.0.0.20 --platform datacom_dmos \
  --kind olt --credential noc
pongate run pongate-adapters/adapters/datacom/examples/onus.pg --device olt-centro --var porta=1/1/1
```

```powershell
pongate adapter install .\datacom-package
pongate device add olt-centro --host 10.0.0.20 --platform datacom_dmos `
  --kind olt --credential noc
pongate run pongate-adapters\adapters\datacom\examples\onus.pg --device olt-centro --var porta=1/1/1
```

Crie primeiro a credencial `noc` no cofre. O driver usa `config`, `commit` e `end`. Se um comando ou o commit for recusado, ele envia `abort`. Em `<transaction>`, use `<rollback>` para desfazer os passos anteriores que deram certo. `paginate false` desativa a paginação. `--backup` captura `show running-config`.

| `<datacom op="…">` | Entrada | `structured` |
| --- | --- | --- |
| `onus` | `show interface gpon <porta> onu` | `total`, `up`, `down`, `onus`, `down_onus` |
| `onu` | `show interface gpon <porta> onu <id>` | Campos de chave e valor, sem a senha da ONU |
| `rssi` | `show interface gpon <porta> onu <id> rssi` | `rssi_dbm` (RX na OLT) |
| `alarms` | `show alarm` | `total`, `critical`, `alarms` |
| `table` | Tabela com linha separadora de traços | Linhas com chaves em `snake_case` |
| `kv` | Linhas `chave : valor` | Um objeto |

Use `from="variavel"` para ler a saída de um bloco anterior ou insira o texto no corpo da tag. `N/A` vira nulo. A variável indicada em `as` expõe o texto em `raw` e o JSON em `structured`. Se houver tags com o mesmo nome, use um nome qualificado, como `<datacom:datacom>`.

```xml
<ssh as="tabela">show interface gpon {{ porta }} onu</ssh>
<datacom op="onus" from="tabela" as="pon"/>
<log>{{ pon.structured.down }} ONU(s) fora em {{ porta }}</log>
```

Os [exemplos do Datacom](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/datacom/examples) incluem `onus.pg` (resumo da porta), `onu.pg` (detalhes e RSSI da ONU), `saude.pg` (firmware, placas e alarmes), `descricao.pg` (alteração de descrição com rollback e backup) e `netconf.pg` (consulta da configuração). Os comandos seguem o DmOS 12.6 do DM4610. Os testes usam um equipamento simulado. Valide os formatos de saída, os erros de commit e os caminhos YANG na sua versão antes de usar em produção.

## MySQL e MariaDB

Os [exemplos de MySQL](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/mysql/examples/README.md) mostram consultas, gravações e resultados estruturados.
`<mysql>` executa o SQL escrito no corpo da tag. O processo conecta diretamente por TCP, verifica a lista de destinos permitidos e usa a URL do bloco ou da configuração do adapter, não o endereço do equipamento no inventário. O [guia do adapter MySQL](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/mysql/README.md) explica como compilar ou instalar o pacote de release. Use uma conta de banco com privilégios mínimos, armazene a senha no cofre e libere apenas o destino e a credencial necessários.

Depois de instalar `mysql`, execute no Bash ou no PowerShell:

```text
pongate credential add noc-db -u collector
pongate adapter allow mysql --db db.example.com:3306 --secret noc-db
pongate adapter config mysql "url=mysql://db.example.com:3306/inventory?ssl-mode=verify_identity" credential=noc-db
```

Salve como `coleta.pg` e execute `pongate run coleta.pg --device olt-centro`, com um equipamento já cadastrado e um banco que contenha as tabelas do exemplo:

```xml
<ssh as="versao">show version</ssh>
<mysql op="exec" p1="{{ device.name }}" p2="{{ versao.raw }}" as="gravou">
  INSERT INTO coletas (equipamento, versao, quando) VALUES (?, ?, NOW())
</mysql>
<log>{{ gravou.structured.affected }} linha(s) gravada(s)</log>
<mysql p1="{{ device.name }}" as="clientes">
  SELECT nome, vlan FROM clientes WHERE olt = ? ORDER BY vlan
</mysql>
<for item="cliente" in="clientes.structured.rows">
  <log>{{ cliente.nome }}: VLAN {{ cliente.vlan }}</log>
</for>
```

**Passe os valores como parâmetros `?`.** Não interpole variáveis no texto SQL nem guarde senhas nos scripts.

| Atributo | Para que serve |
| --- | --- |
| `url` | `mysql://host[:porta]/base` ou `mariadb://…`. Porta padrão: 3306. Usa a configuração do adapter se omitido. |
| `credential` | Usuário e senha do cofre. Exige `allow --secret`. Tem precedência sobre credenciais da tag ou da URL. |
| `p1`, `p2`, … / `params` | Valores em ordem para os parâmetros `?`, ou um array JSON. Um valor numerado vazio vira `NULL`. Valores como `007` continuam como texto. |
| `op` | `query` (linhas) ou `exec` (resultado da escrita). `SELECT`, `SHOW`, `WITH`, `DESCRIBE` e `EXPLAIN` usam `query` por padrão. |
| `limit` | Limite de linhas na consulta (padrão: 1.000, máximo: 100.000). |
| `timeout` | Prazo, por exemplo `500ms`, `10s` ou `2m` (padrão: 30 s). |

Consultas retornam `columns`, `rows`, `count`, `first` e `truncated` em `structured`. Escritas retornam `affected` e `last_insert_id`. Não dependa do estado da conexão entre blocos. Reduza o resultado se ultrapassar o limite da mensagem entre processos. Veja [`coleta.pg`](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/mysql/examples/coleta.pg) para um exemplo completo.

### Benchmark histórico de MySQL (v0.18.0)

Builds de debug no Windows, MySQL 8.4.13 local, 20 execuções da CLI por implementação e carga, em ordem alternada. Cada execução abriu um processo e rodou blocos idênticos `SELECT 1 AS answer` sem histórico. Os tempos incluem a inicialização. O runtime descontinuado não é uma opção de instalação.

| Consultas por execução | WASM descontinuado, mediana / p95 | Nativo, mediana / p95 | Ganho na mediana |
| ---: | ---: | ---: | ---: |
| 1 | 4.235 / 4.460 ms | 449 / 493 ms | 9,4× |
| 50 | 4.370 / 4.631 ms | 644 / 686 ms | 6,8× |

O teste não mede builds de release, latência do daemon em regime estável nem vazão sob concorrência.

## Criar e distribuir um adapter

Para criar um adapter Rust da comunidade, consulte o [tutorial e checklist de PR](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/README.md). O PR deve incluir código, manifesto, testes, README com exemplos práticos, permissões justificadas, dependências/licenças, instruções reproduzíveis e o usuário GitHub do mantenedor responsável por compatibilidade, correções e atualizações. O workflow geral de validação roda para qualquer diretório de adapter alterado, não apenas MySQL. CI aprovado não substitui revisão nem garante manutenção futura.

Para workers em Rust, comece pelo [exemplo de eco do SDK](../crates/pongate-adapter-sdk/examples/echo.rs). O SDK fornece tipos IPC v1 e enquadramento com limite de 16 MiB por mensagem.

Empacote o `pongate-adapter.toml` junto do executável para o sistema e a arquitetura de destino. Em `[adapter]`, defina `name`, `version` (SemVer) e `description`. Em `native`, indique o nome do executável, não um caminho. Use `.exe` no Windows e permissão de execução no Unix. Declare as tags de script em `[provides]`. Veja a [implementação de MySQL](https://github.com/Pedrvisk/pongate-adapters/tree/main/adapters/mysql/) e o [protocolo do processo nativo](../PLAN.md#native-worker-protocol).

Para os transportes SSH ou Telnet existentes, um driver TOML pode bastar. Carregue drivers independentes com `--drivers-dir <diretório>`, sem instalar um executável. Para distribuir um driver com o adapter, inclua `drivers/acme_cli.toml` no pacote e declare `drivers = ["acme_cli"]` em `[provides]`. Confira com `pongate drivers` e selecione `acme_cli` como `platform` no inventário.

Publique um pacote por plataforma, com manifesto, executável e arquivos de driver. Os usuários podem instalar os arquivos a partir de uma pasta local. Envie os arquivos da release e os hashes SHA-256 ao catálogo oficial para instalação por nome. `cargo install` sozinho não registra o adapter.
