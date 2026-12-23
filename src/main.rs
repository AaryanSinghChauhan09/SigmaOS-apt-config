//! SigmaOS-apt-config — `apt-config(8)` compatible configuration tool.
//!
//! Faithful port of apt 2.8.x `apt-config`: `pkgInitConfig` builtin
//! defaults + `APT_CONFIG`/`apt.conf.d`/`apt.conf` file reads,
//! `BinarySpecificConfiguration`, `CommandLine` option parsing
//! (`-o`/`-c`/`--empty`/`--format`/`-q`), `debSystem::Initialize`,
//! the `shell`/`dump` commands, and the post-load `Clear`+`Set`
//! rebuilds of `Acquire::Languages`, `APT::Architectures`,
//! `APT::Compressor` and `APT::Build-Profiles`.

#![forbid(unsafe_code)]

use apt_config::defaults;
use apt_config::{parse_config_text_full, Config, ParseResult};
use std::cell::RefCell;
use std::ffi::OsString;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

const PKG_NAME: &str = "apt-config";

/// One pending diagnostic, printed at `DumpErrors` time.
#[derive(Debug)]
struct Diag {
    /// 'E' or 'W'.
    level: char,
    /// Full message text after the "E: "/"W: " prefix.
    message: String,
}

type Diags = Rc<RefCell<Vec<Diag>>>;

fn diag(diags: &Diags, level: char, message: String) {
    diags.borrow_mut().push(Diag { level, message });
}

fn dump_errors(diags: &Diags) {
    let items = diags.borrow();
    let mut err = std::io::stderr().lock();
    for d in items.iter() {
        let _ = writeln!(err, "{}: {}", d.level, d.message);
    }
}

fn has_error(diags: &Diags) -> bool {
    diags.borrow().iter().any(|d| d.level == 'E')
}

// ---------------------------------------------------------------------------
// errno → strerror table (common cases; fallback uses the OS message)
// ---------------------------------------------------------------------------

fn errno_str(errno: i32) -> String {
    let name = match errno {
        1 => "Operation not permitted",
        2 => "No such file or directory",
        5 => "Input/output error",
        12 => "Cannot allocate memory",
        13 => "Permission denied",
        20 => "Not a directory",
        21 => "Is a directory",
        27 => "File too large",
        30 => "Read-only file system",
        36 => "File name too long",
        40 => "Too many levels of symbolic links",
        _ => return String::new(),
    };
    name.to_string()
}

/// `WarningE("open", "Unable to read %s")` style message.
fn open_warning(path: &str, err: &std::io::Error) -> String {
    let errno = err.raw_os_error().unwrap_or(0);
    let text = errno_str(errno);
    if text.is_empty() {
        format!("Unable to read {path} - open ({errno}: {err})")
    } else {
        format!("Unable to read {path} - open ({errno}: {text})")
    }
}

// ---------------------------------------------------------------------------
// File loading (ReadConfigFile / ReadConfigDir / GetListOfFilesInDir)
// ---------------------------------------------------------------------------

/// `flExtension` — text after the last `.` (whole name when none).
fn fl_extension(name: &str) -> &str {
    match name.rfind('.') {
        Some(p) => &name[p + 1..],
        None => name,
    }
}

/// `GetListOfFilesInDir(dir, ["conf", ""], sort)` — regular files whose
/// extension is `conf` or absent, run-parts-style name filter, sorted.
/// Emits `N:` notices for rejected extensions/non-regular files,
/// suppressed by `Dir::Ignore-Files-Silently` regexes.
fn list_config_files(cfg: &Config, diags: &Diags, dir: &str) -> Option<Vec<PathBuf>> {
    // SilentIgnore: POSIX ERE patterns, case-insensitive, unanchored.
    let ignore_pats = cfg.find_vector("Dir::Ignore-Files-Silently", "", false);
    let mut silent_ignore: Vec<String> = Vec::new();
    for pat in &ignore_pats {
        if apt_config::ere_valid(pat) {
            silent_ignore.push(pat.clone());
        } else {
            diag(
                diags,
                'W',
                format!(
                    "Invalid regular expression '{pat}' in configuration option 'Dir::Ignore-Files-Silently' will be ignored."
                ),
            );
        }
    }
    let silent_matches = |name: &str| -> bool {
        silent_ignore
            .iter()
            .any(|p| apt_config::ere_match(p, name).unwrap_or(false))
    };

    let rd = match std::fs::read_dir(dir) {
        Ok(r) => r,
        Err(e) => {
            // DirectoryExists passed but opendir failed.
            if e.raw_os_error() == Some(13) {
                diag(
                    diags,
                    'W',
                    format!("Unable to read {dir} - opendir (13: Permission denied)"),
                );
            } else {
                diag(
                    diags,
                    'E',
                    format!("Unable to read {dir} - opendir ({})", e),
                );
            }
            return Some(Vec::new());
        }
    };
    let mut out = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name();
        let Some(name) = name.to_str() else { continue };
        // Hidden files skipped silently.
        if name.starts_with('.') {
            continue;
        }
        let p = ent.path();
        let md = std::fs::metadata(&p).ok();
        let is_reg = md.as_ref().map(|m| m.is_file()).unwrap_or(false);
        if !is_reg {
            // Non-regular: silent when it's a directory whose name has
            // no dot or an extension outside the accepted list.
            let is_dir = md.as_ref().map(|m| m.is_dir()).unwrap_or(false);
            let d_ext = fl_extension(name);
            if is_dir && (d_ext.is_empty() || d_ext == name || d_ext != "conf") {
                continue;
            }
            if !silent_matches(name) {
                diag(
                    diags,
                    'N',
                    format!("Ignoring '{name}' in directory '{dir}' as it is not a regular file"),
                );
            }
            continue;
        }
        // Extension filter.
        let ext = fl_extension(name);
        if ext == name {
            // No '.' at all — "" extension entry accepts these.
        } else if ext != "conf" {
            if !silent_matches(name) {
                diag(
                    diags,
                    'N',
                    format!(
                        "Ignoring file '{name}' in directory '{dir}' as it has an invalid filename extension"
                    ),
                );
            }
            continue;
        }
        // run-parts name filter: [A-Za-z0-9_:\-.], no trailing '.'.
        let mut ok = true;
        let mut bad = false;
        for (i, c) in name.chars().enumerate() {
            let good = c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':' | '.');
            if !good {
                bad = true;
                break;
            }
            if i == name.len() - 1 && c == '.' {
                ok = false;
            }
        }
        if bad || !ok {
            continue;
        }
        out.push(p);
    }
    out.sort();
    Some(out)
}

/// `ReadConfigDir` — parse every accepted file at `depth`.
/// Returns false when the listing fails or any file fails.
fn read_config_dir(cfg: &mut Config, diags: &Diags, dir: &str, depth: usize) -> bool {
    let Some(files) = list_config_files(cfg, diags, dir) else {
        diag(
            diags,
            'E',
            format!("List of files can't be created as '{dir}' is not a directory"),
        );
        return false;
    };
    let mut good = true;
    for f in files {
        let path = f.to_string_lossy().into_owned();
        if !read_config_file(cfg, diags, &path, depth) {
            good = false;
        }
    }
    good
}

/// `ReadConfigFile` — open, parse, resolve `#include` inline.
/// Missing/unreadable files produce a warning and return false.
fn read_config_file(cfg: &mut Config, diags: &Diags, path: &str, depth: usize) -> bool {
    // open(2) succeeds on directories but read(2) fails with EISDIR.
    // The reference pushes an ERROR but ReadConfigFile still returns
    // true (the failed read just ends the line loop), so parsing
    // continues and the pending error decides the exit status.
    if Path::new(path).is_dir() {
        diag(
            diags,
            'E',
            "Read error - read (21: Is a directory)".to_string(),
        );
        return true;
    }
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) => {
            diag(diags, 'W', open_warning(path, &e));
            return false;
        }
    };
    let text = String::from_utf8_lossy(&bytes);
    parse_into(cfg, diags, &text, path, depth)
}

/// Shared parse driver used by `read_config_file` and the
/// `#x-apt-configure-index` handler (which parses into a scratch
/// config, like `LoadConfigurationIndex`).
fn parse_into(cfg: &mut Config, diags: &Diags, text: &str, src_name: &str, depth: usize) -> bool {
    let d = Rc::clone(diags);
    let mut include = move |c: &mut Config, target: &str, child_depth: usize| {
        let ok = if target.ends_with('/') {
            read_config_dir(c, &d, target, child_depth)
        } else {
            read_config_file(c, &d, target, child_depth)
        };
        if ok {
            Ok(())
        } else {
            Err(())
        }
    };
    let d2 = Rc::clone(diags);
    let mut index = move |word: &str| {
        if word.is_empty() {
            return true;
        }
        let mut tmp = Config::new();
        read_config_file(&mut tmp, &d2, word, 0)
    };
    let res: ParseResult =
        parse_config_text_full(cfg, text, src_name, depth, &mut include, &mut index);
    for w in &res.warnings {
        diag(diags, 'W', w.message.clone());
    }
    if res.failed {
        // Warning-level abort (e.g. failed configure index): parse
        // fails without an additional E: diagnostic.
        return false;
    }
    match res.error {
        Some(e) => {
            diag(
                diags,
                'E',
                format!("Syntax error {src_name}:{}: {}", e.line, e.message),
            );
            false
        }
        None => true,
    }
}

// ---------------------------------------------------------------------------
// pkgInitConfig
// ---------------------------------------------------------------------------

/// Debian arch name for the build host (`COMMON_ARCH`).
fn native_arch() -> String {
    if let Ok(out) = std::process::Command::new("dpkg")
        .arg("--print-architecture")
        .output()
    {
        if out.status.success() {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !s.is_empty() {
                return s;
            }
        }
    }
    match std::env::consts::ARCH {
        "x86_64" => "amd64".to_string(),
        "aarch64" => "arm64".to_string(),
        "arm" => "armhf".to_string(),
        "riscv64" => "riscv64".to_string(),
        "ppc64le" => "ppc64le".to_string(),
        "s390x" => "s390x".to_string(),
        other => other.to_string(),
    }
}

fn apply_ops(cfg: &mut Config, ops: &[(&str, &str, bool)]) {
    for (name, value, cnd) in ops {
        let v = match *value {
            "@ARCH@" => native_arch(),
            "@BINARY@" => PKG_NAME.to_string(),
            other => other.to_string(),
        };
        if *cnd {
            cfg.cnd_set(name, &v);
        } else {
            cfg.set(name, &v);
        }
    }
}

/// `pkgInitConfig` — builtin ops, `APT_CONFIG`, parts dir, main file.
/// Returns false (with diagnostics recorded) on pending errors.
fn pkg_init_config(cfg: &mut Config, diags: &Diags) -> bool {
    apply_ops(cfg, defaults::INIT_OPS);

    // APT_CONFIG alternate config file.
    if let Ok(cfg_env) = std::env::var("APT_CONFIG") {
        if !cfg_env.is_empty() {
            if Path::new(&cfg_env).exists() {
                read_config_file(cfg, diags, &cfg_env, 0);
            } else {
                // WarningE with whatever errno RealFileExists left;
                // ENOENT is the overwhelmingly common case.
                diag(
                    diags,
                    'W',
                    format!(
                        "Unable to read {cfg_env} - RealFileExists (2: No such file or directory)"
                    ),
                );
            }
        }
    }

    // Parts dir.
    let parts = cfg.find_dir("Dir::Etc::parts", "/dev/null");
    if Path::new(&parts).is_dir() {
        read_config_dir(cfg, diags, &parts, 0);
    } else if !parts.ends_with("/dev/null") {
        diag(
            diags,
            'W',
            format!("Unable to read {parts} - DirectoryExists (2: No such file or directory)"),
        );
    }

    // Main config file.
    let fname = cfg.find_file("Dir::Etc::main", "/dev/null");
    if Path::new(&fname).exists() {
        read_config_file(cfg, diags, &fname, 0);
    }

    !has_error(diags)
}

// ---------------------------------------------------------------------------
// BinarySpecificConfiguration
// ---------------------------------------------------------------------------

fn is_tty_stdin() -> bool {
    use std::io::IsTerminal;
    std::io::stdin().is_terminal()
}

fn binary_specific_configuration(cfg: &mut Config) {
    let no_color = std::env::var_os("NO_COLOR").is_some();
    let tty = is_tty_stdin();
    for (name, value, cnd) in defaults::BINARY_OPS {
        match *value {
            "@NO_COLOR@" => {
                if !no_color {
                    cfg.cnd_set(name, "1");
                }
            }
            "@TTY@" => {
                cfg.cnd_set(name, if tty { "-1" } else { "120" });
            }
            "@BINARY@" => cfg.set(name, PKG_NAME),
            v => {
                if *cnd {
                    cfg.cnd_set(name, v);
                } else {
                    cfg.set(name, v);
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// pkgInitSystem (debSystem::Initialize)
// ---------------------------------------------------------------------------

/// `flCombine` — join with a single '/'.
fn fl_combine(a: &str, b: &str) -> String {
    let mut r = a.trim_end_matches('/').to_string();
    r.push('/');
    r.push_str(b.trim_start_matches('/'));
    r
}

/// `getDpkgStatusLocation` — the dpkg status file path.
fn dpkg_status_location(cfg: &Config) -> String {
    // PathCnf mirrors the reference: Dir + Dir::State::status="status".
    let dir = cfg.find("Dir", "/");
    let cnf_state = cfg.find("Dir::State", "var/lib/apt");
    let statedir = if cnf_state.ends_with("/apt/") {
        // endswith "/apt/" → drop last 5 chars
        cnf_state[..cnf_state.len() - 5].to_string()
    } else if cnf_state.ends_with("/apt") {
        cnf_state[..cnf_state.len() - 4].to_string()
    } else {
        String::new()
    };
    let state = if statedir.is_empty() {
        "var/lib/dpkg".to_string()
    } else {
        fl_combine(&statedir, "dpkg")
    };
    // PathCnf.FindFile("Dir::State::status") with Dir=<dir>.
    let mut val = "status".to_string();
    // parent Dir::State = state
    if !state.ends_with('/') {
        val.insert(0, '/');
    }
    val.insert_str(0, &state);
    // parent Dir = dir
    if !dir.ends_with('/') {
        val.insert(0, '/');
    }
    val.insert_str(0, &dir);
    // flNormalize
    let mut f = val;
    while let Some(p) = f.find("/./") {
        f.replace_range(p..p + 3, "/");
    }
    while let Some(p) = f.find("//") {
        f.replace_range(p..p + 2, "/");
    }
    f
}

fn pkg_init_system(cfg: &mut Config) {
    apply_ops(cfg, defaults::SYSTEM_OPS);
    if !cfg.exists("Dir::State::status") {
        let loc = dpkg_status_location(cfg);
        cfg.set("Dir::State::status", &loc);
    }
}

// ---------------------------------------------------------------------------
// Post-processing (cmdline/apt-config.cc main tail)
// ---------------------------------------------------------------------------

/// `setlocale(LC_MESSAGES, NULL)` approximation from the environment:
/// LC_ALL > LC_MESSAGES > LANG > "C".
fn locale_messages() -> String {
    for var in ["LC_ALL", "LC_MESSAGES", "LANG"] {
        if let Ok(v) = std::env::var(var) {
            if !v.is_empty() {
                return v;
            }
        }
    }
    "C".to_string()
}

/// `Configuration::getLanguages(true)`.
fn get_languages(cfg: &Config) -> Vec<String> {
    // Translation files under Dir::State::lists.
    let mut builtin = vec!["none".to_string()];
    let lists = cfg.find_dir("Dir::State::lists", "/dev/null");
    if let Ok(rd) = std::fs::read_dir(&lists) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().replace("%5f", "_");
            let found_dash = name.rfind('-');
            let found_under = found_dash.and_then(|d| name[..d].rfind('_'));
            let (Some(dash), Some(under)) = (found_dash, found_under) else {
                continue;
            };
            if dash <= under {
                continue;
            }
            if &name[under + 1..dash] != "Translation" {
                continue;
            }
            let c = &name[dash + 1..];
            if c.is_empty() || c == "en" {
                continue;
            }
            if !c.chars().all(|ch| ch.is_ascii_alphabetic() || ch == '_') {
                continue;
            }
            if builtin.iter().any(|b| b == c) {
                continue;
            }
            builtin.push(c.to_string());
        }
    }

    // Deprecated APT::Acquire::Translation shortcut.
    let old_acquire = cfg.find("APT::Acquire::Translation", "");
    if !old_acquire.is_empty() && old_acquire != "environment" {
        let mut codes = Vec::new();
        if old_acquire != "none" {
            codes.push(old_acquire.clone());
        }
        codes.push("en".to_string());
        let mut all: Vec<String> = codes.clone();
        for b in &builtin {
            if !all.contains(b) {
                all.push(b.clone());
            }
        }
        return all;
    }

    // Environment codes from LC_MESSAGES.
    let env_msg = locale_messages();
    let len_short = env_msg.find('_').unwrap_or(2);
    let len_long = env_msg
        .find(['.', '@'])
        .unwrap_or(len_short + 3)
        .min(env_msg.len());
    let env_long = &env_msg[..len_long.min(env_msg.len())];
    let env_short = &env_long[..len_short.min(env_long.len())];

    let mut environment: Vec<String> = Vec::new();
    if env_short != "C" {
        if env_long != env_short {
            environment.push(env_long.to_string());
        }
        environment.push(env_short.to_string());
        // LANGUAGE fallback list (max 3).
        if let Ok(lang_env) = std::env::var("LANGUAGE") {
            if !lang_env.is_empty() {
                let mut added = 0;
                for e in lang_env.split(':') {
                    if added >= 3 {
                        break;
                    }
                    if e.is_empty() || e == "en" || e == env_long || e == env_short {
                        continue;
                    }
                    if environment.iter().any(|x| x == e) {
                        continue;
                    }
                    added += 1;
                    environment.push(e.to_string());
                }
            }
        }
    } else {
        environment.push("en".to_string());
    }

    let lang = cfg.find_vector("Acquire::Languages", "environment,en", false);
    let mut codes: Vec<String> = Vec::new();
    let mut all_codes: Vec<String> = Vec::new();
    let mut none_seen = false;
    for l in &lang {
        if l == "environment" {
            for e in &environment {
                if all_codes.contains(e) {
                    continue;
                }
                if !none_seen {
                    codes.push(e.clone());
                }
                all_codes.push(e.clone());
            }
            continue;
        } else if l == "none" {
            none_seen = true;
            continue;
        } else if all_codes.contains(l) {
            continue;
        }
        if !none_seen {
            codes.push(l.clone());
        }
        all_codes.push(l.clone());
    }

    if !all_codes.is_empty() {
        for b in &builtin {
            if !all_codes.contains(b) {
                all_codes.push(b.clone());
            }
        }
    } else {
        all_codes.push("none".to_string());
    }
    all_codes
}

/// `debSystem::ArchitecturesSupported` — APT::Architecture plus
/// `dpkg --print-foreign-architectures`.
fn architectures_supported(cfg: &Config) -> Vec<String> {
    let mut archs = Vec::new();
    let arch = cfg.find("APT::Architecture", "");
    if !arch.is_empty() {
        archs.push(arch);
    }
    if let Ok(out) = std::process::Command::new("dpkg")
        .arg("--print-foreign-architectures")
        .output()
    {
        if out.status.success() {
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                for tok in line.split_whitespace() {
                    if !tok.is_empty() && !archs.iter().any(|a| a == tok) {
                        archs.push(tok.to_string());
                    }
                }
            }
        }
    }
    archs
}

/// `Configuration::getArchitectures()`.
fn get_architectures(cfg: &Config) -> Vec<String> {
    let arch = cfg.find("APT::Architecture", "");
    let mut archs = cfg.find_vector("APT::Architectures", "", false);
    if archs.is_empty() {
        archs = architectures_supported(cfg);
    }
    if archs.is_empty() || !archs.iter().any(|a| a == &arch) {
        archs.insert(0, arch);
    }
    // remove empties, duplicates, barbarian architectures
    archs.retain(|a| !a.is_empty());
    let mut dedup: Vec<String> = Vec::new();
    for a in archs {
        if !dedup.contains(&a) {
            dedup.push(a);
        }
    }
    let barb = cfg.find_vector("APT::BarbarianArchitectures", "", false);
    dedup.retain(|a| !barb.contains(a));
    dedup
}

#[derive(Debug)]
struct Compressor {
    name: String,
    extension: String,
    binary: String,
    cost: i64,
    compress_args: Vec<String>,
    uncompress_args: Vec<String>,
}

fn file_exists(p: &str) -> bool {
    Path::new(p).is_file()
}

/// `setDefaultConfigurationForCompressors` + `getCompressors`.
fn get_compressors(cfg: &mut Config) -> Vec<Compressor> {
    // setDefaultConfigurationForCompressors
    cfg.cnd_set("Dir::Bin::gzip", "/bin/gzip");
    cfg.cnd_set("Dir::Bin::bzip2", "/bin/bzip2");
    cfg.cnd_set("Dir::Bin::xz", "/usr/bin/xz");
    cfg.cnd_set("Dir::Bin::lz4", "/usr/bin/lz4");
    cfg.cnd_set("Dir::Bin::zstd", "/usr/bin/zstd");
    let xz = cfg.find("Dir::Bin::xz", "");
    if file_exists(&xz) {
        cfg.set("Dir::Bin::lzma", &xz);
        cfg.set("APT::Compressor::lzma::Binary", "xz");
        if !cfg.exists("APT::Compressor::lzma::CompressArg") {
            cfg.set("APT::Compressor::lzma::CompressArg::", "--format=lzma");
            cfg.set("APT::Compressor::lzma::CompressArg::", "-6");
        }
        if !cfg.exists("APT::Compressor::lzma::UncompressArg") {
            cfg.set("APT::Compressor::lzma::UncompressArg::", "--format=lzma");
            cfg.set("APT::Compressor::lzma::UncompressArg::", "-d");
        }
    } else {
        cfg.cnd_set("Dir::Bin::lzma", "/usr/bin/lzma");
        if !cfg.exists("APT::Compressor::lzma::CompressArg") {
            cfg.set("APT::Compressor::lzma::CompressArg::", "--suffix=");
            cfg.set("APT::Compressor::lzma::CompressArg::", "-6");
        }
        if !cfg.exists("APT::Compressor::lzma::UncompressArg") {
            cfg.set("APT::Compressor::lzma::UncompressArg::", "--suffix=");
            cfg.set("APT::Compressor::lzma::UncompressArg::", "-d");
        }
    }
    cfg.cnd_set("Acquire::CompressionTypes::xz", "xz");
    cfg.cnd_set("Acquire::CompressionTypes::bz2", "bzip2");
    cfg.cnd_set("Acquire::CompressionTypes::lzma", "lzma");
    cfg.cnd_set("Acquire::CompressionTypes::gz", "gzip");
    cfg.cnd_set("Acquire::CompressionTypes::lz4", "lz4");
    cfg.cnd_set("Acquire::CompressionTypes::zst", "zstd");

    // Builtin compressor list (HAVE_* all defined on this build).
    let mut compressors: Vec<Compressor> = Vec::new();
    let mut done: Vec<String> = Vec::new();
    macro_rules! add {
        ($name:expr, $ext:expr, $bin:expr, $carg:expr, $uarg:expr, $cost:expr) => {{
            done.push($name.to_string());
            compressors.push(make_compressor(cfg, $name, $ext, $bin, $carg, $uarg, $cost));
        }};
    }
    add!(".", "", "", None, None, 0);
    macro_rules! maybe {
        ($conf:expr, $name:expr, $ext:expr, $bin:expr, $carg:expr, $uarg:expr, $cost:expr) => {{
            let b = cfg.find($conf, "");
            if !cfg.exists($conf) || file_exists(&b) {
                add!($name, $ext, $bin, $carg, $uarg, $cost);
            } else {
                add!($name, $ext, "false", None, None, $cost);
            }
        }};
    }
    maybe!(
        "Dir::Bin::zstd",
        "zstd",
        ".zst",
        "zstd",
        Some("-19"),
        Some("-d"),
        60
    );
    maybe!(
        "Dir::Bin::lz4",
        "lz4",
        ".lz4",
        "lz4",
        Some("-1"),
        Some("-d"),
        50
    );
    maybe!(
        "Dir::Bin::gzip",
        "gzip",
        ".gz",
        "gzip",
        Some("-6n"),
        Some("-d"),
        100
    );
    maybe!(
        "Dir::Bin::xz",
        "xz",
        ".xz",
        "xz",
        Some("-6"),
        Some("-d"),
        200
    );
    maybe!(
        "Dir::Bin::bzip2",
        "bzip2",
        ".bz2",
        "bzip2",
        Some("-6"),
        Some("-d"),
        300
    );
    maybe!(
        "Dir::Bin::lzma",
        "lzma",
        ".lzma",
        "lzma",
        Some("-6"),
        Some("-d"),
        400
    );

    // Config-defined extra compressors.
    for c in cfg.find_vector("APT::Compressor", "", true) {
        if c.is_empty() || done.contains(&c) {
            continue;
        }
        let ext = format!(".{c}");
        compressors.push(make_compressor(cfg, &c, &ext, &c, None, None, 1000));
        done.push(c);
    }
    compressors
}

/// `Configuration::Compressor` ctor — config overrides per name.
fn make_compressor(
    cfg: &Config,
    name: &str,
    ext: &str,
    bin: &str,
    carg: Option<&str>,
    uarg: Option<&str>,
    cost: i64,
) -> Compressor {
    let conf = format!("APT::Compressor::{name}::");
    let c = Compressor {
        name: cfg.find(&format!("{conf}Name"), name),
        extension: cfg.find(&format!("{conf}Extension"), ext),
        binary: cfg.find(&format!("{conf}Binary"), bin),
        cost: cfg.find_i(&format!("{conf}Cost"), cost),
        compress_args: {
            let node = format!("{conf}CompressArg");
            if cfg.exists(&node) {
                cfg.find_vector(&node, "", false)
            } else {
                carg.map(|s| vec![s.to_string()]).unwrap_or_default()
            }
        },
        uncompress_args: {
            let node = format!("{conf}UncompressArg");
            if cfg.exists(&node) {
                cfg.find_vector(&node, "", false)
            } else {
                uarg.map(|s| vec![s.to_string()]).unwrap_or_default()
            }
        },
    };
    c
}

/// `Configuration::getBuildProfiles`.
fn get_build_profiles(cfg: &mut Config) -> Vec<String> {
    let mut profiles_env = std::env::var("DEB_BUILD_PROFILES").unwrap_or_default();
    if !profiles_env.is_empty() {
        profiles_env = profiles_env.replace(' ', ",");
        let bp = cfg.find("APT::Build-Profiles", "");
        cfg.clear("APT::Build-Profiles");
        if !bp.is_empty() {
            cfg.set("APT::Build-Profiles", &bp);
        }
    }
    cfg.find_vector("APT::Build-Profiles", &profiles_env, false)
}

// ---------------------------------------------------------------------------
// CommandLine::Parse
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq)]
enum OptKind {
    Bool,
    HasArg,
    IntLevel,
    ConfigFile,
    ArbItem,
}

#[derive(Clone, Copy)]
struct OptDef {
    short: Option<char>,
    long: Option<&'static str>,
    conf: &'static str,
    kind: OptKind,
}

/// `getCommandArgs(APT_CONFIG, Cmd)` + generic options.
fn opt_defs(cmd: Option<&str>) -> Vec<OptDef> {
    let mut v = Vec::new();
    if cmd == Some("dump") {
        v.push(OptDef {
            short: None,
            long: Some("empty"),
            conf: "APT::Config::Dump::EmptyValue",
            kind: OptKind::Bool,
        });
        v.push(OptDef {
            short: None,
            long: Some("format"),
            conf: "APT::Config::Dump::Format",
            kind: OptKind::HasArg,
        });
    }
    v.push(OptDef {
        short: Some('h'),
        long: Some("help"),
        conf: "help",
        kind: OptKind::Bool,
    });
    v.push(OptDef {
        short: Some('v'),
        long: Some("version"),
        conf: "version",
        kind: OptKind::Bool,
    });
    v.push(OptDef {
        short: Some('q'),
        long: Some("quiet"),
        conf: "quiet",
        kind: OptKind::IntLevel,
    });
    v.push(OptDef {
        short: Some('q'),
        long: Some("silent"),
        conf: "quiet",
        kind: OptKind::IntLevel,
    });
    v.push(OptDef {
        short: Some('c'),
        long: Some("config-file"),
        conf: "",
        kind: OptKind::ConfigFile,
    });
    v.push(OptDef {
        short: Some('o'),
        long: Some("option"),
        conf: "",
        kind: OptKind::ArbItem,
    });
    v.push(OptDef {
        short: None,
        long: None,
        conf: "",
        kind: OptKind::Bool,
    });
    v
}

struct ParseOutcome {
    files: Vec<String>,
    ok: bool,
}

/// `CommandLine::Parse` — options applied in argv order.
fn cmdline_parse(
    cfg: &mut Config,
    diags: &Diags,
    defs: &[OptDef],
    argc_argv: &[String],
) -> ParseOutcome {
    let mut files: Vec<String> = Vec::new();
    let args: Vec<&str> = argc_argv.iter().map(|s| s.as_str()).collect();
    let argc = args.len();
    let mut i = 1usize; // skip argv[0]
    while i < argc {
        let token = args[i];
        // Not an option (leading char other than '-').
        if !token.starts_with('-') {
            files.push(token.to_string());
            i += 1;
            continue;
        }
        // "--" ends option processing; rest are files.
        if token == "--" {
            i += 1;
            while i < argc {
                files.push(args[i].to_string());
                i += 1;
            }
            break;
        }
        if !token.starts_with("--") {
            // Short-option bundle.
            let mut j = 1usize;
            while j < token.len() {
                let c = token.as_bytes()[j] as char;
                let Some(a_pos) = defs.iter().position(|d| d.short == Some(c)) else {
                    diag(
                        diags,
                        'E',
                        format!(
                            "Command line option '{c}' [from {token}] is not understood in combination with the other options."
                        ),
                    );
                    return ParseOutcome { files, ok: false };
                };
                let a = defs[a_pos];
                let rest = &token[j + c.len_utf8()..];
                // Opt points at c; Opt[1] is rest's first char.
                let (argument, certain, inc_i) = opt_argument(&args, i, argc, rest);
                match handle_opt(cfg, diags, &a, token, argument, certain, inc_i, false) {
                    HandleResult::Fail => {
                        return ParseOutcome { files, ok: false };
                    }
                    HandleResult::Ok {
                        consumed_rest,
                        consumed_next,
                    } => {
                        if consumed_next {
                            i += 1;
                        }
                        if consumed_rest {
                            break; // Opt += strlen(Opt)
                        }
                        j += c.len_utf8();
                    }
                }
            }
            i += 1;
            continue;
        }
        // Long option.
        let body = &token[2..];
        let eq = body.find('=');
        let name_end = eq.unwrap_or(body.len());
        let name_part = &body[..name_end];
        let mut found = defs
            .iter()
            .position(|d| d.long.is_some() && d.long.unwrap().eq_ignore_ascii_case(name_part));
        let mut precede = false;
        if found.is_none() {
            // no-foo fallback: first '-' inside the name part.
            if let Some(dash) = name_part.find('-') {
                let sub = &name_part[dash + 1..];
                if let Some(p) = defs
                    .iter()
                    .position(|d| d.long.is_some() && d.long.unwrap().eq_ignore_ascii_case(sub))
                {
                    found = Some(p);
                } else if sub.chars().count() == 1 {
                    if let Some(p) = defs
                        .iter()
                        .position(|d| d.short == Some(sub.chars().next().unwrap()))
                    {
                        found = Some(p);
                    }
                }
                if found.is_some() {
                    precede = true;
                } else if sub.chars().count() != 1 {
                    diag(
                        diags,
                        'E',
                        format!(
                            "Command line option {token} is not understood in combination with the other options"
                        ),
                    );
                    return ParseOutcome { files, ok: false };
                }
            }
            if found.is_none() {
                diag(
                    diags,
                    'E',
                    format!(
                        "Command line option {token} is not understood in combination with the other options"
                    ),
                );
                return ParseOutcome { files, ok: false };
            }
            let a = defs[found.unwrap()];
            if a.kind != OptKind::Bool {
                diag(
                    diags,
                    'E',
                    format!("Command line option {token} is not boolean"),
                );
                return ParseOutcome { files, ok: false };
            }
        }
        let a = defs[found.unwrap()];
        // OptEnd-- model: Opt[1] is '=' when attached, else NUL.
        let (argument, certain, inc_i) = match eq {
            Some(p) => (Some(body[p + 1..].to_string()), true, 0usize),
            None => opt_argument(&args, i, argc, ""),
        };
        match handle_opt(cfg, diags, &a, token, argument, certain, inc_i, precede) {
            HandleResult::Fail => return ParseOutcome { files, ok: false },
            HandleResult::Ok { consumed_next, .. } => {
                if consumed_next {
                    i += 1;
                }
            }
        }
        i += 1;
    }
    save_in_config(cfg, &args);
    ParseOutcome { files, ok: true }
}

/// `CommandLine::SaveInConfig` — records the raw command line into
/// `CommandLine::AsString`, replicating the reference's quoting quirks
/// (quotes/newlines stripped; `'` inserted after `=` of an option-like
/// argument containing a space; `lastWasOption` latches on a trailing
/// 'o' and is never cleared).
fn save_in_config(cfg: &mut Config, args: &[&str]) {
    // cmdline buffer: 100 + argc*50 bytes in the reference.
    let cap = 100 + args.len() * 50;
    let mut cmdline: Vec<u8> = Vec::new();
    let mut last_was_option = false;
    let mut close_quote = false;
    'outer: for arg in args {
        let bytes = arg.as_bytes();
        let mut j = 0usize;
        while j < bytes.len() {
            if cmdline.len() + 2 >= cap {
                break 'outer;
            }
            let b = bytes[j];
            // Quotes and newlines are skipped entirely.
            if matches!(b, b'"' | b'\'' | b'\r' | b'\n') {
                j += 1;
                continue;
            }
            cmdline.push(b);
            if last_was_option && b == b'=' {
                // Possibly an option: quote the value if it contains a
                // space later in this same argument.
                if bytes[j + 1..].contains(&b' ') {
                    cmdline.push(b'\'');
                    close_quote = true;
                }
            }
            j += 1;
        }
        if close_quote {
            cmdline.push(b'\'');
            close_quote = false;
        }
        // Problem: detects also --hello (latches, never cleared).
        if cmdline.last() == Some(&b'o') {
            last_was_option = true;
        }
        cmdline.push(b' ');
    }
    // cmdline[--length] = '\0' — drop the trailing space.
    if !cmdline.is_empty() {
        cmdline.pop();
    }
    cfg.set("CommandLine::AsString", &String::from_utf8_lossy(&cmdline));
}

/// `Opt[1]`-based argument detection shared by short and long forms.
/// `rest` is the text after the option character(s) in the same token;
/// empty means `Opt[1] == 0` → peek at the next argv element.
fn opt_argument(args: &[&str], i: usize, argc: usize, rest: &str) -> (Option<String>, bool, usize) {
    if !rest.is_empty() {
        if let Some(stripped) = rest.strip_prefix('=') {
            (Some(stripped.to_string()), true, 0)
        } else {
            (Some(rest.to_string()), false, 0)
        }
    } else {
        // Opt[1] == 0: next argv is the argument if it doesn't start '-'.
        if i + 1 < argc && !args[i + 1].starts_with('-') {
            (Some(args[i + 1].to_string()), false, 1)
        } else {
            (None, false, 1)
        }
    }
}

enum HandleResult {
    Fail,
    Ok {
        consumed_rest: bool,
        consumed_next: bool,
    },
}

/// `CommandLine::HandleOpt`.
#[allow(clippy::too_many_arguments)]
fn handle_opt(
    cfg: &mut Config,
    diags: &Diags,
    a: &OptDef,
    orig_opt: &str,
    argument: Option<String>,
    certain_arg: bool,
    inc_i: usize,
    precede_match: bool,
) -> HandleResult {
    match a.kind {
        OptKind::HasArg | OptKind::ConfigFile | OptKind::ArbItem => {
            let Some(arg) = argument else {
                diag(
                    diags,
                    'E',
                    format!("Option {orig_opt} requires an argument."),
                );
                return HandleResult::Fail;
            };
            // Opt += strlen(Opt); I += IncI — bundle rest and possibly the
            // next argv element are consumed.
            let consumed_next = inc_i == 1;
            match a.kind {
                OptKind::ConfigFile => {
                    if !read_config_file(cfg, diags, &arg, 0) {
                        return HandleResult::Fail;
                    }
                }
                OptKind::ArbItem => match arg.find('=') {
                    Some(eq) => cfg.set(&arg[..eq], &arg[eq + 1..]),
                    None => {
                        // argv[I] was already advanced by IncI, so the
                        // message names the consumed argument when the
                        // option took its value from the next element.
                        let shown = if inc_i == 1 { arg.as_str() } else { orig_opt };
                        diag(
                            diags,
                            'E',
                            format!(
                                "Option {shown}: Configuration item specification must have an =<val>."
                            ),
                        );
                        return HandleResult::Fail;
                    }
                },
                _ => cfg.set(a.conf, &arg),
            }
            HandleResult::Ok {
                consumed_rest: true,
                consumed_next,
            }
        }
        OptKind::IntLevel => {
            if let Some(arg) = &argument {
                // strtol base-10; full-string success sets the value.
                let t = arg.trim_start_matches(|c: char| c.is_ascii_whitespace());
                let (neg, ds) = if let Some(r) = t.strip_prefix('-') {
                    (true, r)
                } else if let Some(r) = t.strip_prefix('+') {
                    (false, r)
                } else {
                    (false, t)
                };
                let lead = arg.len() - t.len();
                let digits_end = ds
                    .char_indices()
                    .find(|&(_, c)| !c.is_ascii_digit())
                    .map(|(ix, _)| ix)
                    .unwrap_or(ds.len());
                if digits_end > 0 && lead + (t.len() - ds.len()) + digits_end == arg.len() {
                    // Entire string converted.
                    let v: u64 = ds[..digits_end].parse().unwrap_or(0);
                    let stored = if neg { v.wrapping_neg() } else { v };
                    cfg.set(a.conf, &stored.to_string());
                    return HandleResult::Ok {
                        consumed_rest: true,
                        consumed_next: inc_i == 1,
                    };
                }
                if digits_end == 0 && certain_arg {
                    diag(
                        diags,
                        'E',
                        format!("Option {orig_opt} requires an integer argument, not '{arg}'"),
                    );
                    return HandleResult::Fail;
                }
            }
            // Increase the level; argument is NOT consumed.
            let cur = cfg.find_i(a.conf, 0);
            cfg.set(a.conf, &(cur + 1).to_string());
            HandleResult::Ok {
                consumed_rest: false,
                consumed_next: false,
            }
        }
        OptKind::Bool => {
            // Argument chain like the C++ while(1): the real argument
            // (attached `=`, or peeked next argv) is tried first; when
            // absent or unrecognized and this was a `--no-` match, the
            // synthetic "no" word (CertainArg, never consumes argv) is
            // tried next.
            let mut arg: Option<(String, bool, bool)> = argument.map(|a| (a, certain_arg, false));
            let mut tried_buffer = false;
            loop {
                if arg.is_none() {
                    if !precede_match || tried_buffer {
                        break;
                    }
                    tried_buffer = true;
                    arg = Some(("no".to_string(), true, true));
                }
                let (sa, certain, is_buffer) = arg.take().unwrap();
                if let Some(v) = apt_config::string_to_bool_opt(&sa) {
                    cfg.set(a.conf, &if v { 1 } else { 0 }.to_string());
                    if is_buffer {
                        // Argument == Buffer → no Opt/I advancement.
                        return HandleResult::Ok {
                            consumed_rest: false,
                            consumed_next: false,
                        };
                    }
                    return HandleResult::Ok {
                        consumed_rest: true,
                        consumed_next: inc_i == 1,
                    };
                }
                if certain {
                    diag(
                        diags,
                        'E',
                        format!("Sense {sa} is not understood, try true or false."),
                    );
                    return HandleResult::Fail;
                }
                // Argument = 0 → loop again (buffer fallback or break).
            }
            // Indeterminate sense: InvBoolean → 0 else 1. apt-config has
            // no InvBoolean options.
            cfg.set(a.conf, "1");
            HandleResult::Ok {
                consumed_rest: false,
                consumed_next: false,
            }
        }
    }
}
// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

fn shell_quote(s: &str) -> String {
    // SubstVar(val, "'", "'\\''") inside single quotes.
    let escaped = s.replace('\'', "'\\''");
    format!("'{escaped}'")
}

fn do_shell(cfg: &mut Config, diags: &Diags, file_list: &[String]) -> bool {
    // file_list[0] is the command; pairs start at index 1.
    let mut idx = 1usize;
    while idx < file_list.len() {
        let var = &file_list[idx];
        if idx + 1 >= file_list.len() || file_list[idx + 1].is_empty() {
            diag(diags, 'E', "Arguments not in pairs".to_string());
            return false;
        }
        let mut key = file_list[idx + 1].clone();
        if key.ends_with('/') {
            key.push('d');
        }
        if cfg.exists_any(&key) {
            let val = cfg.find_any(&key, "");
            println!("{var}={}", shell_quote(&val));
        }
        idx += 2;
    }
    true
}

fn do_dump(cfg: &Config, file_list: &[String]) -> bool {
    let empty = cfg.find_b("APT::Config::Dump::EmptyValue", true);
    let format = cfg.find("APT::Config::Dump::Format", "%F \"%v\";\n");
    let mut out = String::new();
    if file_list.len() == 1 {
        out.push_str(&cfg.dump(None, &format, empty));
    } else {
        for pat in &file_list[1..] {
            out.push_str(&cfg.dump(Some(pat), &format, empty));
        }
    }
    print!("{out}");
    let _ = std::io::stdout().flush();
    true
}

// ---------------------------------------------------------------------------
// Help / usage
// ---------------------------------------------------------------------------

/// Reference `apt-config` reports the APT suite version, not its own.
const APT_VERSION: &str = "2.8.4";

fn package_version() -> String {
    format!("apt {APT_VERSION} ({})", native_arch())
}

fn show_common_help(version_only: bool) -> i32 {
    println!("{}", package_version());
    if version_only {
        return 0;
    }
    // ShowHelp(CmdL) — verbatim reference text.
    println!("Usage: {PKG_NAME} [options] command");
    println!();
    println!("{PKG_NAME} is an interface to the configuration settings used by");
    println!("all APT tools, mainly intended for debugging and shell scripting.");
    println!();
    println!("Most used commands:");
    println!("  shell - get configuration values via shell evaluation");
    println!("  dump - show the active configuration setting");
    println!();
    println!("See {PKG_NAME}(8) for more information about the available commands.");
    println!("Configuration options and syntax is detailed in apt.conf(5).");
    println!("Information about how to configure sources can be found in sources.list(5).");
    println!("Package and version choices can be expressed via apt_preferences(5).");
    println!("Security details are available in apt-secure(8).");
    0
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

fn main() -> ExitCode {
    let argv: Vec<OsString> = std::env::args_os().collect();
    let argv: Vec<String> = argv
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
    let diags: Diags = Rc::new(RefCell::new(Vec::new()));
    let mut cfg = Config::new();

    // Phase 1: pkgInitConfig.
    if !pkg_init_config(&mut cfg, &diags) {
        dump_errors(&diags);
        return ExitCode::from(100);
    }

    // Phase 2: BinarySpecificConfiguration.
    binary_specific_configuration(&mut cfg);

    // Phase 3: GetCommand.
    let commands: [&'static str; 3] = ["help", "shell", "dump"];
    let cmd_called = get_command(&commands, &argv);

    // BinaryCommandSpecificConfiguration — no-op for apt-config.
    cfg.move_subtree(&format!("Binary::{}", cfg.find("Binary", "")), None, false);

    // Phase 4: CommandLine::Parse.
    let defs = opt_defs(cmd_called);
    let outcome = cmdline_parse(&mut cfg, &diags, &defs, &argv);
    let parse_ok = outcome.ok;

    // Phase 5: pkgInitSystem.
    if parse_ok {
        pkg_init_system(&mut cfg);
    }

    if !parse_ok {
        if cfg.find_b("version", false) {
            show_common_help(true);
        }
        dump_errors(&diags);
        return ExitCode::from(100);
    }

    // Help / version / no-command.
    let help = cfg.find_b("help", false);
    let version = cfg.find_b("version", false);
    let file0 = outcome.files.first().map(|s| s.as_str());
    if help || version || file0 == Some("help") {
        let code = show_common_help(version);
        return ExitCode::from(code as u8);
    }
    if outcome.files.is_empty() {
        show_common_help(false);
        return ExitCode::from(1);
    }

    // Phase 6: post-processing rebuilds.
    let langs = get_languages(&cfg);
    cfg.clear("Acquire::Languages");
    for l in &langs {
        cfg.set("Acquire::Languages::", l);
    }

    let archs = get_architectures(&cfg);
    cfg.clear("APT::Architectures");
    for a in &archs {
        cfg.set("APT::Architectures::", a);
    }

    // Compressor names map (config key → display name).
    let conf_prefix = "APT::Compressor::";
    let mut names: Vec<(String, String)> = Vec::new(); // (display, key)
    for key in cfg.find_vector("APT::Compressor", "", true) {
        let comp = format!("{conf_prefix}{key}::Name");
        let disp = cfg.find(&comp, &key);
        if !names.iter().any(|(d, _)| d == &disp) {
            names.push((disp, key));
        }
    }
    let compressors = get_compressors(&mut cfg);
    cfg.clear("APT::Compressor");
    for c in &compressors {
        let key = names
            .iter()
            .find(|(d, _)| d == &c.name)
            .map(|(_, k)| k.clone())
            .unwrap_or_else(|| c.name.clone());
        let comp = format!("{conf_prefix}{key}::");
        cfg.set(&format!("{comp}Name"), &c.name);
        cfg.set(&format!("{comp}Extension"), &c.extension);
        cfg.set(&format!("{comp}Binary"), &c.binary);
        cfg.set(&format!("{comp}Cost"), &c.cost.to_string());
        for a in &c.compress_args {
            cfg.set(&format!("{comp}CompressArg::"), a);
        }
        for a in &c.uncompress_args {
            cfg.set(&format!("{comp}UncompressArg::"), a);
        }
    }

    let profiles = get_build_profiles(&mut cfg);
    cfg.clear("APT::Build-Profiles");
    for p in &profiles {
        cfg.set("APT::Build-Profiles::", p);
    }

    // Phase 7: dispatch.
    let cmd = file0.unwrap_or("");
    let returned = match cmd {
        "shell" => do_shell(&mut cfg, &diags, &outcome.files),
        "dump" => do_dump(&cfg, &outcome.files),
        "help" => unreachable!(),
        other => {
            diag(&diags, 'E', format!("Invalid operation {other}"));
            false
        }
    };
    if !returned && !has_error(&diags) {
        diag(&diags, 'E', "Handler silently failed".to_string());
    }

    dump_errors(&diags);
    for w in cfg.warnings.drain(..) {
        eprintln!("W: {w}");
    }
    if has_error(&diags) {
        ExitCode::from(100)
    } else {
        ExitCode::SUCCESS
    }
}

/// `CommandLine::GetCommand`.
fn get_command(commands: &[&'static str], argv: &[String]) -> Option<&'static str> {
    // '--' handling.
    for (i, a) in argv.iter().enumerate().skip(1) {
        if a == "--" {
            for a in argv.iter().take(i).skip(1) {
                if let Some(c) = commands.iter().find(|&&c| a == c) {
                    return Some(c);
                }
            }
            if i + 1 < argv.len() {
                if let Some(c) = commands.iter().find(|&&c| argv[i + 1] == *c) {
                    return Some(*c);
                }
            }
            return None;
        }
    }
    for a in argv.iter().skip(1) {
        if a.starts_with('-') {
            continue;
        }
        if let Some(c) = commands.iter().find(|&&c| a == c) {
            return Some(c);
        }
    }
    None
}
