# Security Policy

## Reporting a Vulnerability

If you discover a security vulnerability in **LS Code**, please report it responsibly instead of opening a public GitHub issue:

- **Contact:** https://lessstrict.com/contact (include `[SECURITY] LS Code` in the subject)
- **GitHub:** Use GitHub's private Security Advisory tab ("Report a vulnerability") on https://github.com/ahk780/LSCode/security/advisories/new

Please include:
1. A clear description of the issue and potential impact.
2. Steps to reproduce or a minimal proof of concept.
3. Affected version(s) and operating system.

We aim to acknowledge reports within 48 hours and publish fixes promptly.

## Security Model Overview

- **Local-first secrets:** Provider API keys, SSH server credentials, database URLs, and Telegram tokens are stored in your operating system keychain (Windows Credential Manager, macOS Keychain, or Linux Secret Service) and never uploaded to LessStrict.
- **Direct local & BYOK traffic:** Local models (`127.0.0.1`) and your own AI provider keys send requests straight from your machine to the local runtime or provider — never through LessStrict servers.
- **Permission modes & Guard:** LS Code defaults to `ask` mode (explicit confirmation before file edits and commands), plus a built-in Guard for destructive operations and an optional Secret Firewall that redacts credentials from tool output.
- **Signed updates:** Standalone self-updates verify an Ed25519 signature over `SHA256SUMS` against the public key embedded in `src/update.rs` before replacing the binary.
