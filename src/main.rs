//! SigmaOS-apt-config — query and edit SigmaOS apt configuration.
//!
//! Commands: `dump`, `get <key>`, `set <key> <value>`, `unset <key>`,
//! `list`. Configuration file: `--file PATH`, `$SIGMAOS_APT_CONFIG`,
//! else `/etc/apt/apt.conf`. `set`/`unset` rewrite the file via
//! `Config::dump` (comments are not preserved).

use std::path::PathBuf;
use std::process::ExitCode;

use apt_config::Config;

const DEFAULT_FILE: &str = "/etc/apt/apt.conf";

fn fail(msg: impl std::fmt::Display) -> ExitCode {
    eprintln!("apt-config: {msg}");
    ExitCode::FAILURE
}

const USAGE: &str = "usage: apt-config [--file PATH] <command>\n\
     \n\
     commands:\n\
     \x20 dump              print all settings\n\
     \x20 get <key>         print one setting\n\
     \x20 set <key> <value> set a scalar setting\n\
     \x20 unset <key>       remove a setting\n\
     \x20 list              list all keys";

fn usage() -> ! {
    eprintln!("{USAGE}");
    std::process::exit(2);
}

fn help() -> ! {
    println!("{USAGE}");
    std::process::exit(0);
}

fn split_args(args: &[String]) -> Result<(PathBuf, Vec<String>), ExitCode> {
    let mut file = std::env::var("SIGMAOS_APT_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from(DEFAULT_FILE));
    let mut rest = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        if a == "--file" {
            match it.next() {
                Some(p) => file = PathBuf::from(p),
                None => return Err(fail("--file requires a path")),
            }
        } else {
            rest.push(a.clone());
        }
    }
    Ok((file, rest))
}

fn load(path: &PathBuf) -> Result<Config, ExitCode> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Config::new()),
        Err(e) => return Err(fail(format!("cannot read {}: {e}", path.display()))),
    };
    Config::parse(&text).map_err(|e| fail(format!("{}: {e}", path.display())))
}

fn save(cfg: &Config, path: &PathBuf) -> Result<(), ExitCode> {
    std::fs::write(path, cfg.dump())
        .map_err(|e| fail(format!("cannot write {}: {e}", path.display())))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        help();
    }
    let (file, rest) = match split_args(&args) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (cmd, rest) = match rest.split_first() {
        Some((c, r)) => (c.as_str(), r),
        None => usage(),
    };
    let mut cfg = match load(&file) {
        Ok(c) => c,
        Err(code) => return code,
    };

    match cmd {
        "dump" => print!("{}", cfg.dump()),
        "list" => {
            for k in cfg.keys() {
                println!("{k}");
            }
        }
        "get" => {
            let key = match rest.first() {
                Some(k) => k,
                None => usage(),
            };
            match cfg.get(key) {
                Some(v) => println!("{v}"),
                None => return fail(format!("key not set: {key}")),
            }
        }
        "set" => {
            let (key, value) = match (rest.first(), rest.get(1)) {
                (Some(k), Some(v)) => (k.clone(), v.clone()),
                _ => usage(),
            };
            cfg.set(&key, &value);
            if let Err(code) = save(&cfg, &file) {
                return code;
            }
        }
        "unset" => {
            let key = match rest.first() {
                Some(k) => k,
                None => usage(),
            };
            if cfg.remove(key).is_none() {
                return fail(format!("key not set: {key}"));
            }
            if let Err(code) = save(&cfg, &file) {
                return code;
            }
        }
        _ => usage(),
    }
    ExitCode::SUCCESS
}
