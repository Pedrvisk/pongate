# Script language

[README](../README.md) · [Português (Brasil)](scripting.pt-BR.md)

| Tag | What it does |
| --- | --- |
| `<ssh>` / `<telnet>` | Sends CLI commands, one per line. Attributes: `as`, `mode="config"`, `expect`, `timeout`, `on_error` |
| `<netconf>` | NETCONF operation (`op="get-config"`, `edit-config`, `commit`, `lock` ... or free RPC) with XML in the body; response in JSON |
| `<snmp>` | SNMP v1/v2c: `op="get"`, `get-next`, `walk`, `bulk-walk` or `set`, with the OIDs in the body; response in JSON |
| `<vars>` | Script variables, one per line: `nome = valor` |
| `<set/>` | Creates variable from another: `from`, `regex`, `value` |
| `<if cond>` / `<else/>` | Conditional |
| `<for item in>` | Repeat the body for each item in a list |
| `<wait>` | Pause (`seconds`) or repeat the blocks inside until they respond, optionally until the output contains text (`until`) or matches a regex (`regex`) |
| `<transaction>` | Changes that matter together: each step with its `<rollback>`, `<verify>` at the end; if something fails, it undoes everything in reverse order ([details](#transactions-and-rollback-transaction)) |
| `<log>` | Message in execution history |
| `<rhai>` | Free logic in the [Rhai](https://rhai.rs) language |
| `<tag>` / `<adapter:tag>` | Tags of connected [adapters](adapters.md#adapters); the qualified name resolves repeated tags in two adapters |

Attributes common to every block: `as`, `device`/`group`, `timeout`,
`on_error="fail|continue|retry(3)"` and `parse="regex|json|xml|textfsm:..."`. Available
variables: `device.*`, `vars.*`, `env.*`, `run.*` and the output of each block by the
name given in `as`.

The output of `<ssh as="x">` is `x.raw` (non-echoed and non-prompted text), `x.lines`,
`x.status` (`ok`/`failed`) and `x.duration_ms`. An undefined variable in the template is
an error, so a name entered incorrectly does not turn into an incomplete command on the
device.

Rules that apply to any script:

- **Raw body:** everything between `<ssh>` and `</ssh>` goes as is, including `|`, `<`,
  `>`, `&`, quotes, XML and `<!-- -->` comments. Only the indentation common to the
  lines (the largest prefix equal to spaces/tabs) and the empty lines at the ends are
  removed; no characters in the command are cut off.
- **File:** UTF-8, with or without BOM (Notepad and PowerShell write with BOM), LF or
  CRLF line break.
- **Values:** `120` becomes a number, `007` and `10.0.0.1` remain text (zero on the left
  does not disappear), in `<vars>`, `<set value>` and `--var`. In the template,
  `true`/`false` are lowercase (as NETCONF XML expects) and a null value is empty (`{%
  if x is none %}` tests).
- **Device output does not become a template:** a `{{ }}` that came within `x.raw` is
  inserted as text in the next block.
- **Adapter tags receive the text as is:** a multi-line value (the output of another
  block) goes in its entirety in the body, because the adapter is not a CLI.
- **Variable does not become a command:** in `<ssh>`, `<telnet>` and `<snmp>` each line
  is a command, so a value with a line break (or other control character) is rejected
  before any sending. Without this, the variable `vlan` being worth `"10\nreload"` (via
  `--var` or via the API) in `vlan {{ vlan }}` would send a `reload` to the device. When
  the value has multiple lines on purpose (a config mounted before, for example), use `|
  safe`. The line breaks in the script itself and in `{% for %}` remain valid.
- **XML escaped in NETCONF:** in `<netconf>`, `&`, `<`, `>` and quotes of a value become
  entities (`&lt;` ...), so a description with `</config>` does not change the RPC. To
  insert a ready-made piece of XML, use `| safe`.
- **Secret outside the history:** `{{ community | secret }}` sends the value as it is
  and exchanges it for `***` in the history (see [Execution history](operations.md#execution-history)
  and [passwords in script](#passwords-in-scripts)).
- **Limits:** up to 64 control tags (`<if>`, `<for>`, `<wait>`, `<transaction>`) one
  inside the other; a template that goes into a giant loop or generates more than 16 MiB
  stops with an error, instead of stopping execution.

> In this version, the engine executes `<vars>`, `<ssh>`, `<telnet>`, `<netconf>`,
> `<snmp>`, `<set/>`, `<wait>`, `<transaction>`, `<log>` and the tags of the adapters
> connected to one device at a time. Scripts with `<if>`, `<for>`, `<rhai>`, adapter
> tags not yet installed or `device`/`group` are rejected with the exact line before any
> connection.

### Passwords in scripts

Any password can be written in the script itself: it goes to the device as it is, but
comes out as `***` in the terminal, in the `--json` report, in the history (including in
the text of the saved script), in errors and in API responses. Valid for all tags
(`<ssh>`, `<telnet>`, `<netconf>`, `<snmp>` and adapters). pongate recognizes the
password in three ways:

| As | Example |
| --- | --- |
| `<secrets>` block (same as `<vars>`, all secret) | `<secrets>`<br>`  api = Tok3n-abc`<br>`</secrets>` |
| Password name in `<vars>`, `<set>`, `--var` or block attribute | `senha`, `password`, `snmp_community`, `api_token`, `enable_pass`, `passphrase`, `private_key`... |
| Filter `| secret` | `{{ valor | secret }}` |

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

The vault (`pongate credential add`) remains the safest place: the password is not in
the script file, in Git or in backups. The device login password always comes from the
vault (or from `-u` + `PONGATE_PASSWORD`); passwords in the script are what the script
sets or uses for. The password within a URL (`mysql://usuario:senha@host/base`,
`https://usuario:senha@...`) is also recognized and masked. Values with less than 3
characters are only masked by the variable name, not within the texts.

### Telnet: `<telnet>`

Old device (or those without SSH enabled) are accessed via Telnet with the same
attributes and the same driver as `<ssh>`: `mode="config"`, `expect`, `timeout`, `as`
and `on_error`. The pongate negotiates the terminal (VT100, window 200x24), answers the
questions `Username:` and `Password:` with the device credential (username and password;
SSH key is not used for Telnet), enters `enable` if the credential has this password and
turns off paging. Refused login becomes an authentication error, and devices that only
ask for the password or that open at the prompt also work.

```xml
<!-- examples/telnet_ssh.pg: reads the model via SSH and creates the VLAN via Telnet -->
<ssh as="ver">show version</ssh>
<set var="model" from="ver" regex="Model number\s*:\s*(\S+)" />

<telnet as="cfg" mode="config">
  vlan {{ vlan }}
   name {{ model | replace("-", "_") }}
</telnet>

<telnet as="vlans">show vlan brief</telnet>
```

Each protocol opens its session the first time it appears and maintains it until the end
of the script. The port comes from the registry (`--port telnet=2323` in `pongate device
add`) or from `--telnet-port` in `pongate run`.

**Linux / macOS:**

```bash
pongate device add sw-antigo --host 10.0.0.9 --platform cisco_ios --credential noc --port telnet=23
pongate run examples/telnet_ssh.pg --device sw-antigo --var vlan=120

# No registration
export PONGATE_PASSWORD='minha-senha'
pongate run examples/telnet_ssh.pg --host 10.0.0.9 --platform cisco_ios -u admin --telnet-port 23
```

**Windows (PowerShell):**

```powershell
pongate device add sw-antigo --host 10.0.0.9 --platform cisco_ios --credential noc --port telnet=23
pongate run examples/telnet_ssh.pg --device sw-antigo --var vlan=120

# No registration
$env:PONGATE_PASSWORD = 'minha-senha'
pongate run examples/telnet_ssh.pg --host 10.0.0.9 --platform cisco_ios -u admin --telnet-port 23
```

> Telnet does not encrypt anything: username, password and commands pass in plain text
> over the network. Use only on an isolated management network and prefer SSH whenever
> the device supports it.

### NETCONF: `<netconf>`

NETCONF runs over SSH (subsystem `netconf`, port 830) with the same credential and host
key verification as `<ssh>`. The pongate exchanges the `<hello>`, uses NETCONF 1.1
framing when the device supports it (and 1.0 when not), and each block becomes a
`<rpc>`. The answer comes in two formats:

- `x.raw`: `<rpc-reply>` in XML, as the device ordered;
- `x.structured`: the response in JSON. In `get` and `get-config` it is the content of
  `<data>`; in operations that only confirm, `{"ok": true}`.

A `<rpc-error>` with severity `error` causes the block to fail (with
`on_error="continue"` the error is in `x.error`); warnings are ignored.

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

<!-- The JSON of the response directly in the template and <set/> -->
<set var="hostname" from="cfg.structured.system.hostname" />
<ssh mode="config">
  interface {{ cfg.structured.interfaces.interface[0].name }}
   shutdown
</ssh>
```

| `op` | Block body | Attributes |
| --- | --- | --- |
| `get` | subtree filter (optional) | `filter="xpath"` |
| `get-config` | subtree filter (optional) | `source` (default `running`), `filter` |
| `edit-config` | the configuration (with or without `<config>`) | `target` (default `running`), `default_operation`, `test_option`, `error_option` |
| `copy-config` | - | `source` (default `running`), `target` (default `startup`) |
| `delete-config` | - | `target` (default `startup`) |
| `lock` / `unlock` | - | `target` (default `running`) |
| `commit` | - | `confirmed="true"`, `confirm_timeout` (seconds) |
| `discard-changes` | - | - |
| `validate` | - | `source` (default `candidate`) |
| `capabilities` | - | sends nothing: returns `session_id` and the capabilities of `<hello>` |
| `rpc` (default without `op`) | the operation in XML, as it goes inside `<rpc>` | - |

How XML becomes JSON: the namespace prefix leaves the name (`nc:data` becomes `data`),
an element with only text becomes a string (values do not become a number, so as not
to lose leading zeros), an empty element becomes `null`, repeated names become a list
and attributes appear as `"@nome"`. Variables placed within the XML must pass through
the `escape` filter when they can have `&`, `<` or `>`.

**Linux / macOS:**

```bash
pongate device add r1 --host 10.0.0.1 --platform cisco_ios --credential noc --port netconf=830
pongate run examples/netconf.pg --device r1 --var iface=GigabitEthernet2

# No registration
export PONGATE_PASSWORD='minha-senha'
pongate run examples/netconf.pg --host 10.0.0.1 --platform cisco_ios -u admin --netconf-port 830
```

**Windows (PowerShell):**

```powershell
pongate device add r1 --host 10.0.0.1 --platform cisco_ios --credential noc --port netconf=830
pongate run examples/netconf.pg --device r1 --var iface=GigabitEthernet2

# No registration
$env:PONGATE_PASSWORD = 'minha-senha'
pongate run examples/netconf.pg --host 10.0.0.1 --platform cisco_ios -u admin --netconf-port 830
```

### SNMP: `<snmp>`

SNMP v1 and v2c over UDP (port 161), implemented in pongate itself (without native
libraries). The body has one numeric OID per line; in `set`, each line is `OID TIPO
VALOR`, with the net-snmp types: `i` (integer), `u` (Gauge32), `c` (Counter32), `t`
(Timeticks), `s` (text), `x` (hexa), `a` (IPv4) and `o` (OID).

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

| Attribute | Standard | Purpose |
| --- | --- | --- |
| `op` | `get` | `get`, `get-next`, `walk`, `bulk-walk` (v2c, faster) or `set` |
| `version` | `2c` | `1` or `2c` (SNMPv3 not yet) |
| `timeout` | 5 s | Waits for response on each attempt (`500ms`, `5s`...) |
| `retries` | 2 | New attempts when the response does not arrive (UDP loses packet) |
| `max_repetitions` | 10 | Lines per order in `bulk-walk` |
| `max_rows` | 10000 | Line limit of a walk |

The output is in `x.raw`, one line per value in the net-snmp format (`1.3.6.1.2.1.1.5.0
= STRING: "R1"`), and in `x.structured`:

| Field | What has |
| --- | --- |
| `varbinds` | List with `oid`, `type` (`INTEGER`, `STRING`, `Hex-STRING`, `Counter64`, `Timeticks` ...) and `value`; on the walk too `index` |
| `values` | Value per OID: `x.structured.values["1.3.6.1.2.1.1.5.0"]` |
| `value` | The value, when the block returns a single |
| `by_index` | In the walk, value per table index: `ifaces.structured.by_index["2"]` |

Numbers (counters, integers, timeticks) become numbers in JSON; text that is not
printable (MAC, for example) becomes hexa (`00 1A 2B 3C 4D 02`). In v2c, an OID that
does not exist returns with type `noSuchObject`/`noSuchInstance` and value `null`; in v1
this is an error. Agent `error-status` (`noAccess`, `notWritable` ...) causes the block
to fail with the OID that caused the error. Wrong community has no answer: the block
fails due to timeout.

**Credential by protocol.** The community is in the vault as credential `snmp-community`
and is linked to the `snmp` protocol with `--credential-for`, on the device or group
(the device wins, then the first group that has it). The other protocols continue to use
the general credential. Without its own credential, the `<snmp>` uses the general one,
so an SNMP-only device can have the community as its main credential.

**Linux / macOS:**

```bash
# The community is requested in the terminal (or comes from PONGATE_SNMP_COMMUNITY)
pongate credential add snmp-rw --type snmp-community

# Valid for all device in the group
pongate group edit core --credential-for snmp=snmp-rw
# ... ou só para um equipamento
pongate device edit r1 --credential-for snmp=snmp-rw --port snmp=161

pongate run examples/snmp.pg --device r1

# No registration: just the community, for a script that only uses <snmp>
export PONGATE_SNMP_COMMUNITY='public'
pongate run consulta.pg --host 10.0.0.1
```

**Windows (PowerShell):**

```powershell
pongate credential add snmp-rw --type snmp-community
pongate group edit core --credential-for snmp=snmp-rw
pongate device edit r1 --credential-for snmp=snmp-rw --port snmp=161

pongate run examples/snmp.pg --device r1

# No registration
$env:PONGATE_SNMP_COMMUNITY = 'public'
pongate run consulta.pg --host 10.0.0.1
```

> In SNMP v1/v2c the community passes in plain text over the network. Prefer a read-only
> community and restrict access via ACL on the device.

### Waiting for a response: `<wait>`

```xml
<!-- Fixed pause -->
<wait seconds="10"/>

<!-- No pattern: repeats until the block responds without error (e.g. after a reload) -->
<wait seconds="60" interval="10" timeout="600">
  <ssh>show clock</ssh>
</wait>

<!-- With text (or regex="...") in the output of the last block -->
<wait until="Success rate is 100 percent" timeout="120" as="ping">
  <ssh>ping 10.0.0.254</ssh>
</wait>
```

| Attribute | Standard | Purpose |
| --- | --- | --- |
| `seconds` | - | Fixed pause; with blocks inside, it's the wait before the first attempt |
| `until` | - | Text that the output needs to contain (optional) |
| `regex` | - | Regex that the output needs to match (optional, instead of `until`) |
| `from` | last block | Variable to check instead of the output of the last block |
| `interval` | 5 | Seconds between attempts |
| `timeout` | 300 | Maximum time; when exhausted, the script stops |
| `on_error` | `fail` | `continue` follows the script even without the condition |
| `as` | - | Guards `matched`, `attempts`, `duration_ms` and `raw` |

Within `<wait>`, a block that fails (invalid command, connection refused, timeout) does
not stop the script: it counts as an attempt and the session is reopened the next time.
A block with `on_error="continue"` that fails does not ruin the attempt, unless it is
the last one (it is its output that `<wait>` checks). All tenses accept fraction and
template (`timeout="{{ vars.limite }}"`).

### Transactions and rollback: `<transaction>`

A `<transaction>` groups changes that apply together. Each step can have a `<rollback>`
right after it, which undoes it. If any step fails (command refused, crash, timeout,
`<wait>` exhausted), pongate runs the `<rollback>` of the steps that had already
succeeded, **from the last to the first**, and the execution has the status
`rolled_back` in the history.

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

  <!-- Wheel after changes; if it fails, everything comes back -->
  <verify>
    <wait until="active" timeout="60">
      <ssh>show vlan id {{ vlan }}</ssh>
    </wait>
  </verify>
</transaction>
```

- `<rollback>` comes right after the step he undoes; step without `<rollback>` has no
  undo. The `<rollback>` of the failed step does not run (he did not apply it), nor does
  the one of a step with `on_error="continue"` that failed.
- `<verify>` (optional, always at the end) checks the result with the changes already
  applied. If it fails, the transaction rolls back.
- A `<rollback>` that fails not for others: everyone is tried, and the execution remains
  `failed` with the list of what did not return.
- `backup="true"` saves the configuration in use in the history before the first step
  (see [Backup and `pongate rollback`](operations.md#backup-and-pongate-rollback)).
- There cannot be `<transaction>` within another nor within `<wait>`.

**NETCONF in the candidate.** On a device with `:candidate`, the transaction's `<netconf
op="edit-config">` (without `target`) go to `candidate` and do not need `<rollback>`:
pongate locks `running` and `candidate`, applies with `commit confirmed` before
`<verify>` and only confirms at the end. If something fails, it discards
(`discard-changes`) or uncommits (`cancel-commit`). If pongate falls in the middle, the
device itself returns by itself when the deadline expires.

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

| Attribute | Standard | Purpose |
| --- | --- | --- |
| `backup` | `false` | `true` saves the configuration in use in the history before the first step |
| `confirm_timeout` | 120 | Seconds that the NETCONF device waits for confirmation before returning alone (1 to 86400) |

Without `:confirmed-commit`, the commit happens before `<verify>` and, if it fails, the
`<rollback>` written for the NETCONF steps are valid. Within the transaction,
`op="commit"`, `discard-changes`, `cancel-commit`, `lock` and `unlock` are declined (the
transaction takes care of them).
