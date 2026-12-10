# pm

Rust CLI for switching between projects; the binary is `p`.

- This repository is public: never push secrets.
- Work on `main` and push directly to it; never create branches.
- Shell out to git only through `src/git.rs`.
- GitHub is flaky: foreground commands only read the local index.
- Don't change the pinned Rust toolchain casually. Keep `web/` build-free.
- After changes: `cargo fmt && cargo clippy -- -D warnings && cargo test`, then `cargo clean && cargo build && cargo install --path .`.
