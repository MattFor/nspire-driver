## What and why

<!-- What the change does and the problem it solves. Link the issue if there is one. -->

## Checklist

- [ ] `cargo fmt --all --check` and the clippy runs in CONTRIBUTING.md pass
- [ ] `cargo test --workspace --features nspire-cli/sim,nspired/sim` passes, with tests for new behaviour
- [ ] Protocol changes are mirrored in `nspire-sim` and `docs/protocol.md`
- [ ] Hardware tests, if run, only touched `/nspire-driver-test*` folders (say which model and OS)
- [ ] User-visible changes noted under `## [Unreleased]` in `CHANGELOG.md`
