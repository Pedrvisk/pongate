//! Parser dos scripts `.pg` do pongate.
//!
//! Um script é uma sequência de tags. As tags de protocolo (`<ssh>`,
//! `<telnet>`, `<netconf>`, `<snmp>` e as de adapters) têm conteúdo **cru**:
//! tudo até a tag de fechamento é guardado como texto, então comandos com
//! `<`, `>` ou `|` não quebram o parser. As tags de controle (`<if>`,
//! `<for>`, `<set>`, `<wait>`) formam a estrutura do script.
//!
//! ```
//! let script = pongate_script::parse("<ssh as=\"ver\">show version</ssh>").unwrap();
//! assert_eq!(script.nodes.len(), 1);
//! ```

mod ast;
mod error;
mod parser;

pub use ast::{
    Attrs, Block, BlockKind, ForNode, IfNode, Node, Script, SetNode, TransactionNode, TxStep,
    WaitNode,
};
pub use error::ParseError;
pub use parser::{MAX_DEPTH, parse};
