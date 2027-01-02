# Working on Athen

The less, the better: no feature, option or layer that nobody asked for.

Before each commit, format and test:

```bash
cargo fmt
npx --yes prettier@3.10.3 --write '*.md'
cargo test --workspace
```

An MCP tool does what its arguments say: no default that depends on the context. The descriptions of the MCP tools stay neutral: what the tool does, not how to work. How an agent works goes in its starting prompt, which is the user's. A behaviour that a prompt asks for is not emergent.

Test the mechanics with the fake agent (`core/src/fake.rs`), which starts a real program and costs nothing. Then try them with real Claude agents, in an empty folder with made-up data. How agents behave is judged in real use, not in made-up tests. Use the other programs only to test their own harness.

The server is only the engine and its API. An interface is a client: it only uses the API, never `core`. Opening a folder must stay one click, with no server or key to think about.

Security is a priority: read the "Security" part of the README before changing `keys.rs`, `server.rs` or `link.rs`, keep the tests that attack them, and never write a key in a log, an error or the database. Run `cargo audit` when dependencies change.

Never cut lines inside a Markdown paragraph. `RELEASE.md` is the text of the release page, which shows every line break.

Do not start the GitHub build (`gh workflow run`) to check a change: it uses resources for nothing. It runs by itself for a release, and only then. Between releases, test on this computer.

A release is a pushed tag (`v0.2.0`), made only when the user asks: update `version` in `Cargo.toml` and `RELEASE.md` first.
