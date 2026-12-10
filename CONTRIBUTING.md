# Contributing to LS Code

Contributions of all kinds are welcome — bug fixes, performance improvements, new local model runtimes, TUI and Desktop Studio UX polish, documentation, and tests.

## Getting Started

### Prerequisites

- **Rust** (stable toolchain, edition 2024 — `rustup update stable`)
- **Git**
- **Windows Desktop Window** (`lscode app`): WebView2 Runtime (pre-installed on Windows 10/11)

### Build & Test

```bash
git clone https://github.com/ahk780/LSCode.git
cd LSCode
cargo test --locked
cargo build --release --locked
```

On Windows, both binaries are built automatically:
- `target/release/lscode.exe` — CLI, TUI, daemon, ACP server, and desktop host
- `target/release/lscode-app.exe` — consoleless desktop launcher

## Development Guidelines

- **Keep tests green and warnings at zero:** Run `cargo test --locked` before opening a pull request.
- **Respect the Desktop UI CSP:** The embedded webview serves only local files with strict `script-src 'self'` (no inline scripts, no external fetches/CDNs). `app::tests::the_pages_load_nothing_from_outside_and_run_no_inline_script` enforces this automatically.
- **Keep private data local:** Never add telemetry, silent uploads, or server storage for user API keys or local/BYOK transcripts.
- **Keep pull requests focused:** One logical change per PR with clear commit messages and unit tests where applicable.

## License

By submitting a contribution to LS Code, you agree that your contribution will be licensed under the **Apache License 2.0** (see [LICENSE](LICENSE) and [NOTICE](NOTICE)).
