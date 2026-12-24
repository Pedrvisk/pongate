# Linguagem dos scripts

[README](../README.pt-BR.md) · [English](scripting.md)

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
| `<tag>` / `<adapter:tag>` | Tags dos [adapters](adapters.pt-BR.md#adapters) ligados; o nome qualificado resolve tag repetida em dois adapters |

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
  [Histórico de execuções](operations.pt-BR.md#histórico-de-execuções) e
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
  primeiro passo (veja [Backup e `pongate rollback`](operations.pt-BR.md#backup-e-pongate-rollback)).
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
