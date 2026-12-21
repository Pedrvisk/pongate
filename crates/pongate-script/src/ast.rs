use std::collections::BTreeMap;

use serde::Serialize;

/// Atributos de uma tag, em ordem alfabética (deixa a saída determinística).
pub type Attrs = BTreeMap<String, String>;

/// Script inteiro, já analisado.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Script {
    pub nodes: Vec<Node>,
}

impl Script {
    /// Percorre todos os blocos de protocolo, inclusive os que estão dentro
    /// de `<if>` e `<for>`. Útil para validar tags de adapter, por exemplo.
    pub fn blocks(&self) -> Vec<&Block> {
        fn walk<'a>(nodes: &'a [Node], out: &mut Vec<&'a Block>) {
            for node in nodes {
                match node {
                    Node::Block(b) => out.push(b),
                    Node::If(n) => {
                        walk(&n.then, out);
                        walk(&n.otherwise, out);
                    }
                    Node::For(n) => walk(&n.body, out),
                    Node::Wait(n) => walk(&n.body, out),
                    Node::Transaction(n) => {
                        for step in &n.steps {
                            walk(std::slice::from_ref(&step.node), out);
                            walk(&step.rollback, out);
                        }
                        walk(&n.verify, out);
                    }
                    _ => {}
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.nodes, &mut out);
        out
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "node", rename_all = "snake_case")]
pub enum Node {
    /// Bloco de protocolo: `<ssh>`, `<netconf>`, `<zabbix:ack>` ...
    Block(Block),
    /// `<vars>` com linhas `chave = valor`. Em `<secrets>` (`secret`), os
    /// valores são mascarados no histórico, nos logs e nos erros.
    Vars {
        line: usize,
        vars: Vec<(String, String)>,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        secret: bool,
    },
    /// `<set var="x" from="y" regex="..."/>`
    Set(SetNode),
    /// `<if cond="..."> ... <else/> ... </if>`
    If(IfNode),
    /// `<for item="i" in="lista"> ... </for>`
    For(ForNode),
    /// `<wait seconds="10"/>` ou `<wait until="texto"> ... </wait>`: pausa
    /// fixa e/ou repete o corpo até ele responder (e a saída conter o
    /// texto ou casar com a regex).
    Wait(WaitNode),
    /// `<transaction>`: passos com `<rollback>` opcional e um `<verify>`
    /// opcional no fim. Se algo falha, o que já foi feito é desfeito.
    Transaction(TransactionNode),
    /// `<log>texto com {{ variaveis }}</log>`
    Log { line: usize, message: String },
    /// `<rhai>codigo</rhai>` executado no interpretador Rhai.
    Rhai { line: usize, code: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Block {
    pub kind: BlockKind,
    pub attrs: Attrs,
    /// Conteúdo sem a indentação comum e sem linhas vazias nas pontas.
    pub body: String,
    /// Linha (começando em 1) onde a tag abre.
    pub line: usize,
}

impl Block {
    /// Nome da variável que recebe a saída (`as="..."`), se houver.
    pub fn output_var(&self) -> Option<&str> {
        self.attrs.get("as").map(String::as_str)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BlockKind {
    Ssh,
    Telnet,
    Netconf,
    Snmp,
    /// Qualquer outra tag é tratada como bloco de adapter. Se existe um adapter
    /// com esse nome é verificado depois, na validação contra o registry.
    Adapter(String),
}

impl BlockKind {
    pub fn from_tag(name: &str) -> Self {
        match name {
            "ssh" => Self::Ssh,
            "telnet" => Self::Telnet,
            "netconf" => Self::Netconf,
            "snmp" => Self::Snmp,
            other => Self::Adapter(other.to_owned()),
        }
    }

    pub fn tag(&self) -> &str {
        match self {
            Self::Ssh => "ssh",
            Self::Telnet => "telnet",
            Self::Netconf => "netconf",
            Self::Snmp => "snmp",
            Self::Adapter(name) => name,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetNode {
    pub var: String,
    pub attrs: Attrs,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct IfNode {
    pub cond: String,
    pub then: Vec<Node>,
    pub otherwise: Vec<Node>,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ForNode {
    pub item: String,
    pub iter: String,
    pub body: Vec<Node>,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct WaitNode {
    /// `seconds`, `until`, `regex`, `from`, `timeout`, `interval`, `as`,
    /// `on_error`.
    pub attrs: Attrs,
    /// Blocos repetidos até a condição valer. Vazio = só pausa.
    pub body: Vec<Node>,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TransactionNode {
    /// `backup`, `confirm_timeout`.
    pub attrs: Attrs,
    /// Passos na ordem, cada um com o seu desfazer.
    pub steps: Vec<TxStep>,
    /// Passos de verificação, rodados depois das mudanças aplicadas (no
    /// NETCONF, com o `commit confirmed` ainda pendente).
    pub verify: Vec<Node>,
    pub line: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TxStep {
    pub node: Node,
    /// Conteúdo do `<rollback>` logo depois do passo (vazio = sem desfazer).
    pub rollback: Vec<Node>,
    /// Linha do `<rollback>`, quando há.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rollback_line: Option<usize>,
}
