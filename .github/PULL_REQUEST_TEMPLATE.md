## Summary

<!-- Briefly describe what this PR changes and why. -->

## Type of Change

- [ ] Bug fix (`fix`)
- [ ] New feature (`feat`)
- [ ] Performance or engine improvement (`perf` / `refactor`)
- [ ] Documentation (`docs`)
- [ ] Build, CI, or tooling (`chore` / `ci`)

## Testing & Verification

- [ ] `cargo test --workspace` passes
- [ ] `cargo test-all` passes (if engine, IPC, iSCSI, or CLI changed)
- [ ] Verified in virtual sandbox (`cargo dev`) if UI or service changed

## Safety Checklist

- [ ] No physical disk access added to tests, examples, or sandbox paths
- [ ] `openwincache-svc` remains free of GUI dependencies
- [ ] Engineering invariants in `AGENTS.md` preserved (read overlay order, write-back durability order, clean shutdown)
