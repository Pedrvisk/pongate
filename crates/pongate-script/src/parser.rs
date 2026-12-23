use crate::ast::{
    Attrs, Block, BlockKind, ForNode, IfNode, Node, Script, SetNode, TransactionNode, TxStep,
    WaitNode,
};
use crate::error::ParseError;

/// Quantos `<if>`, `<for>` e `<wait>` podem ficar um dentro do outro. Bem
/// acima de qualquer script real; evita estourar a pilha com arquivo
/// malformado ou malicioso.
pub const MAX_DEPTH: usize = 64;

/// Analisa o texto de um script `.pg`.
pub fn parse(source: &str) -> Result<Script, ParseError> {
    // Editores no Windows (Bloco de Notas, PowerShell) gravam o BOM do UTF-8
    // no começo do arquivo. Ele vira espaço para as colunas baterem.
    let (src, bom) = match source.strip_prefix('\u{feff}') {
        Some(rest) => (rest, true),
        None => (source, false),
    };
    let mut line_starts = vec![0];
    line_starts.extend(src.match_indices('\n').map(|(i, _)| i + 1));
    let mut parser = Parser {
        src,
        pos: 0,
        depth: 0,
        line_starts,
        bom,
        in_transaction: false,
    };
    let (nodes, end) = parser.nodes(None)?;
    debug_assert!(matches!(end, End::Eof));
    Ok(Script { nodes })
}

/// Como uma lista de nós terminou.
enum End {
    Eof,
    /// Encontrou `</nome>` da tag que estava aberta.
    Close,
    /// Encontrou `<else/>` dentro de um `<if>`.
    Else,
}

/// Tag de abertura já lida: `<nome attr="v" ...>` ou `<nome .../>`.
struct OpenTag {
    name: String,
    attrs: Attrs,
    self_closing: bool,
    /// Posição do `<`, para mensagens de erro.
    start: usize,
}

struct Parser<'a> {
    src: &'a str,
    pos: usize,
    /// Profundidade atual de tags de controle.
    depth: usize,
    /// Posição onde cada linha começa, para achar a linha em O(log n).
    line_starts: Vec<usize>,
    /// O arquivo começava com BOM (já removido de `src`).
    bom: bool,
    /// Dentro de um `<transaction>` (não pode haver outro dentro).
    in_transaction: bool,
}

impl Parser<'_> {
    /// Lê nós até o fim do arquivo (`parent = None`) ou até `</parent>`.
    fn nodes(&mut self, parent: Option<&str>) -> Result<(Vec<Node>, End), ParseError> {
        let mut nodes = Vec::new();
        loop {
            self.skip_ws();
            let rest = self.rest();

            if rest.is_empty() {
                return match parent {
                    None => Ok((nodes, End::Eof)),
                    Some(name) => {
                        Err(self.error_at(self.pos, format!("missing closing tag for <{name}>")))
                    }
                };
            }

            if rest.starts_with("<!--") {
                self.skip_comment()?;
                continue;
            }

            if rest.starts_with("</") {
                let start = self.pos;
                self.pos += 2;
                let name = self.ident()?;
                self.skip_ws();
                self.expect('>')?;
                return match parent {
                    Some(p) if p == name => Ok((nodes, End::Close)),
                    Some(p) => {
                        Err(self.error_at(start, format!("expected </{p}>, found </{name}>")))
                    }
                    None => Err(self.error_at(start, format!("</{name}> has no opening tag"))),
                };
            }

            if !rest.starts_with('<') {
                return Err(self.error_at(
                    self.pos,
                    "unexpected text outside a tag; put commands inside <ssh>, <telnet>, or another block",
                ));
            }

            let tag = self.open_tag()?;
            if tag.name == "else" {
                if parent != Some("if") || !tag.self_closing {
                    return Err(self.error_at(tag.start, "<else/> is only allowed inside <if>"));
                }
                return Ok((nodes, End::Else));
            }
            if matches!(tag.name.as_str(), "rollback" | "verify") {
                return Err(self.error_at(
                    tag.start,
                    format!(
                        "<{}> is only allowed directly inside <transaction>",
                        tag.name
                    ),
                ));
            }
            nodes.push(self.node(tag)?);
        }
    }

    /// Nós filhos de uma tag de controle, contando a profundidade.
    fn children(&mut self, tag: &OpenTag) -> Result<(Vec<Node>, End), ParseError> {
        if self.depth >= MAX_DEPTH {
            return Err(self.error_at(
                tag.start,
                format!("control tags nested too deeply (maximum depth: {MAX_DEPTH})"),
            ));
        }
        self.depth += 1;
        let result = self.nodes(Some(tag.name.as_str()));
        self.depth -= 1;
        result
    }

    /// Transforma uma tag de abertura no nó correspondente.
    fn node(&mut self, tag: OpenTag) -> Result<Node, ParseError> {
        let line = self.line_of(tag.start);
        match tag.name.as_str() {
            "if" => {
                let cond = self.required(&tag, "cond")?;
                self.require_children(&tag)?;
                let (then, end) = self.children(&tag)?;
                let otherwise = match end {
                    End::Else => {
                        let else_at = self.pos;
                        let (otherwise, end) = self.children(&tag)?;
                        if matches!(end, End::Else) {
                            // `self.pos` está logo depois do segundo `<else/>`.
                            let second = self.src[..self.pos].rfind("<else").unwrap_or(else_at);
                            return Err(self.error_at(second, "<if> has more than one <else/>"));
                        }
                        otherwise
                    }
                    _ => Vec::new(),
                };
                Ok(Node::If(IfNode {
                    cond,
                    then,
                    otherwise,
                    line,
                }))
            }
            "for" => {
                let item = self.required(&tag, "item")?;
                let iter = self.required(&tag, "in")?;
                self.require_children(&tag)?;
                let (body, _) = self.children(&tag)?;
                Ok(Node::For(ForNode {
                    item,
                    iter,
                    body,
                    line,
                }))
            }
            "wait" => {
                if tag.attrs.contains_key("until") && tag.attrs.contains_key("regex") {
                    return Err(self.error_at(
                        tag.start,
                        "<wait> accepts `until` (text) or `regex`, not both",
                    ));
                }
                let body = if tag.self_closing {
                    if !tag.attrs.contains_key("seconds") {
                        return Err(self.error_at(
                            tag.start,
                            "<wait/> without a body requires `seconds`; to wait for output, nest the blocks: <wait until=\"...\">...</wait>",
                        ));
                    }
                    for attr in ["until", "regex", "from", "timeout", "interval"] {
                        if tag.attrs.contains_key(attr) {
                            return Err(self.error_at(
                                tag.start,
                                format!("`{attr}` requires a <wait> with a body"),
                            ));
                        }
                    }
                    Vec::new()
                } else {
                    let (body, _) = self.children(&tag)?;
                    if body.is_empty() {
                        return Err(self.error_at(
                            tag.start,
                            "empty <wait>: use <wait seconds=\"N\"/> to pause",
                        ));
                    }
                    body
                };
                Ok(Node::Wait(WaitNode {
                    attrs: tag.attrs,
                    body,
                    line,
                }))
            }
            "transaction" => self.transaction(tag, line),
            "set" => {
                let var = self.required(&tag, "var")?;
                if !tag.self_closing {
                    return Err(self.error_at(tag.start, "<set> must be self-closing: <set ... />"));
                }
                let mut attrs = tag.attrs;
                attrs.remove("var");
                Ok(Node::Set(SetNode { var, attrs, line }))
            }
            "vars" | "secrets" => {
                // Usa o texto sem dedent para o número da linha bater no erro.
                let text = self.raw_text(&tag)?;
                let vars = parse_vars(text).map_err(|(offset, msg)| {
                    let mut err = self.error_at(tag.start, msg);
                    err.line += offset;
                    err.column = 1;
                    err
                })?;
                Ok(Node::Vars {
                    line,
                    vars,
                    secret: tag.name == "secrets",
                })
            }
            "log" => Ok(Node::Log {
                line,
                message: self.raw_body(&tag)?,
            }),
            "rhai" => Ok(Node::Rhai {
                line,
                code: self.raw_body(&tag)?,
            }),
            _ => {
                let body = self.raw_body(&tag)?;
                Ok(Node::Block(Block {
                    kind: BlockKind::from_tag(&tag.name),
                    attrs: tag.attrs,
                    body,
                    line,
                }))
            }
        }
    }

    /// Conteúdo de um `<transaction>`: passos, cada um com um `<rollback>`
    /// opcional logo depois, e um `<verify>` opcional no fim.
    fn transaction(&mut self, tag: OpenTag, line: usize) -> Result<Node, ParseError> {
        if self.in_transaction {
            return Err(self.error_at(
                tag.start,
                "<transaction> cannot be nested inside another <transaction>",
            ));
        }
        self.require_children(&tag)?;
        if self.depth >= MAX_DEPTH {
            return Err(self.error_at(
                tag.start,
                format!("control tags nested too deeply (maximum depth: {MAX_DEPTH})"),
            ));
        }
        self.depth += 1;
        self.in_transaction = true;
        let result = self.transaction_body();
        self.in_transaction = false;
        self.depth -= 1;
        let (steps, verify) = result?;
        if steps.is_empty() {
            return Err(self.error_at(tag.start, "<transaction> has no steps"));
        }
        Ok(Node::Transaction(TransactionNode {
            attrs: tag.attrs,
            steps,
            verify,
            line,
        }))
    }

    fn transaction_body(&mut self) -> Result<(Vec<TxStep>, Vec<Node>), ParseError> {
        let mut steps: Vec<TxStep> = Vec::new();
        let mut verify: Option<Vec<Node>> = None;
        loop {
            self.skip_ws();
            let rest = self.rest();
            if rest.is_empty() {
                return Err(self.error_at(self.pos, "missing closing tag for <transaction>"));
            }
            if rest.starts_with("<!--") {
                self.skip_comment()?;
                continue;
            }
            if rest.starts_with("</") {
                let start = self.pos;
                self.pos += 2;
                let name = self.ident()?;
                self.skip_ws();
                self.expect('>')?;
                if name != "transaction" {
                    return Err(
                        self.error_at(start, format!("expected </transaction>, found </{name}>"))
                    );
                }
                return Ok((steps, verify.unwrap_or_default()));
            }
            if !rest.starts_with('<') {
                return Err(self.error_at(
                    self.pos,
                    "unexpected text outside a tag; put commands inside <ssh>, <telnet>, or another block",
                ));
            }
            let tag = self.open_tag()?;
            if verify.is_some() {
                return Err(
                    self.error_at(tag.start, "<verify> must be the last item in <transaction>")
                );
            }
            match tag.name.as_str() {
                "rollback" => {
                    self.require_children(&tag)?;
                    let line = self.line_of(tag.start);
                    let (body, _) = self.children(&tag)?;
                    let Some(step) = steps.last_mut() else {
                        return Err(self.error_at(
                            tag.start,
                            "<rollback> must immediately follow the step it undoes",
                        ));
                    };
                    if step.rollback_line.is_some() {
                        return Err(self.error_at(
                            tag.start,
                            "consecutive <rollback> blocks: each step allows only one",
                        ));
                    }
                    if body.is_empty() {
                        return Err(self.error_at(tag.start, "empty <rollback>"));
                    }
                    step.rollback = body;
                    step.rollback_line = Some(line);
                }
                "verify" => {
                    self.require_children(&tag)?;
                    let (body, _) = self.children(&tag)?;
                    verify = Some(body);
                }
                "else" => {
                    return Err(self.error_at(tag.start, "<else/> is only allowed inside <if>"));
                }
                _ => {
                    let node = self.node(tag)?;
                    steps.push(TxStep {
                        node,
                        rollback: Vec::new(),
                        rollback_line: None,
                    });
                }
            }
        }
    }

    /// Lê `<nome attr="valor" ...>` ou `<nome ... />`.
    fn open_tag(&mut self) -> Result<OpenTag, ParseError> {
        let start = self.pos;
        self.expect('<')?;
        let name = self.ident()?;
        let mut attrs = Attrs::new();
        loop {
            self.skip_ws();
            let rest = self.rest();
            if rest.starts_with("/>") {
                self.pos += 2;
                return Ok(OpenTag {
                    name,
                    attrs,
                    self_closing: true,
                    start,
                });
            }
            if rest.starts_with('>') {
                self.pos += 1;
                return Ok(OpenTag {
                    name,
                    attrs,
                    self_closing: false,
                    start,
                });
            }
            if rest.is_empty() {
                return Err(
                    self.error_at(start, format!("tag <{name}> is missing its closing '>'"))
                );
            }

            let attr_start = self.pos;
            let key = self.ident()?;
            self.skip_ws();
            self.expect('=')?;
            self.skip_ws();
            let value = self.quoted()?;
            if attrs.insert(key.clone(), value).is_some() {
                return Err(self.error_at(attr_start, format!("duplicate '{key}' attribute")));
            }
        }
    }

    /// Conteúdo cru até `</nome>`, sem indentação comum (ver [`dedent`]).
    /// Tag auto-fechada tem corpo vazio.
    fn raw_body(&mut self, tag: &OpenTag) -> Result<String, ParseError> {
        self.raw_text(tag).map(dedent)
    }

    /// Texto exatamente como está entre a tag de abertura e `</nome>`.
    fn raw_text(&mut self, tag: &OpenTag) -> Result<&str, ParseError> {
        if tag.self_closing {
            return Ok("");
        }
        let close = format!("</{}>", tag.name);
        let start = self.pos;
        match self.src[start..].find(&close) {
            Some(len) => {
                self.pos += len + close.len();
                Ok(&self.src[start..start + len])
            }
            None => Err(self.error_at(tag.start, format!("missing {close}"))),
        }
    }

    fn required(&self, tag: &OpenTag, attr: &str) -> Result<String, ParseError> {
        tag.attrs.get(attr).cloned().ok_or_else(|| {
            self.error_at(
                tag.start,
                format!("<{}> requires the attribute '{attr}'", tag.name),
            )
        })
    }

    fn require_children(&self, tag: &OpenTag) -> Result<(), ParseError> {
        if tag.self_closing {
            Err(self.error_at(
                tag.start,
                format!("<{}> requires a body and </{}>", tag.name, tag.name),
            ))
        } else {
            Ok(())
        }
    }

    /// Nome de tag ou atributo: letras, dígitos, `_`, `-` e `:` (para tags
    /// qualificadas de adapter, ex.: `zabbix:ack`). Não pode começar com dígito.
    fn ident(&mut self) -> Result<String, ParseError> {
        let rest = self.rest();
        let len = rest
            .char_indices()
            .find(|&(i, c)| {
                let ok = c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':');
                !ok || (i == 0 && c.is_ascii_digit())
            })
            .map_or(rest.len(), |(i, _)| i);
        if len == 0 {
            return Err(self.error_at(self.pos, "expected a name"));
        }
        let name = rest[..len].to_owned();
        self.pos += len;
        Ok(name)
    }

    /// Valor entre aspas duplas ou simples. Não há escapes: use o outro tipo
    /// de aspas quando precisar, ex.: `cond="model == 'X'"`.
    fn quoted(&mut self) -> Result<String, ParseError> {
        let start = self.pos;
        let quote = match self.rest().chars().next() {
            Some(q @ ('"' | '\'')) => q,
            _ => return Err(self.error_at(start, "attribute value must be quoted")),
        };
        self.pos += 1;
        match self.rest().find(quote) {
            Some(len) => {
                let value = self.rest()[..len].to_owned();
                self.pos += len + 1;
                Ok(value)
            }
            None => Err(self.error_at(start, "unclosed quotes")),
        }
    }

    fn skip_comment(&mut self) -> Result<(), ParseError> {
        let start = self.pos;
        match self.rest().find("-->") {
            Some(len) => {
                self.pos += len + 3;
                Ok(())
            }
            None => Err(self.error_at(start, "comment starts with <!-- but is missing -->")),
        }
    }

    fn expect(&mut self, c: char) -> Result<(), ParseError> {
        if self.rest().starts_with(c) {
            self.pos += c.len_utf8();
            Ok(())
        } else {
            Err(self.error_at(self.pos, format!("expected '{c}'")))
        }
    }

    fn skip_ws(&mut self) {
        let rest = self.rest();
        self.pos += rest.len() - rest.trim_start().len();
    }

    fn rest(&self) -> &str {
        &self.src[self.pos..]
    }

    fn line_of(&self, offset: usize) -> usize {
        self.line_starts.partition_point(|&start| start <= offset)
    }

    fn error_at(&self, offset: usize, message: impl Into<String>) -> ParseError {
        let line = self.line_of(offset);
        let line_start = self.line_starts[line - 1];
        let mut column = self.src[line_start..offset].chars().count() + 1;
        if line == 1 && self.bom {
            column += 1;
        }
        ParseError {
            line,
            column,
            message: message.into(),
        }
    }
}

/// Lê as linhas `chave = valor` de um bloco `<vars>`. Linhas vazias e
/// começando com `#` são ignoradas. Em caso de erro devolve o índice da linha
/// dentro do bloco.
fn parse_vars(body: &str) -> Result<Vec<(String, String)>, (usize, String)> {
    let mut vars = Vec::new();
    for (i, line) in body.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err((i, format!("expected 'name = value', found '{line}'")));
        };
        let key = key.trim();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            return Err((i, format!("invalid variable name: '{key}'")));
        }
        vars.push((key.to_owned(), value.trim().to_owned()));
    }
    Ok(vars)
}

/// Remove linhas vazias do começo e do fim e a indentação comum a todas as
/// linhas, assim o corpo pode ser indentado no script sem mudar o que vai
/// para o equipamento.
fn dedent(text: &str) -> String {
    let lines: Vec<&str> = text.lines().map(|l| l.trim_end_matches('\r')).collect();
    let first = lines.iter().position(|l| !l.trim().is_empty());
    let last = lines.iter().rposition(|l| !l.trim().is_empty());
    let (Some(first), Some(last)) = (first, last) else {
        return String::new();
    };
    let lines = &lines[first..=last];
    // Indentação comum = maior prefixo de espaços em branco igual em todas
    // as linhas com conteúdo. Comparar o prefixo (e não só o tamanho) evita
    // cortar texto quando as linhas misturam tab, espaço e espaços Unicode.
    let mut common: Option<&str> = None;
    for line in lines.iter().filter(|l| !l.trim().is_empty()) {
        let indent = &line[..line.len() - line.trim_start().len()];
        common = Some(match common {
            None => indent,
            Some(prev) => {
                let len = prev
                    .char_indices()
                    .zip(indent.chars())
                    .find(|((_, a), b)| a != b)
                    .map_or(prev.len().min(indent.len()), |((i, _), _)| i);
                &prev[..len]
            }
        });
    }
    let common = common.unwrap_or("");
    lines
        .iter()
        .map(|l| {
            l.strip_prefix(common)
                .unwrap_or_else(|| l.trim_start())
                .trim_end()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dedent_removes_common_indent_and_blank_edges() {
        assert_eq!(dedent("\n    a\n      b\n\n    c\n  "), "a\n  b\n\nc");
        assert_eq!(dedent("   "), "");
        assert_eq!(dedent("show version"), "show version");
    }
}
