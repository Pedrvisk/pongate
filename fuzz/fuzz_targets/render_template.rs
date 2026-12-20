//! Template qualquer com variáveis de exemplo: renderiza ou dá erro, sem
//! pânico, sem travar (o combustível limita laços) e sem gerar texto acima
//! do limite.

#![no_main]

use libfuzzer_sys::fuzz_target;
use serde_json::json;

fuzz_target!(|data: &[u8]| {
    let Ok(source) = std::str::from_utf8(data) else {
        return;
    };
    let vars = match json!({
        "vlan": 120,
        "name": "sw01",
        "ver": { "raw": "Cisco IOS\nModel : C9300", "lines": ["Cisco IOS", "Model : C9300"] },
        "list": [1, 2, 3],
        "flag": true,
        "none": null,
    }) {
        serde_json::Value::Object(map) => map,
        _ => return,
    };
    let templates = pongate_template::Templates::new();
    if let Ok(out) = templates.render(source, &vars) {
        assert!(out.len() <= pongate_template::MAX_OUTPUT);
    }
});
