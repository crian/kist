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
            let force = args.iter().skip(1).any(|a| a == "-f" || a == "--force");
            git::cmd_init(&paths, force)
        }
        "clone" => handle_clone(&paths, &args[1..]),
        "alt" => {
            let dry_run = args.iter().skip(1).any(|a| a == "-n" || a == "--dry-run");
            alt::cmd_alt(&paths, dry_run)
        }
        "encrypt" => encrypt::cmd_encrypt(&paths),
        "decrypt" => {
            let list_only = args.iter().skip(1).any(|a| a == "-l" || a == "--list");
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
            let all = args.iter().skip(1).any(|a| a == "-a" || a == "--all");
            git::cmd_list(&paths, all)
        }
        "enter" => git::cmd_enter(&paths, &args[1..]),
        "doctor" => doctor::cmd_doctor(&paths),
        "introspect" => handle_introspect(args.get(1).map(String::as_str)),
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
            if is_checkout_family {
                match guard_checkout_args(&paths, cmd, &args[1..])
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

fn handle_clone(paths: &Paths, args: &[String]) -> u8 {
    let mut url: Option<&str> = None;
    let mut branch: Option<&str> = None;
    let mut force_boot = false;
    let mut no_boot = false;

    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-b" | "--branch" => {
                i += 1;
                if i < args.len() {
                    branch = Some(&args[i]);
                }
            }
            "--bootstrap" => force_boot = true,
            "--no-bootstrap" => no_boot = true,
            s if !s.starts_with('-') && url.is_none() => url = Some(s),
            _ => {}
        }
        i += 1;
    }

    let Some(u) = url else {
        eprintln!("Usage: kist clone [-b <branch>] [--bootstrap|--no-bootstrap] <url>");
        return 1;
    };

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
    init [-f]                 Initialize a new bare dotfile repository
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
