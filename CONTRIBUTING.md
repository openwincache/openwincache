# Contributing to OpenWinCache

Thanks for your interest in contributing to OpenWinCache!

## Safety Rules First

Before running or modifying any code, read [AGENTS.md](AGENTS.md). In particular:

1. **Never touch physical disks during development or tests.** All automated tests and local dev workflows run against in-memory `VirtualDisk` / `VirtualCacheStore` backends. Never call `allow_physical_access()` in tests, examples, or sandbox code.
2. **Never install Windows Services or modify system `MSiSCSI` / registry settings** during automated testing.
3. **Keep `openwincache-svc` headless** with zero GUI dependencies.

## Local Setup

```powershell
git clone https://github.com/openwincache/openwincache.git
cd openwincache
.\scripts\setup-dev.ps1
```

In each new PowerShell session (when using the portable toolchain):

```powershell
. .\scripts\dev-env.ps1
cargo test-all
```

To launch the virtual sandbox + desktop UI locally:

```powershell
cargo dev
```

See [docs/TESTING.md](docs/TESTING.md) and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for deeper technical details.

## Pull Request Workflow

1. Fork or branch off `main` using a short descriptive branch name (`feat/...`, `fix/...`, `docs/...`, `chore/...`).
2. Follow [Conventional Commits](https://www.conventionalcommits.org/) for PR titles and commit messages (e.g., `feat(engine): ...`, `fix(ui): ...`, `docs: ...`).
3. Ensure `cargo test-all` passes locally and CI (`windows-test` and `live-windows-test`) is green.
4. Keep PRs focused and include regression tests for engine, journal, IPC, or iSCSI fixes.
