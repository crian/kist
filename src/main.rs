mod alt;
mod clone;
mod doctor;
mod encrypt;
mod git;
mod hooks;
mod meta;
mod perms;
mod sys;

use std::env;
use std::io::{self, Write};
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, ExitCode, Stdio};

use sys::Paths;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    #[cfg(unix)]
    reset_sigpipe();

    let args: Vec<String> = match env::args_os().skip(1).map(|a| a.into_string()).collect() {
        Ok(args) => args,
        Err(_) => {
            eprintln!("kist: command-line arguments must be valid UTF-8");
            return ExitCode::from(2);
        }
    };
    if args.is_empty() {
        print_help();
        return ExitCode::SUCCESS;
    }

    let cmd = args[0].as_str();
    match cmd {
        "-h" | "--help" | "help" => {
            print_help();
            return ExitCode::SUCCESS;
        }
        "-V" | "--version" | "version" => {
            println!("kist {VERSION}");
            return ExitCode::SUCCESS;
        }
        _ => {}
    }

    let sub_args = &args[1..];
    let parsed = match parse_command(cmd, sub_args) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("kist: {e}");
            return ExitCode::from(2);
        }
    };

    let paths = match Paths::resolve() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("kist: {e}");
            return ExitCode::from(1);
        }
    };

    let pre = hooks::run_hook(&paths, "pre", cmd, None);
    if pre != 0 {
        return ExitCode::from(pre);
    }

    let exit_code = match cmd {
        "init" => {
            let force = parsed.flags.iter().any(|&f| f == "-f" || f == "--force");
            git::cmd_init(&paths, force)
        }
        "clone" => handle_clone(&paths, &parsed),
        "alt" => {
            let dry_run = parsed.flags.iter().any(|&f| f == "-n" || f == "--dry-run");
            alt::cmd_alt(&paths, dry_run)
        }
        "encrypt" => encrypt::cmd_encrypt(&paths),
        "decrypt" => {
            let list_only = parsed.flags.iter().any(|&f| f == "-l" || f == "--list");
            encrypt::cmd_decrypt(&paths, list_only)
        }
        "perms" => perms::cmd_perms(&paths),
        "meta" => meta::cmd_meta_sync(&paths),
        "hide" => {
            let h = meta::apply_hide(&paths);
            if h != 0 {
                h
            } else {
                meta::restore_meta(&paths)
            }
        }
        "bootstrap" => run_bootstrap(&paths),
        "list" => {
            let all = parsed.flags.iter().any(|&f| f == "-a" || f == "--all");
            git::cmd_list(&paths, all)
        }
        "enter" => git::cmd_enter(&paths, sub_args),
        "doctor" => doctor::cmd_doctor(&paths),
        "introspect" => handle_introspect(parsed.positionals.first().copied()),
        _ => {
            let is_checkout_family = matches!(
                cmd,
                "checkout"
                    | "switch"
                    | "merge"
                    | "rebase"
                    | "reset"
                    | "restore"
                    | "stash"
                    | "revert"
                    | "cherry-pick"
            );
            let mut res;
            if cmd == "pull" {
                res = handle_pull(&paths);
            } else if is_checkout_family {
                match guard_checkout_args(&paths, cmd, sub_args)
                    .and_then(|()| git::guard_local_trees(&paths))
                {
                    Ok(()) => res = git::run_git(&paths, &args),
                    Err(e) => {
                        eprintln!("kist: {e}");
                        res = 1;
                    }
                }
            } else {
                res = git::run_git(&paths, &args);
            }
            if res == 0 && (is_checkout_family || matches!(cmd, "pull" | "am")) {
                for step in [
                    meta::apply_hide(&paths),
                    meta::restore_meta(&paths),
                    alt::auto_alt(&paths),
                    perms::auto_perms(&paths),
                ] {
                    if step != 0 && res == 0 {
                        res = step;
                    }
                }
            } else if res == 0 && cmd == "commit" {
                meta::refresh_meta_state(&paths);
            }
            res
        }
    };

    let post = hooks::run_hook(&paths, "post", cmd, Some(exit_code));
    if exit_code == 0 && post != 0 {
        return ExitCode::from(post);
    }

    ExitCode::from(exit_code)
}

struct ParsedArgs<'a> {
    flags: Vec<&'a str>,
    values: Vec<(&'a str, &'a str)>,
    positionals: Vec<&'a str>,
}

fn parse_command<'a>(cmd: &str, sub_args: &'a [String]) -> Result<ParsedArgs<'a>, String> {
    match cmd {
        "init" => parse_args("init", sub_args, &["-f", "--force"], &[], 0),
        "clone" => {
            let p = parse_args(
                "clone",
                sub_args,
                &["--bootstrap", "--no-bootstrap"],
                &["-b", "--branch"],
                1,
            )?;
            if p.positionals.is_empty() {
                return Err(
                    "missing <url>; usage: kist clone [-b <branch>] [--bootstrap|--no-bootstrap] <url>"
                        .to_string(),
                );
            }
            if p.flags.contains(&"--bootstrap") && p.flags.contains(&"--no-bootstrap") {
                return Err("--bootstrap and --no-bootstrap cannot be used together".to_string());
            }
            Ok(p)
        }
        "alt" => parse_args("alt", sub_args, &["-n", "--dry-run"], &[], 0),
        "decrypt" => parse_args("decrypt", sub_args, &["-l", "--list"], &[], 0),
        "list" => parse_args("list", sub_args, &["-a", "--all"], &[], 0),
        "encrypt" | "perms" | "meta" | "hide" | "bootstrap" | "doctor" => {
            parse_args(cmd, sub_args, &[], &[], 0)
        }
        "introspect" => {
            let p = parse_args("introspect", sub_args, &[], &[], 1)?;
            match p.positionals.first().copied() {
                Some("commands" | "configs") => Ok(p),
                Some(other) => Err(format!(
                    "unknown introspect category '{other}' (expected 'commands' or 'configs')"
                )),
                None => Err(
                    "missing introspect category; usage: kist introspect <commands|configs>"
                        .to_string(),
                ),
            }
        }
        "pull" => {
            if sub_args.is_empty() {
                Ok(ParsedArgs {
                    flags: Vec::new(),
                    values: Vec::new(),
                    positionals: Vec::new(),
                })
            } else {
                Err("'kist pull' takes no arguments; use 'kist fetch <args>' followed by 'kist merge FETCH_HEAD' (or plain git) instead".to_string())
            }
        }
        _ => Ok(ParsedArgs {
            flags: Vec::new(),
            values: Vec::new(),
            positionals: Vec::new(),
        }),
    }
}

fn parse_args<'a>(
    cmd: &str,
    args: &'a [String],
    flags: &[&str],
    value_opts: &[&str],
    max_pos: usize,
) -> Result<ParsedArgs<'a>, String> {
    let mut parsed = ParsedArgs {
        flags: Vec::new(),
        values: Vec::new(),
        positionals: Vec::new(),
    };
    let mut options_done = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if !options_done && arg == "--" {
            options_done = true;
            i += 1;
            continue;
        }
        if options_done || !arg.starts_with('-') || arg == "-" {
            if parsed.positionals.len() >= max_pos {
                return Err(format!("unexpected argument '{arg}'"));
            }
            parsed.positionals.push(arg);
            i += 1;
            continue;
        }
        if flags.contains(&arg) {
            parsed.flags.push(arg);
            i += 1;
            continue;
        }
        if value_opts.contains(&arg) {
            if i + 1 >= args.len() {
                return Err(format!("option '{arg}' requires a value"));
            }
            parsed.values.push((arg, args[i + 1].as_str()));
            i += 2;
            continue;
        }
        if let Some((name, value)) = arg.split_once('=')
            && name.starts_with("--")
            && value_opts.contains(&name)
        {
            parsed.values.push((name, value));
            i += 1;
            continue;
        }
        return Err(format!(
            "unknown option '{arg}' for '{cmd}' (see 'kist help')"
        ));
    }
    Ok(parsed)
}

fn handle_pull(paths: &Paths) -> u8 {
    let res = git::run_git(paths, &["fetch".into()]);
    if res != 0 {
        return res;
    }
    let upstream = git::git_output(
        paths,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            "@{upstream}",
        ],
    )
    .map(|s| s.trim().to_string())
    .filter(|s| !s.is_empty());
    let Some(upstream) = upstream else {
        let branch = git::git_output(paths, &["symbolic-ref", "--quiet", "--short", "HEAD"])
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        match branch {
            None => {
                eprintln!("kist: detached HEAD has no upstream; check out a branch to pull")
            }
            Some(name) => {
                let key = format!("branch.{name}.merge");
                if sys::git_config_get(paths, &key).is_some() {
                    eprintln!(
                        "kist: upstream for branch '{name}' does not exist; fetch it first or set a valid upstream with 'kist branch --set-upstream-to=origin/<branch>'"
                    );
                } else {
                    eprintln!(
                        "kist: no upstream configured for the current branch; set one with 'kist branch --set-upstream-to=origin/<branch>'"
                    );
                }
            }
        }
        return 1;
    };
    if let Err(e) = git::guard_local_trees(paths) {
        eprintln!("kist: {e}");
        return 1;
    }
    git::run_git(paths, &["merge".into(), upstream])
}

fn guard_checkout_args(paths: &Paths, _cmd: &str, sub_args: &[String]) -> Result<(), String> {
    let mut options_done = false;
    for arg in sub_args {
        if !options_done && arg == "--" {
            options_done = true;
            continue;
        }
        if !options_done && arg.starts_with('-') && arg != "-" {
            continue;
        }
        if let Some(sha) = git::resolve_commitish(paths, arg) {
            git::assert_no_internal_tree_paths(paths, &sha)?;
        } else if git::is_internal_rel_path(paths, arg) {
            return Err(format!(
                "refusing to check out internal path from repository: {arg}"
            ));
        }
    }
    Ok(())
}

fn handle_clone(paths: &Paths, parsed: &ParsedArgs) -> u8 {
    let u = parsed.positionals[0];
    let branch = parsed
        .values
        .iter()
        .find(|(name, _)| *name == "-b" || *name == "--branch")
        .map(|(_, value)| *value);
    let force_boot = parsed.flags.contains(&"--bootstrap");
    let no_boot = parsed.flags.contains(&"--no-bootstrap");

    let res = clone::cmd_clone(paths, u, branch);
    if res != 0 {
        return res;
    }

    let excl_res = match encrypt::update_auto_exclude(paths) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("kist: {e}");
            1
        }
    };

    let mut post_res = 0;
    for step in [
        meta::apply_hide(paths),
        meta::restore_meta(paths),
        alt::auto_alt(paths),
        perms::auto_perms(paths),
        excl_res,
    ] {
        if step != 0 && post_res == 0 {
            post_res = step;
        }
    }

    if post_res != 0 {
        return post_res;
    }

    maybe_run_bootstrap(paths, force_boot, no_boot)
}

fn maybe_run_bootstrap(paths: &Paths, force: bool, skip: bool) -> u8 {
    if skip {
        return 0;
    }
    let boot = paths.config_dir.join("bootstrap");
    if !boot.is_file() {
        return 0;
    }

    if force {
        return run_bootstrap(paths);
    }

    print!(
        "Bootstrap script found at {}. Run it now? [y/N] ",
        boot.display()
    );
    let _ = io::stdout().flush();
    let mut answer = String::new();
    if io::stdin().read_line(&mut answer).is_ok() {
        let a = answer.trim().to_ascii_lowercase();
        if a == "y" || a == "yes" {
            return run_bootstrap(paths);
        }
    }
    0
}

fn run_bootstrap(paths: &Paths) -> u8 {
    let boot = paths.config_dir.join("bootstrap");
    if !boot.is_file() {
        eprintln!("kist: bootstrap script not found at {}", boot.display());
        return 1;
    }

    let is_exec = boot
        .metadata()
        .map(|m| m.permissions().mode() & 0o111 != 0)
        .unwrap_or(false);
    if !is_exec {
        eprintln!(
            "kist: bootstrap script is not executable: {}",
            boot.display()
        );
        return 1;
    }

    let status = Command::new(&boot)
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .status();

    match status {
        Ok(s) => s.code().unwrap_or(1) as u8,
        Err(e) => {
            eprintln!("kist: failed to run bootstrap: {e}");
            1
        }
    }
}

fn handle_introspect(category: Option<&str>) -> u8 {
    match category {
        Some("commands") => {
            for c in [
                "init",
                "clone",
                "alt",
                "encrypt",
                "decrypt",
                "perms",
                "meta",
                "hide",
                "bootstrap",
                "list",
                "enter",
                "doctor",
                "introspect",
                "help",
                "version",
            ] {
                println!("{c}");
            }
            0
        }
        Some("configs") => {
            for k in [
                "local.class",
                "kist.hooks",
                "kist.auto-alt",
                "kist.auto-perms",
                "kist.cipher",
                "kist.age-recipient",
                "kist.age-identity",
                "kist.gpg-recipient",
            ] {
                println!("{k}");
            }
            0
        }
        _ => {
            eprintln!("Usage: kist introspect <commands|configs>");
            1
        }
    }
}

fn print_help() {
    println!(
        "kist {VERSION} - Minimalist, bare-repo dotfile manager

USAGE:
    kist <command> [args...]

COMMANDS:
    init [-f|--force]         Initialize a new bare dotfile repository
    clone [opts] <url>        Clone a dotfile repo and back up conflicts
    alt [-n|--dry-run]        Resolve ## alternate symlinks and templates
    encrypt                   Encrypt files listed in ~/.config/kist/encrypt
    decrypt [-l|--list]       Decrypt archive into $HOME (or list contents)
    perms                     Enforce secure permissions on SSH, GPG, and secrets
    meta                      Stage ~/.config/kist/meta/* into the repo root
    hide                      Apply sparse-checkout from ~/.config/kist/hide
    bootstrap                 Run ~/.config/kist/bootstrap
    list [-a|--all]           List tracked dotfiles
    enter [cmd...]            Spawn a subshell with GIT_DIR and GIT_WORK_TREE set
    doctor                    Check system info, paths, and external tools
    introspect <category>     Print internal commands or config keys
    help                      Show this help message
    version                   Show version information

Any other command is passed directly to git (e.g., kist status, kist add, kist commit, kist push)."
    );
}

#[cfg(unix)]
fn reset_sigpipe() {
    const SIGPIPE: std::ffi::c_int = 13;
    const SIG_DFL: usize = 0;
    const SIG_ERR: usize = usize::MAX;

    // SAFETY: `signal` is a plain C function; SIGPIPE is 13 on Linux, macOS,
    // FreeBSD, and OpenBSD, and SIG_DFL restores clean termination on EPIPE.
    unsafe extern "C" {
        fn signal(sig: std::ffi::c_int, handler: usize) -> usize;
    }

    let prev = unsafe { signal(SIGPIPE, SIG_DFL) };
    if prev == SIG_ERR {
        eprintln!("kist: warning: failed to reset SIGPIPE handler");
    }
}
