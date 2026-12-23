# SigmaOS-apt-config Component Wiki

Faithful port of the apt 2.8.x `apt-config(8)` CLI and configuration
engine: the full builtin defaults tree, `APT_CONFIG`/`apt.conf.d`/
`apt.conf` loading with `#include`/`#clear`/`#x-apt-configure-index`
directives, `-o`/`-c`/`--empty`/`--format` options, the `shell` and
`dump` commands, and the post-load rebuilds of `Acquire::Languages`,
`APT::Architectures`, `APT::Compressor` and `APT::Build-Profiles`.

## Differential parity status

Verified byte-identical against the system `apt-config` 2.8.4ubuntu0.1
across ~90 probed scenarios: `dump`/`shell` output, `E:`/`W:`/`N:`
diagnostics, exit codes, help/version text, option-error messages
(including `CommandLine::AsString`), config-file syntax errors,
directory includes (run-parts extension filter +
`Dir::Ignore-Files-Silently` regexes), and parts-dir ordering. The
remaining diffs are argv[0]-path artifacts of the harness, not bugs.
Re-audit when a Debian apt point release lands.

## Component contract

- **Provides:** `apt-config`, `sigmaos-apt-config`
- **Maturity:** Implemented
- **Language:** rust

## Engineering principles

SigmaOS components follow fleet-wide rules: single responsibility,
fail-fast errors, secure defaults, SOLID/GRASP, DRY/KISS/YAGNI,
AAA + FIRST testing, SigmaOS identity only, GPL-3.0-or-later, and
`#![forbid(unsafe_code)]` outside kernel/driver modules.

## Development & verification

- Run the build/test/lint gates documented in `AGENTS.md` and `README.md`
  before committing (e.g. `cargo build`, `cargo test`,
  `cargo clippy -- -D warnings`, `cargo fmt --check` for Rust crates).
- Agents must read `.agents/skills/sigmaos-apt-config-maintenance/SKILL.md` before changing code, tests, manifests, or docs.

## See Also

- [Home](Home.md)
- [SigmaOS connector](https://github.com/AaryanSinghChauhan09/SigmaOS) — fleet registry and hub

---

*This page summarizes registry metadata; implementation status is established from the component repository's source, CI, and release evidence.*
