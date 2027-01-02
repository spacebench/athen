# Working on Athen

The less, the better: no feature, option or layer that nobody asked for.

Before each commit, format and test:

```bash
cargo fmt
npx --yes prettier@3.10.3 --write '*.md'
cargo test --workspace
```

An MCP tool does what its arguments say: no default that depends on the context. The descriptions of the MCP tools stay neutral: what the tool does, not how to work. How an agent works goes in its starting prompt, which is the user's. A behaviour that a prompt asks for is not emergent.

Try things with real Claude agents, in an empty folder with made-up data. Use Antigravity and Vibe only to test their own harness.

The window is also the web page: `gui` must compile for both. Check the web with `cargo check -p athen-gui --target wasm32-unknown-unknown`. A client only uses the API, never `core`.

Security is a priority: read the "Security" part of the README before changing `keys.rs`, `server.rs` or `link.rs`, keep the tests that attack them, and never write a key in a log, an error or the database. Run `cargo audit` when dependencies change. In the window on a computer, the user must never see or manage a key.

Never cut lines inside a Markdown paragraph. `RELEASE.md` is the text of the release page, which shows every line break.

A release is a pushed tag (`v0.2.0`), made only when the user asks: update `version` in `Cargo.toml` and `RELEASE.md` first.
