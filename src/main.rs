//! SigmaOS-apt-config — query apt-style scoped configuration.
//!
//! Faithful port of the reference `apt-config(8)` interface:
//! commands `dump [pattern...]` and `shell VAR KEY [VAR KEY...]`;
//! options `-o/--option`, `-c/--config-file`, `-h/--help`,
//! `--version`. Configuration is loaded builtin defaults →
//! `Dir::Etc::parts` directory → main file → `-o` overrides →
//! `CommandLine::AsString`.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use apt_config::Config;

const VERSION: &str = "apt-config (sigmaos) 0.1.0";

const HELP: &str = "apt-config (sigmaos) 0.1.0
Usage: apt-config [options] command

apt-config is an interface to the configuration settings used by
all APT tools, mainly intended for debugging and shell scripting.

Most used commands:
  shell - get configuration values via shell evaluation
  dump - show the active configuration setting

See apt-config(8) for more information about the available commands.
Configuration options and syntax is detailed in apt.conf(5).
Information about how to configure sources can be found in sources.list(5).
Package and version choices can be expressed via apt_preferences(5).
Security details are available in apt-secure(8).";

const USAGE: &str = "apt-config (sigmaos) 0.1.0
Usage: apt-config [options] command

apt-config is an interface to the configuration settings used by
all APT tools, mainly intended for debugging and shell scripting.

Most used commands:
  shell - get configuration values via shell evaluation
  dump - show the active configuration setting

See apt-config(8) for more information about the available commands.
Configuration options and syntax is detailed in apt.conf(5).
Information about how to configure sources can be found in sources.list(5).
Package and version choices can be expressed via apt_preferences(5).
Security details are available in apt-secure(8).";

fn eprint_exit(msg: &str, code: u8) -> ExitCode {
    eprintln!("E: {msg}");
    ExitCode::from(code)
}

fn wprint_exit(msg: &str, code: u8) -> ExitCode {
    eprintln!("W: {msg}");
    ExitCode::from(code)
}

/// Detected Debian architecture name for `APT::Architecture`.
fn native_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        "arm" => "armhf",
        "x86" => "i386",
        "powerpc64" => "ppc64",
        "powerpc64le" => "ppc64el",
        "riscv64" => "riscv64",
        "s390x" => "s390x",
        "mips" => "mips",
        "mips64" => "mips64",
        "loongarch64" => "loong64",
        other => other,
    }
}

struct Args {
    /// `-o` option specs (`Key=Value`), in order.
    options: Vec<String>,
    /// `-c` config file override.
    config_file: Option<String>,
    /// Remaining operands (command + command args).
    operands: Vec<String>,
    /// Early-exit requests.
    help: bool,
    version: bool,
}

fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut a = Args {
        options: Vec::new(),
        config_file: None,
        operands: Vec::new(),
        help: false,
        version: false,
    };
    let mut i = 0;
    let mut no_more_opts = false;
    while i < argv.len() {
        let arg = &argv[i];
        if no_more_opts || !arg.starts_with('-') || arg == "-" {
            a.operands.push(arg.clone());
            i += 1;
            continue;
        }
        if arg == "--" {
            no_more_opts = true;
            i += 1;
            continue;
        }
        // Long options.
        if let Some(long) = arg.strip_prefix("--") {
            let (name, inline_val) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (long, None),
            };
            let take_val = |i: &mut usize, inline: Option<String>| -> Result<String, String> {
                if let Some(v) = inline {
                    return Ok(v);
                }
                *i += 1;
                argv.get(*i)
                    .cloned()
                    .ok_or_else(|| format!("Option --{name} requires an argument."))
            };
            match name {
                "help" => a.help = true,
                "version" => a.version = true,
                "option" => {
                    let v = take_val(&mut i, inline_val)?;
                    a.options.push(v);
                }
                "config-file" => {
                    let v = take_val(&mut i, inline_val)?;
                    a.config_file = Some(v);
                }
                _ => {
                    return Err(format!(
                        "Command line option '{name}' [from --{name}] is not understood in combination with the other options."
                    ));
                }
            }
            i += 1;
            continue;
        }
        // Short options (possibly bundled/attached).
        let shorts = &arg[1..];
        let mut j = 0;
        let chars: Vec<char> = shorts.chars().collect();
        while j < chars.len() {
            let c = chars[j];
            match c {
                'h' => a.help = true,
                'v' => {} // verbose: accepted, no effect on output
                'o' | 'c' => {
                    // Rest of this arg is the value, else next arg.
                    let rest: String = chars[j + 1..].iter().collect();
                    let val = if !rest.is_empty() {
                        rest
                    } else {
                        i += 1;
                        match argv.get(i) {
                            Some(v) => v.clone(),
                            None => {
                                return Err(format!("Option -{c} requires an argument."));
                            }
                        }
                    };
                    if c == 'o' {
                        a.options.push(val);
                    } else {
                        a.config_file = Some(val);
                    }
                    j = chars.len();
                    break;
                }
                other => {
                    return Err(format!(
                        "Command line option '{other}' [from -{other}] is not understood in combination with the other options."
                    ));
                }
            }
            j += 1;
        }
        i += 1;
    }
    Ok(a)
}

fn parse_file(path: &Path, explicit: bool) -> Result<Option<Config>, ExitCode> {
    match std::fs::read_to_string(path) {
        Ok(text) => match Config::parse(&text) {
            Ok(cfg) => Ok(Some(cfg)),
            Err(e) => Err(eprint_exit(
                &format!("Syntax error {}: {}", path.display(), e.message),
                100,
            )),
        },
        Err(e) => {
            if explicit {
                Err(wprint_exit(
                    &format!(
                        "Unable to read {} - {} ({})",
                        path.display(),
                        e,
                        errno_name(&e)
                    ),
                    100,
                ))
            } else if e.kind() == std::io::ErrorKind::NotFound {
                Ok(None)
            } else {
                Err(wprint_exit(
                    &format!(
                        "Unable to read {} - {} ({})",
                        path.display(),
                        e,
                        errno_name(&e)
                    ),
                    100,
                ))
            }
        }
    }
}

fn errno_name(e: &std::io::Error) -> String {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => "2: No such file or directory".to_string(),
        PermissionDenied => "13: Permission denied".to_string(),
        _ => format!("{}: {}", e.raw_os_error().unwrap_or(0), e),
    }
}

/// Resolve `Dir` + `Dir::Etc` + sub path the way apt does for the
/// parts directory (values come from builtin defaults at this stage).
fn etc_path(cfg: &Config, sub: &str) -> PathBuf {
    let dir = cfg.get_str("Dir").unwrap_or("/");
    let etc = cfg.get_str("Dir::Etc").unwrap_or("etc/apt");
    let mut p = PathBuf::from(dir);
    p.push(etc);
    p.push(sub);
    p
}

fn shell_quote(value: &str) -> String {
    let mut out = String::from("'");
    for ch in value.chars() {
        if ch == '\'' {
            out.push_str("'\\''");
        } else {
            out.push(ch);
        }
    }
    out.push('\'');
    out
}

fn cmd_dump(cfg: &Config, patterns: &[String]) -> ExitCode {
    if patterns.is_empty() {
        print!("{}", cfg.dump());
    } else {
        print!("{}", cfg.dump_patterns(patterns));
    }
    ExitCode::SUCCESS
}

fn cmd_shell(cfg: &Config, args: &[String]) -> ExitCode {
    if args.len() % 2 != 0 {
        return eprint_exit("Arguments not in pairs", 100);
    }
    let mut out = String::new();
    for pair in args.chunks_exact(2) {
        let (var, key) = (&pair[0], &pair[1]);
        if let Some(node) = cfg.get(key) {
            let value = node.value.clone().unwrap_or_default();
            out.push_str(var);
            out.push('=');
            out.push_str(&shell_quote(&value));
            out.push('\n');
        }
    }
    print!("{out}");
    ExitCode::SUCCESS
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().collect();
    let args = match parse_args(&argv[1..]) {
        Ok(a) => a,
        Err(e) => return eprint_exit(&e, 100),
    };
    if args.help {
        println!("{HELP}");
        return ExitCode::SUCCESS;
    }
    if args.version {
        println!("{VERSION}");
        return ExitCode::SUCCESS;
    }
    let (cmd, cmd_args) = match args.operands.split_first() {
        Some((c, r)) => (c.as_str(), r),
        None => {
            println!("{USAGE}");
            return ExitCode::from(1);
        }
    };
    if cmd != "dump" && cmd != "shell" {
        return eprint_exit(&format!("Invalid operation {cmd}"), 100);
    }

    // Load: builtin defaults.
    let mut cfg = match Config::defaults() {
        Ok(c) => c,
        Err(e) => return eprint_exit(&format!("builtin defaults: {}", e.message), 100),
    };
    // Native architecture.
    cfg.set("APT::Architecture", native_arch());

    // Parts directory — resolved from defaults before user files.
    let parts_dir = etc_path(&cfg, cfg.get_str("Dir::Etc::parts").unwrap_or("apt.conf.d"));
    if parts_dir.is_dir() {
        let mut names: Vec<PathBuf> = match std::fs::read_dir(&parts_dir) {
            Ok(rd) => rd.filter_map(|e| e.ok().map(|e| e.path())).collect(),
            Err(_) => Vec::new(),
        };
        names.sort();
        for p in names {
            if !p.is_file() {
                continue;
            }
            match parse_file(&p, false) {
                Ok(Some(part)) => cfg.merge(part),
                Ok(None) => {}
                Err(code) => return code,
            }
        }
    }

    // Main config file.
    let main_file = args
        .config_file
        .clone()
        .map(PathBuf::from)
        .unwrap_or_else(|| etc_path(&cfg, cfg.get_str("Dir::Etc::main").unwrap_or("apt.conf")));
    let explicit = args.config_file.is_some();
    match parse_file(&main_file, explicit) {
        Ok(Some(main_cfg)) => cfg.merge(main_cfg),
        Ok(None) => {}
        Err(code) => return code,
    }

    // -o overrides (literal `Key=Value`).
    for spec in &args.options {
        match spec.split_once('=') {
            Some((k, v)) => cfg.set(k, v),
            None => {
                return eprint_exit(
                    &format!(
                        "Option {spec}: Configuration item specification must have an =<val>."
                    ),
                    100,
                );
            }
        }
    }

    // CommandLine::AsString — argv verbatim.
    let mut cmdline = argv[0].clone();
    for a in &argv[1..] {
        cmdline.push(' ');
        cmdline.push_str(a);
    }
    cfg.set("CommandLine::AsString", &cmdline);

    cfg.fixup_architectures();

    match cmd {
        "dump" => cmd_dump(&cfg, cmd_args),
        "shell" => cmd_shell(&cfg, cmd_args),
        _ => unreachable!(),
    }
}
