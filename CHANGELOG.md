# Changelog

Todas as mudanças relevantes do pongate. As versões valem para todos os
crates do workspace.

## [Unreleased]

## [0.17.0] - 2026-12-21

### Adicionado

- Adapter oficial `mysql` no catálogo: a tag `<mysql>` consulta e grava em
  MySQL/MariaDB a partir do script, com parâmetros `p1`, `p2`... (ou
  `params` em JSON), `limit`, `timeout` e resultado em JSON (`rows`,
  `first`, `count`, `affected`, `last_insert_id`).
- Função `sql` do host para adapters (`query` e `execute`), só para os
  bancos de `permissions.db` do manifesto; usuário e senha vêm de uma
  credencial liberada do cofre, do atributo ou da URL. Limites de 100000
  linhas, 16 MiB e 30 s por chamada.
- `pongate adapter allow|deny <nome> --db --net --secret`: o admin libera
  bancos, destinos HTTP e credenciais depois de instalar (ficam no
  `state.toml` e sobrevivem à atualização).
- Senha dentro de URL (`esquema://usuario:senha@host`) escrita no script é
  mascarada como as outras.
- `GET /api/v1/adapters` mostra `db`.
- CI: testes do adapter MySQL contra um MySQL 8.4 de verdade.

### Alterado

- A interface WIT ganhou a importação `sql` (mudança só aditiva: adapters
  já compilados continuam carregando).
- `adapters/build-catalog.sh` aceita os nomes dos adapters a copiar.

## [0.16.0] - 2026-12-21

### Adicionado

- Senhas escritas no script: o bloco `<secrets>` (igual ao `<vars>`), e
  variáveis, entradas de `<vars>`, `<set>`, `--var` e atributos com nome
  de senha (`senha`, `password`, `snmp_community`, `api_token`,
  `enable_pass`...) vão para o equipamento como estão e saem como `***` no
  terminal, no relatório `--json`, no histórico (inclusive no texto do
  script guardado), nos erros e no andamento das rodadas.
- Catálogo de adapters oficiais embutido no binário:
  `pongate adapter available` e `pongate adapter install <nome>`.
- Adapter oficial `datacom` (DmOS): driver `datacom_dmos` e a tag
  `<datacom op="onus|onu|rssi|alarms|table|kv">`, que lê as saídas do
  DmOS em JSON (sem o `Password` das ONUs), com receitas em
  `adapters/datacom/examples`.
- Drivers: `config_abort`, para equipamentos com commit: se um comando ou
  o commit falhar, descarta a configuração pendente (`abort` no DmOS) em
  vez de sair perguntando se grava.
- `pongate-testkit`: DmOS falso (`SshServerOptions.dmos`).
- CI: job que testa e compila os adapters para `wasm32-wasip2`.

### Alterado

- Corpo das tags de adapter não passa mais pela regra da CLI: um valor
  com várias linhas (a saída de outro bloco) entra inteiro.
- `Observer::event` recebe um `Masker` com os segredos da execução.

## [0.15.0] - 2026-12-21

### Adicionado

- Adapters em WebAssembly (Component Model, wasmtime 48 LTS): um adapter é
  um `.wasm` com o manifesto `pongate-adapter.toml` e traz tags de script
  (`<tag>` ou `<adapter:tag>`) e drivers de fabricante, sem recompilar o
  pongate. Interface `pongate:adapter@0.1.0` em
  `crates/pongate-adapter-host/wit/adapter.wit`.
- Isolamento: memória própria por execução com limite de 64 MiB, prazo
  por chamada (o `timeout` do bloco) que corta até laço infinito, nada de
  disco, ambiente ou sockets; HTTP só para os destinos de
  `permissions.net` (sem redirecionamento) e segredos só os de
  `permissions.secrets`, lidos da credencial de mesmo nome no cofre e
  mascarados no histórico.
- `pongate adapter install|list|show|enable|disable|config|remove`: a
  instalação mostra as permissões pedidas e pede confirmação (`--yes`
  fora de terminal), confere o componente antes e mantém configuração e
  situação numa atualização. Versão do pongate aceita por adapter
  (`pongate = ">=0.15"`), configuração tipada com padrão e obrigatória.
- `--adapters-dir` / `PONGATE_ADAPTERS_DIR` na CLI e no `pongated`
  (padrão: `adapters` na pasta de dados do usuário).
- `GET /api/v1/adapters` (escopo `read`): adapters carregados pelo
  `pongated`, sem configuração nem valores de segredo.
- Drivers dos adapters ligados em `pongate drivers` e aceitos como
  `platform` no cadastro.
- Adapter de exemplo em Rust em `adapters/examples/texto`.
- Crate `pongate-adapter-host`.

### Alterado

- MSRV: Rust 1.95 (exigido pelo wasmtime 48).

## [0.14.0] - 2026-12-21

### Adicionado

- `<transaction>` nos scripts: cada passo pode ter um `<rollback>` logo
  depois, e um `<verify>` opcional confere o resultado no fim. Se um passo
  ou o `<verify>` falha, os `<rollback>` dos passos que deram certo rodam
  do último para o primeiro, e a execução fica com o status novo
  `rolled_back` no histórico (`failed` se algum `<rollback>` falhar).
- NETCONF na candidate dentro de transações: trava `running` e
  `candidate`, manda os `edit-config` para a `candidate`, aplica com
  `commit confirmed` (`confirm_timeout`, padrão 120 s) antes do `<verify>`
  e confirma no fim; em falha, `discard-changes` ou `cancel-commit`.
- Backup da configuração no histórico antes das mudanças:
  `pongate run --backup`, `<transaction backup="true">`,
  `pongate schedule add|edit --backup` e `"backup": true` em
  `POST /api/v1/runs`. Lido por NETCONF (`get-config`) ou pelo comando
  `backup_command` do driver (`show running-config` no `cisco_ios`).
- `pongate history backup ID` imprime a configuração guardada.
- `pongate rollback ID`: mostra o diff entre o backup e o equipamento
  (`--diff` só mostra) e, confirmado (`--yes` fora de terminal), volta à
  configuração do backup por NETCONF. A restauração vira execução nova
  ligada à original, com backup do momento antes.
- `pongate history list --status rolled_back`; resultados da API e dos
  agendamentos com status `rolled_back` por equipamento.
- Trait `Transport`: `tx_begin`, `tx_prepare`, `tx_commit`, `tx_abort`,
  `backup` e `restore`, com padrão que não muda os transportes existentes.
- Workflow "Publicar no crates.io": publica todos os crates em ordem de
  dependência (`cargo publish --workspace`), com ensaio (`--dry-run`) por
  padrão.

### Alterado

- O daemon `pongated` passa a ser o segundo binário do pacote `pongate`
  (`bins/pongate/src/bin/pongated.rs`): `cargo install --path bins/pongate`
  instala os dois, e é o pacote que vai para o crates.io.
- Metadados para o crates.io em todos os crates (descrição, licença,
  repositório, palavras-chave) e versão nas dependências internas.

## [0.13.0] - 2026-12-21

### Segurança

- API: a chave com escopo `run` não manda mais script em texto livre
  (`source`) nem `host_key: accept-any`; os dois exigem `admin`. **Quebra
  compatibilidade**: clientes com chave `run` que usavam `source` precisam
  gravar o script na pasta do daemon (ou usar uma chave `admin`).
- Histórico sem segredos: senhas, enable, community e passphrases da
  credencial usada são mascarados (`***`) em comandos, saídas, variáveis e
  erros antes de gravar.
- SQLite: o arquivo do banco é criado com permissão 0600 no Unix, e um
  arquivo antigo é apertado para 0600.

### Adicionado

- Variáveis secretas: `pongate run --secret-var NOME[=VALOR]` (só o nome lê
  `PONGATE_SECRET_<NOME>` ou pergunta no terminal, sem passar pelo argv),
  `secret_vars` em `POST /runs` e o filtro `| secret` nos scripts. O valor
  entra no template e sai como `***` no histórico.
- `device_timeout` por equipamento em agendamentos (`--device-timeout`) e
  em `POST /runs`: um equipamento travado é cortado sem parar os outros.
- `--known-hosts` / `PONGATE_KNOWN_HOSTS` no `pongated`,
  `schedule daemon` e `schedule run-now`.

### Alterado

- Agendador: uma tarefa por equipamento (limitada por `max_parallel`),
  com paralelismo real; a trava do equipamento é tomada antes de contar o
  tempo.
- `pongated` + `schedule daemon` no mesmo banco não disparam em dobro: só
  um líder dispara (registro `scheduler_leader`, assumido por outro depois
  de 90 s sem renovação).
- Chaves da API: a conferência busca pelo prefixo num índice em memória em
  vez de ler todas as chaves a cada pedido.
- `pongated`: API e agendador dividem um pool só de conexões com o banco.
- Gravação de scripts pela API é atômica (arquivo temporário + rename) e
  não bloqueia o runtime; o known_hosts também é lido e gravado fora do
  runtime, uma escrita por vez.

### Corrigido

- Agendador: com o banco fora do ar, o último disparo avançava e a rodada
  se perdia; agora tenta de novo na próxima volta.
- Inventário: gravações simultâneas (ex.: remover um grupo enquanto um
  equipamento entra nele) podiam deixar referência quebrada; as gravações
  agora são serializadas.
- As travas por equipamento não acumulavam mais entradas para sempre na
  memória do daemon.

## [0.12.1] - 2026-12-20

### Corrigido

- API: com `wait: true`, o cliente desistir (timeout, proxy, Ctrl+C)
  cortava a execução no meio do bloco e deixava o histórico em `running`
  para sempre. Toda rodada da API agora roda numa tarefa própria e vai
  até o fim.
- `pongated`: o SIGTERM (`systemctl stop`, `docker stop`, `kill`) matava o
  processo na hora. Agora o SIGTERM, como o Ctrl+C, para de aceitar
  pedidos e espera as rodadas do agendador e as disparadas pela API. Ao
  subir, execuções da API desta máquina que ficaram abertas são fechadas
  como interrompidas.
- Scripts: um valor com quebra de linha virava um comando a mais no
  equipamento (ex.: `vlan` = `"10\nreload"` em `vlan {{ vlan }}`). Em
  `<ssh>`, `<telnet>` e `<snmp>` esse valor agora é recusado antes de
  qualquer envio (`| safe` libera de propósito), e em `<netconf>` o valor
  é escapado como XML.
- API: `{"devices": ["*"]}`, sugerido pela própria API, dava 404. Nome com
  `*` em `devices` agora é curinga.
- MySQL: o filtro do histórico por equipamento e script não diferenciava
  maiúsculas (`--device R1` achava `r1`). As colunas passam a
  `utf8mb4_bin`, com conversão automática de bancos antigos.
- Histórico: uma execução com muitas saídas grandes passava de 16 MB e não
  gravava no MongoDB. A execução agora fica com no máximo 8 MiB, reduzindo
  as maiores saídas (marcadas com `truncated`).
- Chaves da API: a conferência regravava o registro da chave para
  atualizar o último uso e podia desfazer uma revogação feita ao mesmo
  tempo. O último uso agora fica em `meta`, separado da chave.
- API: rodadas que falhavam antes de começar ficavam `running` para sempre
  em `/runs`, e o limite de 200 rodadas na memória deixava de valer.

### Removido

- Tipos de dispositivo registrados por adapters (`Inventory::register_kind`
  e a origem `adapter`): o tipo é só do cadastro (embutido ou
  personalizado). README e PLAN atualizados.

### Testes

- Histórico agora também roda nos quatro bancos no CI (job `databases`).

## [0.12.0] - 2026-12-20

### Adicionado

- API REST em `/api/v1` (crate `pongate-api`, axum): equipamentos, grupos,
  tipos de dispositivo e credenciais (CRUD), scripts (listar, ler, gravar
  validando, apagar, validar sem gravar), execuções (script da pasta ou
  texto, alvos por nome ou seletor, esperando o fim ou em segundo plano
  com andamento em `/runs/{batch}`), agendamentos (CRUD, próximos
  disparos, alvos atuais, rodar agora) e histórico (filtros e paginação).
- Segredos de credenciais entram pela API e nunca saem; erros internos
  respondem uma mensagem genérica e o detalhe vai para o log.
- Chaves da API: `pongate apikey create|list|show|revoke|delete`, com
  escopo `read`, `run` ou `admin`, expiração opcional (`--expires 30d`) e
  último uso. A chave aparece uma vez; o banco guarda só o SHA-256.
- Execuções disparadas pela API ficam no histórico com origem `api` e o
  nome da chave como usuário.
- Daemon `pongated`: API e agendador no mesmo processo, com a mesma trava
  por equipamento; `--listen`, `--db`, `--master-key-file`,
  `--scripts-dir`, `--no-scheduler`; confere a chave mestra ao subir e
  para com Ctrl+C esperando as rodadas em andamento.
- Especificação OpenAPI 3.1 em `/api/v1/openapi.json`.
- Crates `pongate-runner` (execução de rodadas, usada pela CLI, pelo
  agendador e pela API) e `pongate-auth` (chaves).

## [0.11.0] - 2026-12-20

### Adicionado

- Agendamentos: `pongate schedule add|edit|list|show|enable|disable|remove|run-now|daemon`.
  Um agendamento junta um script, um seletor de equipamentos e um cron; a
  cada disparo os equipamentos são escolhidos de novo no inventário.
- Seletor de equipamentos por `--kind` (tipo efetivo, com herança do
  grupo), `--platform`, `--group`, `--tag`, `--device` ou `--all`, com `*`
  nos valores (`huawei*`). Tipo, grupo e equipamento inexistentes são
  recusados no cadastro.
- Paralelismo limitado por agendamento (`--max-parallel`, padrão 3, até
  64): quando um equipamento termina, o próximo entra; falha num
  equipamento não para os outros.
- Cron de 5 ou 6 campos e `@daily`/`@hourly`, com `--timezone` opcional.
- `pongate schedule daemon`: dispara no horário, relê os agendamentos
  sozinho, pula o disparo se a rodada anterior ainda roda, não deixa dois
  agendamentos no mesmo equipamento ao mesmo tempo e espera as rodadas em
  andamento no Ctrl+C.
- Histórico: execuções agendadas com origem `schedule`, nome do
  agendamento e id da rodada (`batch`); resumo da última rodada no
  agendamento.
- Crate `pongate-schedule`; `Inventory::select` e
  `Inventory::effective_devices` (herança aplicada lendo os grupos uma vez).

## [0.10.0] - 2026-12-20

### Adicionado

- Tipos de dispositivo: todo equipamento e todo grupo podem ter um `kind`
  (roteador, switch, firewall, OLT, ONU, access point, controladora
  wireless, balanceador, BRAS, rádio, CPE, servidor, nobreak, outro). Quem
  não tem tipo próprio herda o do primeiro grupo que tiver um.
- `pongate kind list|show|add|edit|remove`: lista os tipos com quantos
  equipamentos usam cada um e cria tipos personalizados, guardados no
  banco (coleção `device_kinds`). Embutidos e de adapter são só leitura;
  tipo em uso não pode ser removido.
- Adapters podem registrar tipos novos (`Inventory::register_kind`), que
  aparecem com a origem `adapter NOME`.
- `--kind` em `device add|edit` e `group add|edit`, `--unset-kind` para
  tirar; `pongate device list --kind olt` filtra pelo tipo efetivo; coluna
  TIPO em `device list` e `group list`; tipo em `device show`.
- `{{ device.kind }}` no script (vazio quando não tem tipo) e tipo do
  equipamento gravado no histórico.
- Import/export do inventário com a lista `kinds` e o `kind` de
  equipamentos e grupos; tipo desconhecido é recusado antes de gravar.

## [0.9.0] - 2026-12-20

### Corrigido

- Parser: scripts grandes eram analisados em tempo quadrático (200 mil
  blocos levavam minutos; agora menos de 1 s).
- Parser: tags de controle aninhadas sem limite estouravam a pilha e
  derrubavam o processo; agora o limite é 64 níveis, com erro na linha.
- Parser: linhas do corpo com indentação mista (tab, espaço, espaço
  Unicode) podiam perder o conteúdo; a indentação comum agora é o maior
  prefixo igual, e nenhum caractere do comando é cortado.
- Parser: arquivo com BOM do UTF-8 (Bloco de Notas, PowerShell) era
  recusado.
- Parser: `<if>` com dois `<else/>` dava um erro confuso em outra linha.
- Engine: `<set regex>` com grupo opcional que não participou devolvia o
  trecho inteiro em vez de nulo.
- Engine: com saídas grandes e muitos blocos, as variáveis eram
  convertidas de novo a cada bloco (um script de 2 mil blocos com 5 MB de
  saída caiu de 2 min para 3 s).
- Templates: `true`/`false` saíam como `True`/`False` (quebrava XML do
  NETCONF); nulo saía `none`; a quebra de linha do fim sumia só quando o
  texto tinha `{{ }}`.
- Valores com zero à esquerda (`007`) viravam número em `<vars>`,
  `<set value>` e `--var`.
- Terminal: título de janela (`ESC]...BEL`), troca de charset (`ESC(B`),
  movimento de cursor e apagar linha (`ESC[nD`, `ESC[K`) sujavam a saída.

### Mudado

- Dentro do `<wait>`, um bloco com `on_error="continue"` que falha não
  estraga a tentativa, a não ser que seja o último.
- "Plugin" passa a se chamar **adapter** em todo o projeto
  (`BlockKind::Adapter`, PLAN e README).

### Adicionado

- `Engine::register_transport` para transportes de fora (adapters e
  testes); tags registradas passam na validação.
- `pongate_template::Context` (variáveis já convertidas) e limites de
  combustível e de tamanho de saída nos templates.
- `MockProtocol` no `pongate-testkit`: transporte programável que confere
  o contrato do `Transport`.
- Testes de propriedade (proptest) do parser, dos templates, do terminal e
  um teste por modelo do engine; casos de borda; alvos de fuzzing em
  `fuzz/`.
- CI: job de cobertura (cargo-llvm-cov, mínimo de 78% das linhas) e job
  com 10 mil casos de propriedade e fuzzing.
- PLAN: desenho do rollback (`<transaction>`, confirmed-commit, `pongate
  rollback`) e dos agents distribuídos.

## [0.8.0] - 2026-12-20

### Adicionado

- Histórico de execuções no banco (`pongate-history`), nos quatro bancos
  (SQLite, PostgreSQL, MySQL/MariaDB e MongoDB), na tabela/coleção
  `pongate_runs`. Cada execução guarda origem (`manual`, `schedule` ou
  `api`) e nome do agendamento/cliente, usuário, máquina, script (nome,
  caminho e conteúdo), equipamento, nomes das credenciais (nunca os
  segredos), variáveis de entrada, início, fim, duração, status e erro.
- Cada passo fica registrado: blocos com o que foi enviado (já com as
  variáveis), atributos, saída bruta e estruturada, erro, tentativas que
  falharam e duração; variáveis definidas, `<log>` e andamento do `<wait>`.
- `pongate run` grava a execução por padrão (status `running` no começo,
  atualizado no fim) e mostra o id. Opções `--no-history`, `--trigger`,
  `--trigger-name` e `--user`. Com `--json`, o relatório traz
  `history_id`.
- `pongate history list` (filtros `--device`, `--script`, `--status`,
  `--trigger`, `--since`, `--until`, paginação com `--limit`/`--offset`,
  `--json`), `pongate history show ID|começo-do-id|last` (`--full`,
  `--json`) e `pongate history prune --older-than 90d`.
- Trait `Store` com `insert_run`, `update_run`, `get_run`, `list_runs`,
  `count_runs` e `delete_runs_before`.
- Evento `BlockStarted` do engine traz o corpo e os atributos já com as
  variáveis aplicadas.

## [0.7.0] - 2026-12-20

### Adicionado

- Transporte SNMP (`pongate-snmp`) e blocos `<snmp>` nos scripts: v1 e
  v2c sobre UDP com codificação BER própria (sem dependência nativa).
  Operações `get`, `get-next`, `walk`, `bulk-walk` e `set` (tipos `i`, `u`,
  `c`, `t`, `s`, `x`, `a`, `o`), com `timeout`, `retries`,
  `max_repetitions` e `max_rows`.
- Saída em `x.raw` (formato do net-snmp) e `x.structured` com
  `varbinds`, `values` por OID, `value` (um só valor) e `by_index` (walk).
  `error-status` do agente vira falha com o OID; no v2c,
  `noSuchObject`/`noSuchInstance` voltam como valor `null`.
- Credencial por protocolo: `--credential-for snmp=NOME` em `device add`,
  `device edit`, `group add`, `group edit` e `run` (com
  `--unset-credential-for` no edit). Herança igual à da credencial geral;
  `device show` mostra a origem. Credencial usada só por protocolo também
  impede a remoção e conta no `credential list`.
- `pongate run --snmp-port` e `PONGATE_SNMP_COMMUNITY` para rodar
  `<snmp>` sem cofre; um script só com `<snmp>` não precisa de usuário.
- `RunInput.credentials` no engine (credencial por protocolo).
- Exemplo `examples/snmp.pg` e agente SNMP falso no `pongate-testkit`.

## [0.6.0] - 2026-12-20

### Adicionado

- Transporte NETCONF (`pongate-netconf`) e blocos `<netconf>` nos
  scripts. Roda sobre o subsistema SSH `netconf` (porta 830) com a mesma
  credencial e verificação de chave do host do SSH; troca o `<hello>`, usa
  o framing 1.1 (pedaços) quando o equipamento suporta e o 1.0
  (`]]>]]>`) quando não.
- Operações `get`, `get-config`, `edit-config`, `copy-config`,
  `delete-config`, `lock`, `unlock`, `commit` (com `confirmed` e
  `confirm_timeout`), `discard-changes`, `validate`, `capabilities` e RPC
  livre. Filtro subtree no corpo ou XPath no atributo `filter`.
- Resposta em `x.raw` (XML do `<rpc-reply>`) e em `x.structured` (JSON:
  conteúdo de `<data>` ou `{"ok": true}`), usável em templates
  (`{{ cfg.structured.interfaces.interface[0].name }}`) e no `<set/>`.
  `<rpc-error>` com severidade `error` faz o bloco falhar.
- `pongate run --netconf-port` (ou `--port netconf=830` no inventário).
  `--timeout` vale como limite de cada RPC.
- Exemplo `examples/netconf.pg`, com a saída da CLI usada no NETCONF.
- Servidor NETCONF falso no `pongate-testkit` (subsistema do servidor SSH
  falso, com `running`, `candidate`, `lock` e erros).
- `SshClient` público no `pongate-ssh`, para outros protocolos sobre SSH.

## [0.5.0] - 2026-12-20

### Adicionado

- Transporte Telnet (`pongate-telnet`) e blocos `<telnet>` nos scripts,
  com os mesmos atributos do `<ssh>` (`mode="config"`, `expect`,
  `timeout`, `as`, `on_error`). Negocia o terminal (VT100, janela 200x24),
  recusa opções desconhecidas, faz o login respondendo `Username:` e
  `Password:` (também equipamentos que pedem só a senha ou abrem direto no
  prompt), entra no `enable` e desliga a paginação pelo driver.
- Um script pode misturar `<ssh>` e `<telnet>` no mesmo equipamento: cada
  protocolo abre a sua sessão e a saída de um vira variável no outro.
  Exemplo em `examples/telnet_ssh.pg`.
- `pongate run --telnet-port` (a porta também pode vir do inventário com
  `--port telnet=2323`). `--timeout` e `--connect-timeout` valem para o
  Telnet.
- `FakeTelnetServer` no `pongate-testkit` para testar sem equipamento.

### Alterado

- `parse_duration` e o atributo `timeout` dos blocos foram para o
  `pongate-core` (`BlockRequest::timeout`), e os atributos de CLI para o
  `BlockOptions` do `pongate-drivers`, para todos os transportes usarem o
  mesmo código.

## [0.4.0] - 2026-12-20

### Adicionado

- Tag `<wait>` nos scripts, com três usos:
  - `<wait seconds="10"/>`: pausa fixa (aceita fração, ex.: `0.5`).
  - `<wait> ... </wait>` sem padrão: repete os blocos de dentro até eles
    responderem sem erro (ex.: o equipamento voltar depois de um reload).
  - `<wait until="texto">` ou `<wait regex="...">`: repete até a saída do
    último bloco (ou da variável em `from`) conter o texto ou casar com a
    regex.
  Atributos `timeout` (padrão 300 s), `interval` (padrão 5 s), `seconds`
  como espera inicial, `on_error="fail|continue"` e `as` (guarda
  `matched`, `attempts`, `duration_ms` e `raw`). Dentro do `<wait>`, erro
  de bloco vira nova tentativa (a sessão é reaberta) em vez de parar o
  script. Exemplo em `examples/wait.pg`.
- Evento `Wait` no engine; a CLI mostra cada tentativa como
  `... [linha] <wait> ...`.

### Alterado

- MSRV agora é Rust 1.94.
- SQLite, PostgreSQL e MySQL usam o `sqlx` 0.9 (o SQLite volta para o
  `sqlx`, com o SQLite embutido atualizado). Com isso o `rsa` corrigido
  entra no lugar do vulnerável e o `.cargo/audit.toml` deixou de ser
  necessário.

## [0.3.0] - 2026-12-20

### Adicionado

- `pongate-store`: camada de persistência com a trait `Store` e quatro
  bancos, cada um atrás de uma feature: SQLite (padrão, arquivo local via
  `rusqlite` com o SQLite embutido), PostgreSQL e MySQL/MariaDB (`sqlx`) e
  MongoDB (driver oficial). O banco é escolhido pela URL
  (`--db` ou `PONGATE_DB`); um caminho sem esquema é um arquivo SQLite.
  Senhas na URL são mascaradas em mensagens.
- `pongate-inventory`: equipamentos, grupos e credenciais sobre qualquer
  banco. Grupos passam credencial e variáveis para os membros (o último
  grupo vence, as variáveis do equipamento vencem as dos grupos).
  Referências conferidas: grupo ou credencial em uso não pode ser removido.
- Cofre de credenciais: segredos cifrados com AES-256-GCM, nonce aleatório
  por valor e amarrados ao nome da credencial. A chave mestra fica fora do
  banco (arquivo `master.key` com permissão 0600 ou variável
  `PONGATE_MASTER_KEY`) e uma chave diferente da original é recusada.
- Import/export do inventário em YAML, sem segredos
  (`examples/inventory.yaml`).
- CLI: `pongate vault init|status`, `pongate credential add|list|show|remove`
  (segredos só por variável de ambiente ou digitados sem eco),
  `pongate group add|edit|list|show|remove`,
  `pongate device add|edit|list|show|remove`,
  `pongate inventory import|export` e `pongate databases`.
- `pongate run script.pg --device sw01`: dados, variáveis herdadas e
  credencial vêm do inventário (`device.vars.*` no script). `--credential`
  usa uma credencial do cofre também com `--host`.
- CI com PostgreSQL, MySQL e MongoDB reais rodando a mesma bateria de
  testes do SQLite.
- `.cargo/audit.toml` ignora o RUSTSEC-2023-0071 (`rsa`, sem correção),
  que só entra pelo login do `sqlx-mysql` sem TLS.

### Alterado

- Erros da CLI saem como `erro: ...`.
- `pongate run`: `--host` deixou de ser obrigatório (use `--host` ou
  `--device`); `-u` só é exigido sem `--device`/`--credential`.

## [0.2.0] - 2026-12-20

### Adicionado

- `pongate-drivers`: drivers de fabricante em TOML (`generic` e
  `cisco_ios` embutidos, mais os do usuário via `--drivers-dir`) com regex de
  prompt, paginação, enable, modo de configuração e padrões de erro.
- `CliSession`: diálogo com CLI interativa sobre qualquer fluxo de bytes.
  Detecta o fim do comando pelo prompt, responde `--More--` sozinha, remove
  o eco, trata `\r`/backspace/ANSI, acompanha troca de hostname e
  transforma `% Invalid input` e afins em erro do bloco.
- `pongate-ssh`: transporte SSH com PTY sobre `russh`. Login por senha,
  `keyboard-interactive` e chave privada; senha de enable; verificação da
  chave do host (`accept-new`, `strict`, fingerprint fixo ou `accept-any`).
  Atributos `mode="config"`, `timeout` e `expect` no `<ssh>`.
- `pongate-template`: interpolação `{{ var }}` com filtros Jinja; variável
  indefinida é erro.
- `pongate-engine`: executa `<vars>`, `<ssh>`, `<set/>` e `<log>` em um
  equipamento, com a saída de cada bloco em `as="x"` (`x.raw`, `x.lines`,
  `x.status`, `x.duration_ms`), `on_error="fail|continue|retry(N)"` e
  eventos ao vivo. Recursos ainda não suportados são recusados antes de
  conectar.
- CLI `pongate run script.pg --host ... --platform cisco_ios` (saída legível
  ou `--json`) e `pongate drivers`.
- `pongate-testkit` (não publicado): Cisco IOS falso e servidor SSH local
  para testar tudo sem equipamento.
- Exemplo `examples/cisco_vlan.pg`.

### Alterado

- `Device` ganhou `ports` (porta por protocolo) e a trait `Transport`
  ganhou `default_port()`.
- MSRV agora é Rust 1.89 (exigido pelo `russh`).

## [0.1.0] - 2026-12-20

### Adicionado

- Workspace Cargo com `crates/` e `bins/`, lints compartilhados
  (`unsafe_code` proibido, `unwrap`/`expect` só em testes).
- `pongate-core`: `Device`, `Credential` (senha, chave SSH, SNMP v2c e v3),
  `Secret` que nunca aparece em logs, `Output`, `Error` e a trait `Transport`.
- `pongate-script`: parser dos scripts `.pg` com blocos de conteúdo cru,
  `<vars>`, `<set>`, `<if>`/`<else/>`, `<for>`, `<log>`, `<rhai>`, tags de
  plugin (`<zabbix:ack/>`) e erros com linha e coluna.
- CLI `pongate validate` para checar scripts.
- CI em Linux, macOS e Windows, MSRV, auditoria de dependências e
  workflows de release com binários para 5 plataformas.
