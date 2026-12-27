# Contributing to PaneReel

PaneReel builds on [Wiri 0.3.0](https://github.com/jolionlands/wiri/tree/f6c44cc4b39a2d1e552cc931cf0a4666c2b91084) and follows several [Defi](https://github.com/qeude/Defi) workflows. Please preserve the original [MIT notice](LICENSE). Use [PaneReel issues](https://github.com/luxiaogen/PaneReel/issues) for this fork.

## Project layout

- `src/` contains the Rust manager, CLI and native settings.
- `resources/` contains the default preset, [KDL examples and themes](resources/examples/), launchers and installer templates.
- `scripts/` contains cross-build, packaging and Windows test helpers.
- `docs/` separates the [user guide](docs/README.md), technical references and archived Wiri reports.
- `.github/` contains workflows and issue templates.

## Quick links

- [Build and run on Windows](docs/QUICKSTART.md)
- [Shipped shortcuts and configuration](resources/panereel.kdl)
- [Architecture](docs/reference/SPEC.md) and [IPC](docs/IPC_PROTOCOL.md)
- [CI, portable ZIP tests and draft releases](scripts/ci/README.md)
- [Upstream history](docs/archive/README.md)

## Development loop

```pwsh
git clone https://github.com/luxiaogen/PaneReel.git
cd PaneReel

cargo build --locked --release
cargo test --locked --release --no-fail-fast
cargo fmt --all -- --check
cargo check --locked --release --all-targets    # warnings are errors in CI
```

To iterate on a running daemon:

```pwsh
.\target\release\panereel-ctl.exe quit                          # stop the running instance (if any)
cargo build --locked --release
.\target\release\panereel.exe -v 2>panereel.log
```

There's a helper at `scripts/dev-restart.ps1` that wraps all three steps.

## Code conventions

- **Rust 2021 edition.** Use `anyhow::Result` for fallible boundary code,
  `thiserror` enums for typed errors that callers branch on.
- **Logging** via `tracing`. Use `info!` for milestones, `debug!` for state
  transitions, `warn!` for recoverable surprises, `error!` for things that
  break user-visible behaviour.
- **No `println!` in library code.** The `panereel-ctl` binary is the only place
  `println!` belongs (it prints to the user). Tests can use `println!` freely.
- **No `dbg!` in committed code.** Use `tracing::debug!` instead.
- **No new `unsafe` without a `SAFETY:` block comment** explaining why.
- **Doc comments are user-facing.** Avoid leaking task-tracker labels
  ("Item 4:", "Agent E:") into doc strings — they outlive the PR.
- **Match arms exhaustive.** When adding an `Action` enum variant, search
  every `match action {…}` and add an arm — `cargo check` won't catch
  non-exhaustive matches that fall through with `_ => {}`.
- **ARM64 quirks.** Don't use `MOD_NOREPEAT` — `RegisterHotKey` rejects it
  on aarch64. PaneReel uses software debouncing at 125 ms instead.

## Tests

Tests live in `#[cfg(test)] mod tests {}` blocks inside the file they cover.
Engine tests use `BackendHandle::default_for_test()`. Layout tests should
build a minimal `TilingEngine` rather than the full app.

CI runs the full suite on every push under `RUSTFLAGS=-D warnings`. PRs
that don't pass locally won't pass in CI.

## Commit messages

One-line subject ≤72 chars, then a blank line, then a body explaining the
**why**. Reference any issue or PR. Co-authoring tag at the bottom is fine.

```
feat: support per-output layout overrides

The wider goal is config-driven multi-monitor differentiation —
laptop screens want narrower columns than the external 4K.

Closes #42.
```

## Reporting bugs

Use the bug-report template at `.github/ISSUE_TEMPLATE/bug_report.md`.
Especially helpful: the verbose log captured with `RUST_LOG=panereel=debug`
and the output of `panereel-ctl list-monitors`.

## Suggesting features

Describe the workflow and expected behavior. For a feature inspired by another manager, include a reference. See `.github/ISSUE_TEMPLATE/feature_request.md`.
