/// Erro de sintaxe, com linha e coluna (ambas começando em 1).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("linha {line}, coluna {column}: {message}")]
pub struct ParseError {
    pub line: usize,
    pub column: usize,
    pub message: String,
}
