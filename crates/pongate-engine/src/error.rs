use pongate_template::TemplateError;

/// Erros que interrompem a execução de um script.
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error("linha {line}: {what} ainda não é suportado pelo engine")]
    Unsupported { line: usize, what: String },

    #[error("linha {line}: {message}")]
    Attr { line: usize, message: String },

    #[error("linha {line}: erro no template: {source}")]
    Template {
        line: usize,
        #[source]
        source: TemplateError,
    },

    #[error("linha {line}: bloco <{tag}> falhou: {source}")]
    Block {
        line: usize,
        tag: String,
        #[source]
        source: pongate_core::Error,
    },
}
