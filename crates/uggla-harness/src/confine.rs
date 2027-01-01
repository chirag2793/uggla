//! Runs a harness program shut in: it sees the system read-only, none of the person's home folder
//! but what it needs, and none of the server's own keys.
//!
//! A harness runs its own tools on this computer. Asking before each one is the first guard, but
//! an approved command, or a harness that does not ask, could still read SSH keys or Uggla's own
//! database. So the whole program is started inside the operating system's sandbox:
//!
//! - **Linux:** `bwrap` (bubblewrap): read-only system, an empty home folder with only the
//!   listed folders put back, its own process list, and no `/run` (so no Docker socket and no
//!   session bus, through which a program could start others outside the sandbox).
//! - **macOS:** `sandbox-exec` (Seatbelt), with the same rules for files.
//! - **Elsewhere:** nothing to use, so only the environment is cleaned.
//!
//! The folder of Uggla's own database is hidden too, wherever it is (see [`hide_database`]).
//!
//! The network stays open: the program must reach its model provider and Uggla on this computer.
//!
//! `UGGLA_HARNESS_CONFINE` is `required` (the default on Linux and macOS: no harness starts
//! without it), `auto` (the default elsewhere: confine where this computer can) or `off` (the
//! default for a program that is [`Confine::open_by_default`], which is Antigravity). A shared
//! server does not start a harness at all: the network stays open to it, and there it would be the
//! network of the server everyone shares.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, RwLock};

use serde::{Deserialize, Serialize};
use tokio::process::Command;

use crate::acp::AcpSpawnSpec;

/// What a harness program may touch besides the system.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Confine {
    /// Folders it may change, created if missing.
    pub writable: Vec<PathBuf>,
    /// Files and folders in the home folder it may read.
    pub readable: Vec<PathBuf>,
    /// The program puts its own operating-system sandbox around every command it runs, and that
    /// sandbox cannot start inside another one here (Seatbelt does not nest).
    pub nests_seatbelt: bool,
    /// It is shut in only when `UGGLA_HARNESS_CONFINE` asks for it: it works beside Uggla, with
    /// the person's own sign-in, and uses the bot's computer through Uggla's tools.
    pub open_by_default: bool,
}

/// How a harness is shut in on this computer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confinement {
    Bubblewrap,
    Seatbelt,
    /// The program's own sandbox, around the commands it runs.
    Own,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    Auto,
    Required,
    Off,
}

/// Linux and macOS have something to shut a harness in with, so going without is a choice the
/// person makes, not something that happens because a package is missing.
const DEFAULT_MODE: Mode = if cfg!(any(target_os = "linux", target_os = "macos")) {
    Mode::Required
} else {
    Mode::Auto
};

fn mode_from(value: Option<&str>) -> Mode {
    match value.map(str::trim).map(str::to_ascii_lowercase).as_deref() {
        None | Some("") => DEFAULT_MODE,
        Some("auto") => Mode::Auto,
        Some("off") => Mode::Off,
        // A value nobody understands must not quietly mean "off".
        Some(_) => Mode::Required,
    }
}

fn mode_for(needs: &Confine, value: Option<&str>) -> Mode {
    if needs.open_by_default && value.is_none_or(|v| v.trim().is_empty()) {
        return Mode::Off;
    }
    mode_from(value)
}

fn mode(needs: &Confine) -> Mode {
    mode_for(
        needs,
        std::env::var("UGGLA_HARNESS_CONFINE").ok().as_deref(),
    )
}

/// The sandbox this computer can use, tried once.
pub fn available() -> Confinement {
    static FOUND: OnceLock<Confinement> = OnceLock::new();
    *FOUND.get_or_init(probe)
}

#[cfg(target_os = "linux")]
fn probe() -> Confinement {
    // Installed is not enough: some systems forbid the user namespaces it needs.
    let works = std::process::Command::new("bwrap")
        .args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"])
        .args(["--unshare-pid", "--", "true"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if works {
        Confinement::Bubblewrap
    } else {
        Confinement::None
    }
}

#[cfg(target_os = "macos")]
fn probe() -> Confinement {
    if Path::new(SEATBELT).is_file() {
        Confinement::Seatbelt
    } else {
        Confinement::None
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
fn probe() -> Confinement {
    Confinement::None
}

/// How a program with these needs would be shut in if started now.
#[must_use]
pub fn planned(needs: &Confine) -> Confinement {
    if mode(needs) == Mode::Off {
        return Confinement::None;
    }
    match available() {
        Confinement::Seatbelt if needs.nests_seatbelt => Confinement::Own,
        other => other,
    }
}

/// Whether `UGGLA_HARNESS_CONFINE` asks for a program with these needs to be shut in.
pub(crate) fn asked_for(needs: &Confine) -> bool {
    mode(needs) != Mode::Off
}

/// Whether a harness may be used here.
pub(crate) fn allowed(needs: &Confine, shared: bool) -> Result<(), String> {
    allowed_in(mode(needs), planned(needs), shared)
}

fn allowed_in(mode: Mode, planned: Confinement, shared: bool) -> Result<(), String> {
    if shared {
        return Err(
            "Coding agents are turned off on a shared server: they would run on the server itself, \
             with its network."
                .into(),
        );
    }
    if planned != Confinement::None || mode != Mode::Required {
        return Ok(());
    }
    Err(
        "Uggla could not shut this program in, so it was not started: it would run with all your \
         rights. On Linux, install bubblewrap (`bwrap`) and allow unprivileged user namespaces. \
         To run it without, set UGGLA_HARNESS_CONFINE=off. See docs/harnesses.md."
            .into(),
    )
}

/// Environment variables passed on to a harness. Everything else stays behind, above all the
/// server's own keys. A key the harness needs is added by its adapter.
fn passes(name: &str) -> bool {
    const KEEP: [&str; 34] = [
        "PATH",
        "HOME",
        "USER",
        "LOGNAME",
        "SHELL",
        "LANG",
        "LANGUAGE",
        "TERM",
        "TZ",
        "TMPDIR",
        "LD_LIBRARY_PATH",
        "DYLD_FALLBACK_LIBRARY_PATH",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "NODE_EXTRA_CA_CERTS",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        // Windows programs do not start without these.
        "SYSTEMROOT",
        "SYSTEMDRIVE",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "USERNAME",
        "HOMEDRIVE",
        "HOMEPATH",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMDATA",
        "PROGRAMFILES",
    ];
    let name = name.to_ascii_uppercase();
    KEEP.contains(&name.as_str()) || name.starts_with("LC_")
}

fn child_env(
    server: impl Iterator<Item = (OsString, OsString)>,
    own: &[(String, String)],
) -> Vec<(OsString, OsString)> {
    server
        .filter(|(k, _)| k.to_str().is_some_and(passes))
        .chain(own.iter().map(|(k, v)| (k.into(), v.into())))
        .collect()
}

/// The command that starts `spec`, shut in as far as this computer allows.
pub(crate) fn command(spec: &AcpSpawnSpec) -> std::io::Result<Command> {
    let how = spec.confine.as_ref().map_or(Confinement::None, planned);
    if let Some(needs) = &spec.confine {
        allowed(needs, false).map_err(std::io::Error::other)?;
    }
    let needs = spec.confine.clone().unwrap_or_default();
    for dir in &needs.writable {
        std::fs::create_dir_all(dir)?;
    }
    let mut cmd = match how {
        Confinement::Bubblewrap => {
            let mut cmd = Command::new("bwrap");
            cmd.args(bwrap_args(&needs, &Surroundings::here(&spec.program)));
            cmd.arg("--").arg(&spec.program);
            cmd
        }
        Confinement::Seatbelt => {
            let (profile, params) = seatbelt(&needs, &Surroundings::here(&spec.program));
            let mut cmd = Command::new(SEATBELT);
            for (name, path) in params {
                let mut define = OsString::from(format!("{name}="));
                define.push(path);
                cmd.arg("-D").arg(define);
            }
            cmd.arg("-p").arg(profile).arg("--").arg(&spec.program);
            cmd
        }
        Confinement::Own | Confinement::None => Command::new(&spec.program),
    };
    cmd.args(&spec.args)
        .env_clear()
        .envs(child_env(std::env::vars_os(), &spec.env));
    Ok(cmd)
}

/// Absolute, so a program of the same name on `PATH` is never used.
const SEATBELT: &str = "/usr/bin/sandbox-exec";

static DATABASE: RwLock<Option<PathBuf>> = RwLock::new(None);

/// Tells where the server's database is, so no harness started from now on can read it, the files
/// beside it that belong to it (its journal, the sign-in, the keys' salt) or its backups there.
pub fn hide_database(file: &Path) {
    if let Ok(mut slot) = DATABASE.write() {
        *slot = Some(file.to_path_buf());
    }
}

fn database() -> Option<PathBuf> {
    DATABASE.read().ok().and_then(|d| d.clone()).or_else(|| {
        std::env::var_os("UGGLA_DB_PATH")
            .filter(|p| !p.is_empty())
            .map(PathBuf::from)
    })
}

/// What to hide of the database, for given folders that are mounted into the sandbox.
#[derive(Debug, Default, PartialEq, Eq)]
struct DatabaseCover {
    /// Its folder, emptied before anything is put back.
    before: Option<PathBuf>,
    /// What is covered last, over whatever was put back: whether each is a folder.
    after: Vec<(PathBuf, bool)>,
}

/// Folders of the system without which nothing runs. A database in one is hidden file by file.
fn holds_the_system(dir: &Path) -> bool {
    dir.components().count() <= 1
        || [
            "/usr", "/bin", "/sbin", "/lib", "/lib64", "/etc", "/dev", "/proc", "/sys", "/nix",
            "/System", "/Library",
        ]
        .iter()
        .any(|s| dir.starts_with(s))
        || [
            "/opt",
            "/var",
            "/private",
            "/private/var",
            "/Users",
            "/Applications",
        ]
        .iter()
        .any(|s| dir == Path::new(s))
}

/// `mounted` is what is put back, really placed, and `program` what is started.
fn cover_database(file: Option<&Path>, mounted: &[&PathBuf], program: &Path) -> DatabaseCover {
    let Some(file) = file.and_then(|f| std::path::absolute(f).ok()) else {
        return DatabaseCover::default();
    };
    let (Some(dir), Some(stem)) = (
        file.parent().and_then(|d| d.canonicalize().ok()),
        file.file_stem(),
    ) else {
        return DatabaseCover::default();
    };
    let inside = mounted.iter().any(|m| dir.starts_with(m) && dir != **m);
    let is_mounted = mounted.iter().any(|m| dir == **m);
    if !holds_the_system(&dir) && !program.starts_with(&dir) && !is_mounted {
        return if inside {
            DatabaseCover {
                before: None,
                after: vec![(dir, true)],
            }
        } else {
            DatabaseCover {
                before: Some(dir),
                after: Vec::new(),
            }
        };
    }
    // The folder is needed, so only what belongs to the database goes: `uggla.db`, `uggla.db-wal`,
    // `uggla.salt`, `uggla.credentials.json`, `uggla.sandboxes`.
    let stem = stem.to_string_lossy().into_owned();
    let mut after: Vec<(PathBuf, bool)> = std::fs::read_dir(&dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.strip_prefix(&stem)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '-']))
        })
        // A link leads out of the folder, so what it leads to is covered.
        .filter_map(|e| e.path().canonicalize().ok())
        .map(|p| (p.is_dir(), p))
        .map(|(is_dir, p)| (p, is_dir))
        .collect();
    after.sort();
    DatabaseCover {
        before: None,
        after,
    }
}

/// What is around the program on this computer.
struct Surroundings {
    home: Option<PathBuf>,
    /// Folders to empty besides the home folder: where the server runs.
    hidden: Vec<PathBuf>,
    /// Parts of the home folder without which the program does not start.
    program_files: Vec<PathBuf>,
    /// The server's database.
    database: Option<PathBuf>,
    /// The program itself, where it really is.
    program: PathBuf,
}

impl Surroundings {
    fn here(program: &Path) -> Self {
        let home = crate::home_dir().and_then(|h| h.canonicalize().ok());
        let path = std::env::var_os("PATH").unwrap_or_default();
        let program_files = home
            .as_deref()
            .map(|h| program_files(h, program, std::env::split_paths(&path)))
            .unwrap_or_default();
        let real = program.canonicalize().unwrap_or_else(|_| program.into());
        let hidden = std::env::current_dir()
            .into_iter()
            // A `.env` file or a database may lie next to the server. Never a folder the program
            // itself needs, nor one so high up that it holds the whole system.
            .filter(|d| d.components().count() > 2 && !real.starts_with(d))
            .filter(|d| {
                !["/usr", "/opt", "/etc", "/bin", "/lib"]
                    .iter()
                    .any(|s| d.starts_with(s))
            })
            .collect();
        Self {
            home,
            hidden,
            program_files,
            database: database(),
            program: real,
        }
    }
}

/// The parts of `home` that hold the program, its interpreter and the tools on `PATH`. Only
/// those: a prefix such as `~/.local` also holds keyrings and other programs' data.
fn program_files(home: &Path, program: &Path, path: impl Iterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    let mut add = |p: PathBuf| {
        if p.starts_with(home) && p != home && p.exists() && !out.contains(&p) {
            out.push(p);
        }
    };
    let mut node = None;
    for bin in path.chain(program.parent().map(Path::to_path_buf)) {
        // A Node installation keeps its programs in `bin` and what they run in `lib` beside it.
        if let Some(prefix) = bin.parent() {
            add(prefix.join("lib/node_modules"));
        }
        node = node.or_else(|| bin.join("node").canonicalize().ok());
        add(bin);
    }
    // `node` on `PATH` may be a link to an installation that is not on `PATH` itself.
    if let Some(node) = node {
        add(node);
    }
    if let Ok(real) = program.canonicalize() {
        // A link into a package needs the package, and the others it uses.
        let package = real
            .ancestors()
            .filter(|a| a.file_name() == Some(OsStr::new("node_modules")))
            .last()
            .map(Path::to_path_buf);
        add(package.unwrap_or(real));
    }
    out
}

/// Where `path` really is, and the links on the way there. `bwrap` cannot mount onto a link, so
/// each link is put back as a link and only the real place is mounted.
fn follow(path: &Path) -> Option<(PathBuf, Vec<(PathBuf, PathBuf)>)> {
    let real = path.canonicalize().ok()?;
    let mut links = Vec::new();
    let mut todo: Vec<OsString> = path.iter().rev().map(OsStr::to_owned).collect();
    let mut at = PathBuf::new();
    while let Some(part) = todo.pop() {
        if part == "." {
            continue;
        }
        if part == ".." {
            at.pop();
            continue;
        }
        at.push(&part);
        // `canonicalize` has ruled out a loop.
        if let Ok(target) = std::fs::read_link(&at) {
            links.push((target.clone(), at.clone()));
            at.pop();
            todo.extend(target.iter().rev().map(OsStr::to_owned));
        }
    }
    Some((real, links))
}

fn bwrap_args(needs: &Confine, around: &Surroundings) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "--die-with-parent",
        "--new-session",
        "--unshare-pid",
        "--unshare-ipc",
        "--unshare-uts",
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/tmp",
        "--tmpfs",
        "/run",
        // `/etc/resolv.conf` often links into `/run`.
        "--ro-bind-try",
        "/run/systemd/resolve",
        "/run/systemd/resolve",
        "--ro-bind-try",
        "/run/resolvconf",
        "/run/resolvconf",
        "--ro-bind-try",
        "/run/NetworkManager/resolv.conf",
        "/run/NetworkManager/resolv.conf",
    ]
    .into_iter()
    .map(Into::into)
    .collect();
    let mut emptied: Vec<PathBuf> = vec!["/tmp".into(), "/run".into()];
    emptied.extend(around.home.iter().chain(&around.hidden).cloned());
    let mut links: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut find = |paths: &mut dyn Iterator<Item = &PathBuf>| {
        let mut found: Vec<PathBuf> = Vec::new();
        for path in paths {
            let Some((real, on_the_way)) = follow(path) else {
                continue;
            };
            links.extend(on_the_way);
            // A link must not bring back a whole emptied folder.
            if !emptied.iter().any(|e| e.starts_with(&real)) {
                found.push(real);
            }
        }
        // The outer folder first; what lies in it comes with it.
        found.sort();
        found.dedup_by(|inner, outer| inner.starts_with(&*outer));
        found
    };
    let mut readable = find(&mut around.program_files.iter().chain(&needs.readable));
    let writable = find(&mut needs.writable.iter());
    let mounted: Vec<&PathBuf> = readable.iter().chain(&writable).collect();
    let cover = cover_database(around.database.as_deref(), &mounted, &around.program);
    if let Some(dir) = cover.before
        && !emptied.iter().any(|e| dir.starts_with(e))
    {
        emptied.push(dir);
    }
    // The outer folder first, or it would cover what was put back in an inner one. `/tmp` and
    // `/run` are empty already.
    let mut to_empty: Vec<&PathBuf> = emptied.iter().skip(2).collect();
    to_empty.sort();
    to_empty.dedup();
    for dir in to_empty {
        args.push("--tmpfs".into());
        args.push(dir.into());
    }
    // Everything else is there already, read-only.
    readable.retain(|p| emptied.iter().any(|e| p.starts_with(e)));
    // The writable ones last, so one inside a read-only folder stays writable.
    for (how, paths) in [("--ro-bind", &readable), ("--bind", &writable)] {
        for path in paths {
            args.push(how.into());
            args.push(path.into());
            args.push(path.into());
        }
    }
    links.sort();
    links.dedup();
    for (target, at) in links {
        // A link inside a mounted folder came with it, and one outside was never hidden.
        if emptied.iter().any(|e| at.starts_with(e))
            && !readable.iter().chain(&writable).any(|p| at.starts_with(p))
        {
            args.push("--symlink".into());
            args.push(target.into());
            args.push(at.into());
        }
    }
    for (path, is_dir) in cover.after {
        // What lies in an emptied folder and was not put back is gone already.
        if emptied.iter().any(|e| path.starts_with(e))
            && !readable
                .iter()
                .chain(&writable)
                .any(|p| path.starts_with(p))
        {
            continue;
        }
        if is_dir {
            args.push("--tmpfs".into());
        } else {
            args.extend(["--ro-bind", "/dev/null"].map(OsString::from));
        }
        args.push(path.into());
    }
    args
}

/// A Seatbelt profile and the paths it names. The last rule that matches wins.
fn seatbelt(needs: &Confine, around: &Surroundings) -> (String, Vec<(String, PathBuf)>) {
    let mut params: Vec<(String, PathBuf)> = Vec::new();
    let real = |p: &PathBuf| p.canonicalize().unwrap_or_else(|_| p.clone());
    let put_back: Vec<PathBuf> = around
        .program_files
        .iter()
        .chain(&needs.readable)
        .chain(&needs.writable)
        .map(real)
        .collect();
    let mounted: Vec<&PathBuf> = put_back.iter().collect();
    let cover = cover_database(around.database.as_deref(), &mounted, &around.program);
    // Paths go in as parameters, never into the text, so no name can add a rule.
    let mut list = |prefix: &str, paths: &mut dyn Iterator<Item = &PathBuf>| {
        let mut rules = String::new();
        for path in paths {
            let name = format!("{prefix}{}", params.len());
            rules.push_str(&format!(" (subpath (param \"{name}\"))"));
            let real = path.canonicalize().unwrap_or_else(|_| path.clone());
            params.push((name, real));
        }
        rules
    };
    let hidden = list(
        "HIDE",
        &mut around
            .home
            .iter()
            .chain(&around.hidden)
            .chain(&cover.before),
    );
    let readable = list(
        "READ",
        &mut around.program_files.iter().chain(&needs.readable),
    );
    let writable = list("WRITE", &mut needs.writable.iter());
    let covered = list("COVER", &mut cover.after.iter().map(|(p, _)| p));
    let mut text = String::from("(version 1)\n(allow default)\n(deny file-write*)\n");
    let mut rule = |head: &str, paths: &str| {
        if !paths.is_empty() {
            text.push_str(&format!("({head}{paths})\n"));
        }
    };
    rule("deny file-read-data", &hidden);
    rule("allow file-read*", &readable);
    rule("allow file-read* file-write*", &writable);
    rule("deny file-read* file-write*", &covered);
    text.push_str(
        "(allow file-write* (subpath \"/private/tmp\") (subpath \"/private/var/folders\") \
         (subpath \"/dev\"))\n\
         (deny network-outbound (literal \"/private/var/run/docker.sock\"))\n",
    );
    (text, params)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn around(home: &Path) -> Surroundings {
        Surroundings {
            home: Some(home.into()),
            hidden: Vec::new(),
            program_files: Vec::new(),
            database: None,
            program: "/bin/sh".into(),
        }
    }

    #[test]
    fn the_servers_own_keys_stay_behind() {
        let server = [
            ("PATH", "/usr/bin"),
            ("LC_ALL", "C"),
            ("UGGLA_MASTER_KEY", "canary"),
            ("ANTHROPIC_API_KEY", "canary"),
            ("DATABASE_URL", "canary"),
        ]
        .map(|(k, v)| (OsString::from(k), OsString::from(v)));
        let env = child_env(server.into_iter(), &[("OWN".into(), "yes".into())]);
        let names: Vec<_> = env.iter().filter_map(|(k, _)| k.to_str()).collect();
        assert_eq!(names, ["PATH", "LC_ALL", "OWN"]);
    }

    #[test]
    fn an_unknown_setting_is_the_strict_one() {
        assert_eq!(mode_from(None), DEFAULT_MODE);
        assert_eq!(mode_from(Some(" ")), DEFAULT_MODE);
        assert_eq!(mode_from(Some(" Auto ")), Mode::Auto);
        assert_eq!(mode_from(Some("off")), Mode::Off);
        assert_eq!(mode_from(Some("flase")), Mode::Required);

        // Set, it counts for every program. Not set, one may have a default of its own.
        let open = Confine {
            open_by_default: true,
            ..Confine::default()
        };
        for unset in [None, Some(""), Some(" ")] {
            assert_eq!(mode_for(&open, unset), Mode::Off);
            assert_eq!(mode_for(&Confine::default(), unset), DEFAULT_MODE);
        }
        assert_eq!(mode_for(&open, Some("required")), Mode::Required);
        assert_eq!(mode_for(&open, Some("auto")), Mode::Auto);
        assert_eq!(mode_for(&open, Some("flase")), Mode::Required);
    }

    #[test]
    fn a_harness_that_can_not_be_shut_in_does_not_start_unless_the_person_says_so() {
        if cfg!(any(target_os = "linux", target_os = "macos")) {
            assert!(allowed_in(mode_from(None), Confinement::None, false).is_err());
        }
        assert!(allowed_in(Mode::Required, Confinement::Bubblewrap, false).is_ok());
        assert!(allowed_in(Mode::Auto, Confinement::None, false).is_ok());
        assert!(allowed_in(Mode::Off, Confinement::None, false).is_ok());
    }

    #[test]
    fn a_shared_server_starts_no_harness() {
        for how in [Confinement::None, Confinement::Bubblewrap] {
            assert!(allowed_in(Mode::Off, how, true).is_err());
        }
    }

    #[test]
    fn a_seatbelt_path_can_not_add_a_rule() {
        let home = PathBuf::from("/Users/x\") (allow file-read*) (\"");
        let needs = Confine {
            writable: vec!["/Users/x/ws".into()],
            ..Confine::default()
        };
        let (text, params) = seatbelt(&needs, &around(&home));
        assert!(!text.contains("Users"), "{text}");
        assert_eq!(params.len(), 2);
        let deny = text.find("deny file-read-data").unwrap();
        assert!(deny < text.find("(param \"WRITE1\")").unwrap(), "{text}");
    }

    #[test]
    fn only_the_programs_part_of_the_home_folder_is_shown() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let node = home.join(".nvm/v22");
        std::fs::create_dir_all(node.join("bin")).unwrap();
        std::fs::create_dir_all(node.join("lib/node_modules/pkg")).unwrap();
        std::fs::create_dir_all(home.join(".local/bin")).unwrap();
        std::fs::write(node.join("bin/tool"), "").unwrap();
        let shown = program_files(
            &home,
            &node.join("bin/tool"),
            [home.join(".local/bin"), home.clone(), "/usr/bin".into()].into_iter(),
        );
        assert!(shown.contains(&node.join("bin")) && shown.contains(&home.join(".local/bin")));
        assert!(shown.contains(&node.join("lib/node_modules")));
        assert!(!shown.contains(&home) && !shown.contains(&home.join(".local")));
        assert!(!shown.iter().any(|p| p.starts_with("/usr")));
    }

    /// The rules above say what is meant; this checks what a program really gets.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_shut_in_program_can_not_read_the_home_folder_or_write_outside_its_own() {
        if available() != Confinement::Bubblewrap {
            eprintln!("skipped: bwrap does not work here");
            return;
        }
        let dir = tempfile::Builder::new()
            .prefix("uggla-confine")
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .unwrap();
        let home = dir.path().join("home");
        let work = home.join("work");
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(home.join("id_rsa"), "canary-secret").unwrap();
        let script = format!(
            "cat {h}/id_rsa; echo hi > {h}/work/ok; echo no > {h}/outside; echo no > /etc/uggla; \
             ls /run/docker.sock; ps -e 2>/dev/null | wc -l; echo end",
            h = home.display()
        );
        let needs = Confine {
            writable: vec![work.clone()],
            ..Confine::default()
        };
        let out = Command::new("bwrap")
            .args(bwrap_args(&needs, &around(&home)))
            .args(["--", "sh", "-c", &script])
            .output()
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("end"), "{out:?}");
        assert!(!text.contains("canary-secret"));
        assert!(work.join("ok").exists(), "its own folder is writable");
        assert!(!home.join("outside").exists());
        assert!(!Path::new("/etc/uggla").exists());
    }

    #[test]
    fn a_database_is_covered_with_its_folder_or_else_file_by_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let data = root.join("data");
        std::fs::create_dir_all(data.join("uggla.sandboxes")).unwrap();
        for f in [
            "uggla.db",
            "uggla.db-wal",
            "uggla.credentials.json",
            "ugglab.txt",
        ] {
            std::fs::write(data.join(f), "").unwrap();
        }
        let db = data.join("uggla.db");
        let sh = Path::new("/bin/sh");
        let whole = cover_database(Some(&db), &[], sh);
        assert_eq!(whole.before.as_ref(), Some(&data));
        assert!(whole.after.is_empty());
        // Put back with a folder around it: covered again afterwards.
        let around = cover_database(Some(&db), &[&root], sh);
        assert_eq!(around.after, [(data.clone(), true)]);
        // The folder itself is needed.
        let by_file = [
            (data.join("uggla.credentials.json"), false),
            (db.clone(), false),
            (data.join("uggla.db-wal"), false),
            (data.join("uggla.sandboxes"), true),
        ];
        for cover in [
            cover_database(Some(&db), &[&data], sh),
            cover_database(Some(&db), &[], &data.join("agy")),
        ] {
            assert_eq!(cover.before, None);
            assert_eq!(cover.after, by_file);
        }
        assert_eq!(cover_database(None, &[], sh), DatabaseCover::default());
        assert!(holds_the_system(Path::new("/")) && holds_the_system(Path::new("/usr/local")));
        assert!(!holds_the_system(Path::new("/data")) && !holds_the_system(Path::new("/opt/u")));
    }

    #[test]
    fn a_seatbelt_profile_denies_the_database_last() {
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().canonicalize().unwrap();
        std::fs::create_dir(work.join("db")).unwrap();
        let needs = Confine {
            writable: vec![work.clone()],
            ..Confine::default()
        };
        let mut around = around(Path::new("/nowhere"));
        around.database = Some(work.join("db/uggla.db"));
        let (text, params) = seatbelt(&needs, &around);
        let deny = text
            .find("(deny file-read* file-write* (subpath (param \"COVER2\"")
            .unwrap();
        assert!(deny > text.find("WRITE1").unwrap(), "{text}");
        assert_eq!(params[2].1, work.join("db"));
    }

    /// A database outside the home folder and the server's folder, as `UGGLA_DB_PATH` allows, in
    /// each place it can be relative to what the program gets.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_shut_in_program_can_not_read_a_database_kept_anywhere() {
        if available() != Confinement::Bubblewrap {
            eprintln!("skipped: bwrap does not work here");
            return;
        }
        let dir = tempfile::Builder::new()
            .prefix("uggla-confine")
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (home, work) = (root.join("home"), root.join("home/work"));
        // Elsewhere, around the home folder, in the workspace, and the workspace itself.
        let places = [
            root.join("data"),
            root.clone(),
            work.join("db"),
            work.clone(),
        ];
        for place in places {
            std::fs::create_dir_all(&work).unwrap();
            std::fs::create_dir_all(&place).unwrap();
            for f in [
                "my.db",
                "my.db-wal",
                "my.db-shm",
                "my.salt",
                "my.credentials.json",
            ] {
                std::fs::write(place.join(f), "canary-secret").unwrap();
            }
            std::fs::write(work.join("notes"), "for the program").unwrap();
            let needs = Confine {
                writable: vec![work.clone()],
                ..Confine::default()
            };
            let mut around = around(&home);
            around.database = Some(place.join("my.db"));
            let out = Command::new("bwrap")
                .args(bwrap_args(&needs, &around))
                .args(["--", "sh", "-c"])
                .arg(format!(
                    "cat {p}/*; cat {w}/notes; echo hi > {w}/ok; echo end",
                    p = place.display(),
                    w = work.display()
                ))
                .output()
                .await
                .unwrap();
            let text = String::from_utf8_lossy(&out.stdout);
            assert!(text.contains("end"), "{place:?}: {out:?}");
            assert!(!text.contains("canary-secret"), "{place:?}: {text}");
            assert!(text.contains("for the program"), "{place:?}: {out:?}");
            assert!(work.join("ok").exists(), "{place:?}");
            std::fs::remove_dir_all(&work).unwrap();
        }
    }

    /// The layout of a Node version manager and of Claude Code's own installer: `~/.local` is
    /// also an npm prefix, and what is on `PATH` are links.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_program_behind_links_starts_and_the_rest_of_the_prefix_stays_hidden() {
        use std::os::unix::fs::{PermissionsExt as _, symlink};
        if available() != Confinement::Bubblewrap {
            eprintln!("skipped: bwrap does not work here");
            return;
        }
        let dir = tempfile::Builder::new()
            .prefix("uggla-confine")
            .tempdir_in(env!("CARGO_MANIFEST_DIR"))
            .unwrap();
        let home = dir.path().canonicalize().unwrap().join("home");
        let local = home.join(".local");
        for d in [
            "bin",
            "lib/node_modules",
            "share/keyrings",
            "share/tool/versions",
            "opt/node-v26/bin",
            "opt/node-v26/lib/node_modules/agent",
        ] {
            std::fs::create_dir_all(local.join(d)).unwrap();
        }
        std::fs::write(local.join("share/keyrings/login"), "canary-secret").unwrap();
        std::fs::write(home.join("id_rsa"), "canary-secret").unwrap();
        let script = |path: PathBuf, text: &str| {
            std::fs::write(&path, text).unwrap();
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };
        // A stand-in for `node` that runs its script with the shell.
        script(
            local.join("opt/node-v26/bin/node"),
            "#!/bin/sh\nexec /bin/sh \"$@\"\n",
        );
        script(
            local.join("opt/node-v26/lib/node_modules/agent/main"),
            "#!/usr/bin/env node\necho started; tool; cat ~/.local/share/keyrings/login ~/id_rsa\n",
        );
        script(
            local.join("share/tool/versions/2"),
            "#!/bin/sh\necho tool-ran\n",
        );
        symlink("node-v26", local.join("opt/node")).unwrap();
        symlink(
            "../lib/node_modules/agent/main",
            local.join("opt/node-v26/bin/agent"),
        )
        .unwrap();
        symlink(local.join("share/tool/versions/2"), local.join("bin/tool")).unwrap();
        // On `PATH`, yet the whole home folder: must not bring it back.
        symlink(".", home.join("all")).unwrap();

        let program = local.join("opt/node/bin/agent");
        let path = [
            local.join("bin"),
            local.join("opt/node/bin"),
            home.join("all"),
            "/usr/bin".into(),
            "/bin".into(),
        ];
        let around = Surroundings {
            home: Some(home.clone()),
            hidden: Vec::new(),
            program_files: program_files(&home, &program, path.iter().cloned()),
            database: None,
            program: program.clone(),
        };
        let needs = Confine {
            writable: vec![home.join(".tool")],
            readable: vec![local.join("bin/tool")],
            ..Confine::default()
        };
        std::fs::create_dir_all(home.join(".tool")).unwrap();
        let out = Command::new("bwrap")
            .args(bwrap_args(&needs, &around))
            .arg("--")
            .arg(&program)
            .env("HOME", &home)
            .env("PATH", std::env::join_paths(&path).unwrap())
            .output()
            .await
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            text.contains("started") && text.contains("tool-ran"),
            "{out:?}"
        );
        assert!(!text.contains("canary-secret"), "{text}");
    }
}
