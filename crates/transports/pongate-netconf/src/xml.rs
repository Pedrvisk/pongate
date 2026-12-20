//! XML do NETCONF para JSON, para o script usar `x.structured.a.b`.
//!
//! Regras da conversão:
//! - o nome de cada elemento perde o prefixo de namespace (`nc:data` vira
//!   `data`) e os atributos `xmlns` são descartados;
//! - elemento só com texto vira string (os valores não são convertidos para
//!   número, para não perder zeros à esquerda ou formatos do equipamento);
//! - elemento vazio vira `null`;
//! - elemento com filhos vira objeto, e nomes repetidos viram lista;
//! - atributos entram como `"@nome"` e o texto, quando há filhos ou
//!   atributos junto, como `"#text"`.

use quick_xml::events::{BytesStart, Event};
use quick_xml::{Reader, XmlVersion};
use serde_json::{Map, Value};

struct Element {
    name: String,
    attrs: Map<String, Value>,
    children: Map<String, Value>,
    text: String,
}

fn local_name(name: &str) -> String {
    match name.rsplit_once(':') {
        Some((_, local)) => local.to_owned(),
        None => name.to_owned(),
    }
}

fn start(tag: &BytesStart<'_>) -> Result<Element, String> {
    let mut attrs = Map::new();
    for attr in tag.attributes() {
        let attr = attr.map_err(|e| format!("atributo XML inválido: {e}"))?;
        let key: &str = attr.key.as_ref();
        if key == "xmlns" || key.starts_with("xmlns:") {
            continue;
        }
        let value = attr
            .normalized_value(XmlVersion::Implicit1_0)
            .map_err(|e| format!("atributo XML inválido: {e}"))?;
        attrs.insert(
            format!("@{}", local_name(key)),
            Value::String(value.into_owned()),
        );
    }
    Ok(Element {
        name: local_name(tag.name().as_ref()),
        attrs,
        children: Map::new(),
        text: String::new(),
    })
}

fn finish(element: Element) -> (String, Value) {
    let Element {
        name,
        mut attrs,
        children,
        text,
    } = element;
    let text = text.trim();
    let value = if children.is_empty() && attrs.is_empty() {
        if text.is_empty() {
            Value::Null
        } else {
            Value::String(text.to_owned())
        }
    } else {
        attrs.extend(children);
        if !text.is_empty() {
            attrs.insert("#text".to_owned(), Value::String(text.to_owned()));
        }
        Value::Object(attrs)
    };
    (name, value)
}

fn insert(map: &mut Map<String, Value>, name: String, value: Value) {
    match map.get_mut(&name) {
        None => {
            map.insert(name, value);
        }
        Some(Value::Array(items)) => items.push(value),
        Some(existing) => {
            let first = existing.take();
            *existing = Value::Array(vec![first, value]);
        }
    }
}

/// Converte um documento (ou um trecho com vários elementos na raiz) em um
/// objeto com os elementos da raiz.
pub(crate) fn to_json(xml: &str) -> Result<Value, String> {
    let mut reader = Reader::from_str(xml);
    let mut root = Map::new();
    let mut stack: Vec<Element> = Vec::new();
    loop {
        let event = reader
            .read_event()
            .map_err(|e| format!("XML inválido na posição {}: {e}", reader.error_position()))?;
        match event {
            Event::Start(tag) => stack.push(start(&tag)?),
            Event::Empty(tag) => {
                let (name, value) = finish(start(&tag)?);
                match stack.last_mut() {
                    Some(parent) => insert(&mut parent.children, name, value),
                    None => insert(&mut root, name, value),
                }
            }
            Event::End(_) => {
                let element = stack
                    .pop()
                    .ok_or_else(|| "XML com tag de fechamento sobrando".to_owned())?;
                let (name, value) = finish(element);
                match stack.last_mut() {
                    Some(parent) => insert(&mut parent.children, name, value),
                    None => insert(&mut root, name, value),
                }
            }
            Event::Text(text) => {
                if let Some(top) = stack.last_mut() {
                    top.text
                        .push_str(&text.xml_content(XmlVersion::Implicit1_0));
                }
            }
            Event::GeneralRef(entity) => {
                if let Some(top) = stack.last_mut() {
                    let name: &str = &entity;
                    top.text.push_str(
                        &resolve_entity(name)
                            .ok_or_else(|| format!("entidade XML desconhecida: &{name};"))?,
                    );
                }
            }
            Event::CData(data) => {
                if let Some(top) = stack.last_mut() {
                    top.text.push_str(&data);
                }
            }
            Event::Eof => break,
            // Declaração, comentários e instruções de processamento.
            _ => {}
        }
    }
    if !stack.is_empty() {
        return Err("XML incompleto (tag sem fechamento)".to_owned());
    }
    Ok(Value::Object(root))
}

/// `&amp;`, `&#10;`, `&#x41;` ...
fn resolve_entity(name: &str) -> Option<String> {
    let ch = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        _ => {
            let code = name.strip_prefix('#')?;
            let number = match code.strip_prefix('x').or_else(|| code.strip_prefix('X')) {
                Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                None => code.parse().ok()?,
            };
            char::from_u32(number)?
        }
    };
    Some(ch.to_string())
}

/// Escapa texto para colocar dentro de um atributo ou elemento XML.
pub(crate) fn escape(text: &str) -> String {
    quick_xml::escape::escape(text).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn converts_netconf_reply() {
        let xml = r#"<?xml version="1.0"?>
<rpc-reply xmlns="urn:ietf:params:xml:ns:netconf:base:1.0" message-id="7">
  <data>
    <interfaces xmlns="urn:ietf:params:xml:ns:yang:ietf-interfaces">
      <interface><name>Gi1</name><description>uplink &amp; core</description><enabled>true</enabled></interface>
      <interface><name>Gi2</name><description/><mtu>01500</mtu></interface>
    </interfaces>
  </data>
</rpc-reply>"#;
        let value = to_json(xml).unwrap();
        assert_eq!(value["rpc-reply"]["@message-id"], json!("7"));
        let list = &value["rpc-reply"]["data"]["interfaces"]["interface"];
        assert_eq!(list[0]["description"], json!("uplink & core"));
        assert_eq!(list[1]["description"], json!(null));
        assert_eq!(list[1]["mtu"], json!("01500"));
    }

    #[test]
    fn prefixes_attributes_and_text() {
        let value =
            to_json(r#"<nc:a xmlns:nc="x"><b op="merge">v&#65;</b><b/><![CDATA[<raw>]]></nc:a>"#)
                .unwrap();
        assert_eq!(
            value,
            json!({ "a": { "b": [{ "@op": "merge", "#text": "vA" }, null], "#text": "<raw>" } })
        );
    }

    #[test]
    fn rejects_broken_xml() {
        assert!(to_json("<a><b></a>").is_err());
        assert!(to_json("<a>").is_err());
    }

    #[test]
    fn escapes_text() {
        assert_eq!(escape("a<b & \"c\""), "a&lt;b &amp; &quot;c&quot;");
    }
}
