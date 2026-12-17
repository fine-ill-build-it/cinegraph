## Summary

<!-- Briefly describe what this PR changes and why. -->

## Related Issue

<!-- Fixes #... (if applicable) -->

## Checklist

- [ ] Commits are signed off with DCO (`git commit -s`, includes `Signed-off-by:`)
- [ ] `cargo fmt --all -- --check` and `cargo clippy --all-targets --locked -- -D warnings` pass
- [ ] `cargo test --locked` passes with new behavioral/regression tests for all changes
- [ ] Rust line coverage remains ≥ 80% (`cargo llvm-cov --locked --summary-only --fail-under-lines 80`)
- [ ] Frontend changes pass `bun run typecheck && bun run build` and meet WCAG AA contrast, keyboard navigation, and ARIA standards (if applicable)
- [ ] No secrets, API keys, database files, or telemetry added
