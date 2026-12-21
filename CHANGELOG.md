# Changelog

## Unreleased

### Added

- ship changelog.Debian.gz in .deb payload (2026-12-20, `7636a51`)
- add .deb packaging for the SigmaOS Debian overlay (2026-12-20, `df2a033`)
- real apt-config CLI — dump/get/set/unset/list over apt.conf (2026-12-04, `32ca84f`)

### Fixed

- strip ELF payload and repair changelog test (2026-12-20, `69d62f4`)
- reference common-licenses/GPL-3 in copyright (2026-12-20, `ff0ef44`)
- --help prints usage to stdout and exits 0 (2026-12-14, `a3ffe71`)

### Changed

- Refresh AI-AGENT-STATUS.md (2026-12-09, `ebb9a4f`)
- Full apt.conf grammar: nested scopes, tokenizer, conf.d merge (2026-12-09, `14e760e`)
- case-insensitive keys like real apt-config (2026-12-09, `ac4fc5a`)
- apt-config: don't treat '//' inside quoted values as comments (2026-12-09, `f51f551`)
- Remove wiki staging files (docs live in GitHub Wiki) (2026-11-21, `7a403b1`)
