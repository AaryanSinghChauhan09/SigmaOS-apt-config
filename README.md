# SigmaOS-apt-config

`apt-config`-compatible configuration inspector for SigmaOS — a faithful
port of apt 2.8.x `apt-config(8)`: the full builtin defaults tree,
`APT_CONFIG`/`apt.conf.d`/`apt.conf` loading with `#include`/`#clear`/
`#x-apt-configure-index` directives, `-o`/`-c`/`--empty`/`--format`
options, and the `shell`/`dump` commands.

- **Category:** Package Management
- **Engine:** package_manager
- **Language:** Rust

## Usage

```sh
apt-config dump              # print the active configuration tree
apt-config dump APT          # print a subtree
apt-config shell X Dir::Etc::main   # VAR='value' shell assignments
apt-config -o Foo::Bar=baz shell X Foo::Bar
apt-config -c /path/to/apt.conf dump
apt-config --empty=false --format='%F=%v\n' dump APT
```

Load order and semantics mirror the reference: builtin `pkgInitConfig`
defaults, then `APT_CONFIG`, `Dir::Etc::parts` (sorted `*.conf`),
`Dir::Etc::main`; `Binary::apt-config` options; `-o`/`-c` in argv order;
`debSystem::Initialize`; then the post-load rebuilds of
`Acquire::Languages`, `APT::Architectures`, `APT::Compressor` and
`APT::Build-Profiles`. Diagnostics use `E:`/`W:`/`N:` prefixes and exit
code 100 on errors.

## Build & Test

```sh
cargo build
cargo test
cargo clippy -- -D warnings
cargo fmt --check
```

Tests follow AAA pattern; where the component mirrors a standard Debian
tool, output is verified byte-identical against the reference
implementation.

## Packaging

`scripts/build-deb.sh` builds the binary with cargo and packs it as
`sigmaos-apt-config_<ver>_<arch>.deb` via `dpkg-deb` for the SigmaOS Debian
overlay (`SigmaOS-pkgs-deb`, suite `trixie-sigmaos`). The binary
installs as `/usr/bin/sigmaos-apt-config` — deliberately **not** the
upstream archive name — so it cannot collide with the corresponding
Debian package. `tests/build-deb.sh` verifies the package. Flags:
`--debug`, `--output=DIR`, `--version=VER` (default `0.1.0-1` from
`Cargo.toml`).

## Debian-track readiness

Ships as `sigmaos-apt-config` in the `trixie-sigmaos` apt overlay — open
release gates (signed publish, HTTPS hosting, installed-system
verification) are tracked in `STATUS.md` "Debian-track readiness".

## What's next

- Declared next milestone: Hardware and runtime integration
- Harden edge cases, extend differential tests against the reference behavior, and wire the component into the ISO image / dependent suites.
- Agent entry points: `AGENTS.md` (rules), `STATUS.md` (current state + fleet connections), `COMPONENT.toml` (contract), `wiki/` (full docs).

## See Also

- [SigmaOS-pkgs-deb](https://github.com/AaryanSinghChauhan09/SigmaOS-pkgs-deb) — overlay publish pipeline
- [SigmaOS-apt](https://github.com/AaryanSinghChauhan09/SigmaOS-apt) — apt front-end
- [SigmaOS-dpkg](https://github.com/AaryanSinghChauhan09/SigmaOS-dpkg) — dpkg core
