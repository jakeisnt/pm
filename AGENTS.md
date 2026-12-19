# pm

Rust CLI for switching between projects; the binary is `p`.

- This repository is public: never push secrets.
- Work on `main` and push directly to it; never create branches.
- Shell out to git only through `src/git.rs`, and reach GitHub only through `gh` in `src/github.rs`.
- GitHub is flaky: foreground commands only read the local index.
- Don't change the pinned Rust toolchain casually. Keep `web/` build-free.
- Keep it generic: no employer- or team-specific repos, services or paths.
- Toolchain: `nix develop`. After changes: `cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test`, then `cargo clean && cargo build && cargo install --path .`.
