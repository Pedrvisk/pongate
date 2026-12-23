# Fuzzing pongate

[cargo-fuzz](https://github.com/rust-fuzz/cargo-fuzz) targets for script
parsing and template rendering. They require nightly Rust.

```bash
cargo install cargo-fuzz
cargo +nightly fuzz run parse_script -- -max_total_time=300
cargo +nightly fuzz run render_template -- -max_total_time=300
```

Inputs that trigger a failure are saved in `fuzz/artifacts/<alvo>/`. To reproduce:
`cargo +nightly fuzz run parse_script fuzz/artifacts/parse_script/<arquivo>`.
Replace `<alvo>` with the target name and `<arquivo>` with the artifact
filename. CI runs each target for a few minutes on every push to `main`.
