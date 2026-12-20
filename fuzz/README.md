# Fuzzing do pongate

Alvos do [cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) para o
parser de scripts e para os templates. Precisam do Rust nightly.

```bash
cargo install cargo-fuzz
cargo +nightly fuzz run parse_script -- -max_total_time=300
cargo +nightly fuzz run render_template -- -max_total_time=300
```

Uma entrada que quebra fica em `fuzz/artifacts/<alvo>/`. Para repetir:
`cargo +nightly fuzz run parse_script fuzz/artifacts/parse_script/<arquivo>`.
O CI roda cada alvo por alguns minutos a cada push no `main`.
