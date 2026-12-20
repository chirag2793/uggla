//! Runs the local server for the desktop window, and nothing Tauri-specific.
//!
//! The shell starts `server-local` as a child on a free loopback port with a fresh random
//! install token, waits until it answers, then points the window at it. The token is what lets
//! the window sign in without a password: only this process and its child know it, so another
//! program on the machine that finds the port still cannot get in.

use std::io::{Read as _, Write as _};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use rand::RngCore as _;

/// Picks a free port on the loopback interface.
pub fn free_loopback_port() -> std::io::Result<u16> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    Ok(listener.local_addr()?.port())
}

/// 32 random bytes as 64 hex characters.
#[must_use]
pub fn new_launch_token() -> String {
    let mut bytes = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// True when `GET /healthz` on `addr` answers 200.
#[must_use]
pub fn is_healthy(addr: SocketAddr) -> bool {
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(500)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let request = format!("GET /healthz HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n");
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut head = [0u8; 16];
    stream.read_exact(&mut head).is_ok() && head.starts_with(b"HTTP/1.1 200")
}

/// Waits for the server to answer, or gives up. `alive` reports whether the child still runs, so
/// a server that exited is reported at once instead of after the whole wait.
pub fn wait_until_healthy(
    addr: SocketAddr,
    timeout: Duration,
    mut alive: impl FnMut() -> bool,
) -> Result<(), String> {
    let start = Instant::now();
    loop {
        if is_healthy(addr) {
            return Ok(());
        }
        if !alive() {
            return Err("the Uggla server stopped while starting".into());
        }
        if start.elapsed() >= timeout {
            return Err(format!(
                "the Uggla server did not answer within {} seconds",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(Duration::from_millis(150));
    }
}

/// The script the window runs on every page load. It does something only on the server's own
/// origin, and only when there is no session: it signs in with the launch token and reloads.
/// It looks again every couple of seconds, so after "Log out" the window signs back in by
/// itself: the launch token never reaches the person, so there is nothing for them to type.
#[must_use]
pub fn sign_in_script(origin: &str, token: &str) -> String {
    // Both values are produced here (a loopback address and hex), never from outside, but they
    // are still written as JSON strings so nothing can break out of the literal.
    let origin = serde_json::Value::String(origin.to_string());
    let token = serde_json::Value::String(token.to_string());
    format!(
        "(function(){{if(location.origin!=={origin}){{return;}}var busy=false;\
         function check(){{if(busy){{return;}}busy=true;\
         fetch('/auth/session',{{credentials:'same-origin'}})\
         .then(function(r){{return r.json();}})\
         .then(function(s){{if(s&&s.authenticated){{return;}}\
         return fetch('/auth/local/login',{{method:'POST',credentials:'same-origin',\
         headers:{{'content-type':'application/json'}},body:JSON.stringify({{token:{token}}})}})\
         .then(function(r){{if(r.ok){{location.reload();}}}});}})\
         .catch(function(){{}}).then(function(){{busy=false;}});}}\
         check();setInterval(check,2000);}})();"
    )
}

/// Where the server program is: next to this program (installed, or both built into `target`).
#[must_use]
pub fn find_server_exe(own_exe: &Path) -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "server-local.exe"
    } else {
        "server-local"
    };
    let beside = own_exe.parent()?.join(name);
    beside.is_file().then_some(beside)
}

/// Where the built web app is: `UGGLA_WEB_DIR`, a `web` folder next to the program or in its
/// resources, or (for a development build) `apps/web/dist` above it.
#[must_use]
pub fn find_web_dir(own_exe: &Path, env_override: Option<PathBuf>) -> Option<PathBuf> {
    let has_index = |p: &Path| p.join("index.html").is_file();
    if let Some(dir) = env_override.filter(|d| has_index(d)) {
        return Some(dir);
    }
    let base = own_exe.parent()?;
    for candidate in [base.join("web"), base.join("resources").join("web")] {
        if has_index(&candidate) {
            return Some(candidate);
        }
    }
    base.ancestors()
        .map(|a| a.join("apps").join("web").join("dist"))
        .find(|d| has_index(d))
}

/// What the server child is told. Nothing else from this process is passed on that it did not
/// have already: the model provider, residency and sandbox settings come from the person's own
/// environment as they would for `server-local` itself.
pub struct ServerLaunch {
    pub exe: PathBuf,
    pub web_dir: PathBuf,
    pub addr: SocketAddr,
    pub token: String,
    pub log_file: Option<PathBuf>,
    /// Value for `UGGLA_SANDBOX` (`docker`) when bot computers should be on. `None` leaves the
    /// server's own environment alone, so a value the person set themselves always wins.
    pub sandbox: Option<&'static str>,
}

/// Which container engine, if any, is ready for bot computers. Docker Desktop's engine listens
/// on a named pipe; the pipe exists only while the engine runs.
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum DockerState {
    /// Engine answers: bot computers can start.
    Running,
    /// Docker Desktop is installed but not running.
    Stopped,
    /// No Docker Desktop found.
    Missing,
}

pub fn docker_state() -> DockerState {
    #[cfg(windows)]
    {
        // Looking at a named pipe can answer "all pipe instances are busy" while the engine is
        // serving someone else, so only a plain "not found" means the engine is down.
        let pipe = std::fs::metadata(r"\\.\pipe\docker_engine");
        if !matches!(&pipe, Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            return DockerState::Running;
        }
        let installed = ["ProgramFiles", "LOCALAPPDATA"].iter().any(|var| {
            std::env::var_os(var).is_some_and(|base| {
                let base = PathBuf::from(base);
                base.join("Docker").join("Docker Desktop.exe").exists()
                    || base
                        .join("Programs")
                        .join("DockerDesktop")
                        .join("Docker Desktop.exe")
                        .exists()
                    || base.join("DockerDesktop").exists()
            })
        });
        if installed {
            DockerState::Stopped
        } else {
            DockerState::Missing
        }
    }
    #[cfg(not(windows))]
    {
        if Path::new("/var/run/docker.sock").exists() {
            DockerState::Running
        } else {
            DockerState::Missing
        }
    }
}

/// Starts the server without a console window.
pub fn spawn_server(launch: &ServerLaunch) -> std::io::Result<Child> {
    let mut command = Command::new(&launch.exe);
    command
        .env("UGGLA_BIND_ADDR", launch.addr.to_string())
        .env("UGGLA_API_TOKEN", &launch.token)
        .env("UGGLA_WEB_DIR", &launch.web_dir)
        .stdin(Stdio::null());
    if let Some(engine) = launch.sandbox
        && std::env::var_os("UGGLA_SANDBOX").is_none()
    {
        command.env("UGGLA_SANDBOX", engine);
    }
    match launch.log_file.as_deref().map(open_log) {
        Some(Ok((out, err))) => {
            command.stdout(out).stderr(err);
        }
        _ => {
            command.stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // CREATE_NO_WINDOW: no console flashes up next to the app.
        command.creation_flags(0x0800_0000);
    }
    command.spawn()
}

/// The log file, opened twice (stdout and stderr), limited to this user.
fn open_log(path: &Path) -> std::io::Result<(Stdio, Stdio)> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(path)?;
    uggla_core::private_fs::restrict_to_owner(path)?;
    let second = file.try_clone()?;
    Ok((Stdio::from(file), Stdio::from(second)))
}

/// Is `pid` a running `server-local`? Used before stopping a leftover from a crashed shell, so
/// a recycled process id is never killed by mistake.
fn is_server_process(pid: u32) -> bool {
    #[cfg(windows)]
    let out = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV", "/NH"])
        .stdin(Stdio::null())
        .output();
    #[cfg(not(windows))]
    let out = Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "comm="])
        .stdin(Stdio::null())
        .output();
    out.is_ok_and(|o| String::from_utf8_lossy(&o.stdout).contains("server-local"))
}

fn kill_process(pid: u32) {
    #[cfg(windows)]
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    #[cfg(not(windows))]
    let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
}

/// If an earlier run of the shell died without stopping its server, stops that server (it still
/// holds the database) and forgets it. Only a process that is still `server-local` is touched.
pub fn stop_leftover_server(pid_file: &Path) {
    if let Some(pid) = std::fs::read_to_string(pid_file)
        .ok()
        .and_then(|t| t.trim().parse::<u32>().ok())
        && is_server_process(pid)
    {
        kill_process(pid);
        std::thread::sleep(Duration::from_millis(500));
    }
    let _ = std::fs::remove_file(pid_file);
}

/// Remembers the running server, so a later start can clean up after a crash.
pub fn remember_server(pid_file: &Path, pid: u32) {
    if let Some(dir) = pid_file.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(pid_file, pid.to_string());
}

/// The last lines of the server's log, for an error message.
#[must_use]
pub fn log_tail(path: &Path, lines: usize) -> String {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let all: Vec<&str> = text.lines().collect();
    all[all.len().saturating_sub(lines)..].join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launch_token_is_64_hex_characters_and_never_repeats() {
        let a = new_launch_token();
        let b = new_launch_token();
        assert_eq!(a.len(), 64);
        assert!(a.bytes().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn the_port_is_on_loopback_and_free() {
        let port = free_loopback_port().unwrap();
        assert!(port > 0);
        assert!(TcpListener::bind(("127.0.0.1", port)).is_ok());
    }

    #[test]
    fn health_is_true_only_for_a_200_from_healthz() {
        let serve = |reply: &'static str| {
            let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            let addr = listener.local_addr().unwrap();
            std::thread::spawn(move || {
                if let Ok((mut s, _)) = listener.accept() {
                    let mut buf = [0u8; 256];
                    let _ = s.read(&mut buf);
                    let _ = s.write_all(reply.as_bytes());
                }
            });
            addr
        };
        assert!(is_healthy(serve("HTTP/1.1 200 OK\r\n\r\n{}")));
        assert!(!is_healthy(serve(
            "HTTP/1.1 503 Service Unavailable\r\n\r\n"
        )));
        let closed = {
            let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            l.local_addr().unwrap()
        };
        assert!(!is_healthy(closed));
    }

    #[test]
    fn waiting_stops_at_once_when_the_server_has_exited() {
        let closed = {
            let l = TcpListener::bind(("127.0.0.1", 0)).unwrap();
            l.local_addr().unwrap()
        };
        let started = Instant::now();
        let err = wait_until_healthy(closed, Duration::from_secs(30), || false).unwrap_err();
        assert!(err.contains("stopped"));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn the_sign_in_script_names_one_origin_and_quotes_its_values() {
        let script = sign_in_script("http://127.0.0.1:5000", "abc123");
        assert!(script.contains("location.origin!==\"http://127.0.0.1:5000\""));
        assert!(script.contains("token:\"abc123\""));
        assert!(script.contains("/auth/local/login"));
        // A value with quotes cannot end the string early.
        let tricky = sign_in_script("http://x\"+alert(1)+\"", "t\"; evil(); \"");
        assert!(tricky.contains("\\\"+alert(1)+\\\""));
        assert!(!tricky.contains("\"; evil(); \""));
    }

    #[test]
    fn the_web_app_and_server_are_found_beside_the_program() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("uggla.exe");
        std::fs::write(&exe, b"").unwrap();
        assert!(find_server_exe(&exe).is_none());
        let name = if cfg!(windows) {
            "server-local.exe"
        } else {
            "server-local"
        };
        std::fs::write(dir.path().join(name), b"").unwrap();
        assert_eq!(find_server_exe(&exe), Some(dir.path().join(name)));

        assert!(find_web_dir(&exe, None).is_none());
        std::fs::create_dir(dir.path().join("web")).unwrap();
        std::fs::write(dir.path().join("web").join("index.html"), b"").unwrap();
        assert_eq!(find_web_dir(&exe, None), Some(dir.path().join("web")));
    }

    #[test]
    fn a_web_dir_without_an_index_is_not_accepted() {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join("uggla.exe");
        let empty = dir.path().join("empty");
        std::fs::create_dir(&empty).unwrap();
        assert!(find_web_dir(&exe, Some(empty)).is_none());
    }

    #[test]
    fn the_log_tail_keeps_the_last_lines() {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join("server.log");
        std::fs::write(&log, "a\nb\nc\nd\n").unwrap();
        assert_eq!(log_tail(&log, 2), "c\nd");
        assert_eq!(log_tail(&dir.path().join("missing"), 2), "");
    }
}
