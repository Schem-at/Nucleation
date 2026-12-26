# Nucleation fuzz targets

Install `cargo-fuzz`, then run a target from `crates/nucleation`:

```sh
cargo fuzz run bounded_decode
cargo fuzz run policy_json
cargo fuzz run insign_text
```

`bounded_decode` uses deliberately small allocation ceilings. Crashes,
panics, hangs, and allocations beyond those ceilings are bugs. Seed corpora can
be copied from `tests/samples/` without changing the harness.
