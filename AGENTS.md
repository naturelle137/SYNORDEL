# AGENTS.md – Synordel

Instructions for every agent. `CLAUDE.md` imports this file.

Synordel is a desktop operating system written from scratch: capability
microkernel, isolated services, object store, own desktop. It is not a Linux
distribution; never propose replacing a part with Linux.

## Read first
`docs/architecture.md` → `docs/roadmap.md` milestone → the issue. Interfaces:
`abi/`, `docs/contracts.md`, `contracts/`. Look and behaviour:
`docs/design.md`. Vision in depth: `docs/concept/` (architecture,
intelligence, brand, iconography); read only the section your work needs.

## Toolchain
- Everything runs in the distrobox `synordel-dev`; scripts enter it on their
  own. Manual: `distrobox enter synordel-dev -- cargo …`.
- Gate: `scripts/check.sh` (format, clippy, host tests, image, boot tests in
  QEMU). Same steps in CI.
- Look at the running system: `cargo xtask shot --help` (boots headless,
  sends input, saves PNG screenshots).

## Rules
- Kernel does mechanisms only. A new driver or service is a component with a
  manifest entry (a new one in `system/components/<id>.toml`) and the smallest
  set of grants.
- Interfaces change in `abi/` or `contracts/` first; append, never renumber.
- `unsafe`: smallest possible block with a `// SAFETY:` comment.
- No panics on data from another domain, a device or the disk.
- No waiting loops: wait on a port, event or timer.
- On-disk format changes need a version bump and a migration test; a VM with
  user data must survive every update.
- Interface text through the catalogue in German and English. Colours, sizes
  and fonts only through theme tokens. Icons follow `docs/concept/iconography.md`:
  24 px grid, 45°/90° geometry, no office metaphors, gradients or glow.
- Intelligence never grants rights: every agent or model acts through
  `Actions` with a mandate.
- New crates: `docs/dependencies.md`. No binary blobs in git except
  fonts, `brand/generated`, small golden pictures and `docs/screenshots`.
- Documentation is English and written for agents: current state only, terse,
  one fact in one place, no tutorials. Exceptions for human readers: `README.md`
  (German, then English, one file, keep both in step) and `CONTRIBUTING.md`.
- Licences: code EUPL-1.2; documentation, logos, icons CC BY-SA 4.0.
- Name: "Synordel" in text, "SYNORDEL" only as wordmark, `synordel` in code.

## Releases
`scripts/changelog.sh fold X.Y.Z` (`--dry-run` shows the section), `version` in
the workspace and in `system/system.toml`, merge, then tag `vX.Y.Z`: `.github/workflows/release.yml`
builds, starts and publishes the package (`scripts/release.sh`).

## Definition of done
Gate green locally and in CI; tests prove the behaviour, for system behaviour
as a boot test; visible changes with screenshots in the PR; documentation
updated where behaviour changed; what a user notices in
`changelog.d/<issue>.md`, never new lines in `CHANGELOG.md`.
