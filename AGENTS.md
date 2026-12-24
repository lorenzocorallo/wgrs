# Working on wgrs

Read `docs/ARCHITECTURE.md` first. It states the design, the privilege boundary and the reasons.

## Commands

```sh
cargo build --release              # Rust comes from rust-toolchain.toml
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --check
testbed/testbed help               # disposable Arch machine: systemd, polkit, WireGuard, headless Wayland
```

## Rules

- Everything that needs root is tested in the testbed, never on the developer's machine. Do not write
  to `/etc`, call `sudo`, or change network state on the host. Set `WGRS_TESTBED` to a unique name so
  that parallel work does not collide, and run `testbed/testbed down` when finished.
- `wgrsd` is the security boundary. Keep it small, and treat every caller as hostile. The GUI and the
  tray never run anything as root by another route.
- Never log, print or put into an error message a private key, a preshared key or a config text.
- No polling at rest, no work on the UI thread that can block, no busy frames. A closed window means
  no window process.
- Tests are for behaviour that is difficult or dangerous to get wrong. Do not add tests that restate
  the code.
- Prefer the simplest thing that is correct. No speculative options, no dead code, no wrappers without
  a purpose. Comments explain why, not what.
- User-facing text is short and says what to do.
- `unsafe` is denied in the workspace.
- Commits are signed, small and complete, and follow [Conventional Commits](https://www.conventionalcommits.org)
  with an imperative, lowercase description: `feat(daemon): add tunnel import`. Scopes are the crate names,
  `packaging` and `testbed`. License: GPL-3.0-only.
