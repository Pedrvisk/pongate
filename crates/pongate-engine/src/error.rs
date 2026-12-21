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

    #[error("linha {line}: <wait> esgotou {timeout_secs}s após {attempts} tentativa(s): {reason}")]
    WaitTimeout {
        line: usize,
        timeout_secs: f64,
        attempts: u32,
        reason: String,
    },

    #[error("linha {line}: {message}")]
    Transaction { line: usize, message: String },

    #[error("linha {line}: backup: {message}")]
    Backup { line: usize, message: String },

    /// Um passo de `<transaction>` falhou e o que já tinha sido feito foi
    /// desfeito. `failures` lista o que não conseguiu ser desfeito.
    #[error("{cause} (transação da linha {line} desfeita{})", failures_text(.failures))]
    RolledBack {
        line: usize,
        cause: Box<EngineError>,
        failures: Vec<String>,
    },

    #[error("linha {line}: bloco <{tag}> falhou: {source}")]
    Block {
        line: usize,
        tag: String,
        #[source]
        source: pongate_core::Error,
    },
}

impl EngineError {
    /// `Some(true)` quando uma transação foi desfeita por completo,
    /// `Some(false)` quando o desfazer teve falhas, `None` sem transação.
    pub fn rolled_back(&self) -> Option<bool> {
        match self {
            Self::RolledBack { failures, .. } => Some(failures.is_empty()),
            _ => None,
        }
    }
}

fn failures_text(failures: &[String]) -> String {
    if failures.is_empty() {
        String::new()
    } else {
        format!(", mas com falhas: {}", failures.join("; "))
    }
}
