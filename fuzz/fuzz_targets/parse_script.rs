//! Qualquer sequência de bytes: o parser devolve um script ou um erro com
//! linha e coluna dentro do texto, nunca entra em pânico nem estoura a
//! pilha.

#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(source) = std::str::from_utf8(data) else {
        return;
    };
    match pongate_script::parse(source) {
        Ok(script) => {
            // Percorrer a árvore inteira também não pode falhar.
            let _ = script.blocks();
        }
        Err(err) => {
            let text = source.strip_prefix('\u{feff}').unwrap_or(source);
            let lines: Vec<&str> = text.split('\n').collect();
            assert!(err.line >= 1 && err.line <= lines.len(), "{err}");
            let width = lines[err.line - 1].chars().count() + 2;
            assert!(err.column >= 1 && err.column <= width, "{err}");
        }
    }
});
