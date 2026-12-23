//! The Linux sandbox. Bubblewrap starts each command with its own view of the files: the same as outside, except
//! that credentials cannot be opened and startup files cannot be changed.
//!
//! Processes stay visible, so that one command can stop the server that another one started. The kernel still keeps
//! a command from reading the memory, environment or files of processes outside, because they belong to another
//! user namespace.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, OnceLock};

/// Only places that the agent cannot write to. A `bwrap` elsewhere on the PATH could be a fake one.
const SYSTEM_BWRAP: &[&str] = &["/usr/bin/bwrap", "/bin/bwrap", "/usr/local/bin/bwrap", "/run/current-system/sw/bin/bwrap"];

/// Our own copy, for systems without one. The release build puts it in (see `build.rs`).
#[cfg(bundled_bwrap)]
const BUNDLED: Option<&[u8]> = Some(include_bytes!(env!("OFCH_BWRAP")));
#[cfg(not(bundled_bwrap))]
const BUNDLED: Option<&[u8]> = None;

/// For every command. A command that could make its own user namespace could try to undo the rules in there.
const BASE: &[&str] = &["--dev-bind", "/", "/", "--unshare-user", "--disable-userns", "--cap-drop", "ALL", "--new-session"];

/// Whoever can talk to these can start a program outside the sandbox.
const SOCKETS: &[&str] = &[
    "/run/docker.sock",
    "/run/containerd/containerd.sock",
    "/run/podman/podman.sock",
    "/run/crio/crio.sock",
    "/var/snap/lxd/common/lxd/unix.socket",
    "/var/lib/incus/unix.socket",
];

/// They lead to the same places as `SOCKETS`.
const SOCKET_VARS: &[&str] = &["SSH_AUTH_SOCK", "DBUS_SESSION_BUS_ADDRESS", "TMUX", "DOCKER_HOST"];

/// In a missing `.bash_profile`, so that a login shell still reads what it would have read without the file.
const BASH_PROFILE: &str = "# Put here by ofch so that no command can create it. It goes away when ofch ends.\n\
if [ -f ~/.bash_login ]; then . ~/.bash_login; elif [ -f ~/.profile ]; then . ~/.profile; fi\n";

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum Rule {
    /// Only so that a command cannot rename a folder with protected files in it
    Pin,
    ReadOnly,
    /// An empty folder that can be used
    Empty,
    /// "Permission denied"
    Hide,
}

/// What the sandbox protects. All paths are absolute.
#[derive(Default)]
pub struct Paths {
    pub hidden_dirs: Vec<PathBuf>,
    pub hidden_files: Vec<PathBuf>,
    pub read_only_dirs: Vec<PathBuf>,
    pub read_only_files: Vec<PathBuf>,
}

struct State {
    /// Files and folders that did not exist and that we made, with what we put in
    made: Vec<(PathBuf, Option<String>)>,
    /// Links on the way to protected files, with their targets. Nothing can be mounted on a link.
    links: BTreeMap<PathBuf, PathBuf>,
}

static STATE: Mutex<State> = Mutex::new(State { made: Vec::new(), links: BTreeMap::new() });

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

fn is_link(p: &Path) -> bool {
    p.symlink_metadata().is_ok_and(|m| m.file_type().is_symlink())
}

/// What a missing file should contain, so that the programs that read it still work.
fn placeholder(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    match () {
        _ if name.ends_with(".json") => "{}\n".to_string(),
        _ if name == ".bash_profile" => BASH_PROFILE.to_string(),
        _ => String::new(),
    }
}

/// Mounts need something to sit on. A path in a folder that does not exist either is left alone.
fn make(path: &Path, dir: bool) -> bool {
    if path.exists() {
        return true;
    }
    if is_link(path) || !path.parent().is_some_and(|p| p.is_dir()) {
        return false;
    }
    let content = (!dir).then(|| placeholder(path));
    let done = match &content {
        None => fs::DirBuilder::new().create(path).and_then(|_| fs::set_permissions(path, fs::Permissions::from_mode(0o700))),
        Some(text) => fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(path).and_then(|mut f| f.write_all(text.as_bytes())),
    };
    if done.is_ok() {
        state().made.push((path.to_path_buf(), content));
    }
    done.is_ok()
}

/// The links that `path` goes through and that this user could replace.
fn note_links(path: &Path, me: u32) {
    for p in path.ancestors() {
        if let (true, Ok(target)) = (is_link(p), fs::read_link(p)) {
            if p.symlink_metadata().is_ok_and(|m| m.uid() == me) {
                state().links.insert(p.to_path_buf(), target);
            }
        }
    }
}

fn my_uid() -> u32 {
    fs::metadata("/proc/self").map(|m| m.uid()).unwrap_or(u32::MAX)
}

fn rules(paths: &Paths, me: u32) -> BTreeMap<PathBuf, Rule> {
    let mut rules: BTreeMap<PathBuf, Rule> = BTreeMap::new();
    let mut add = |path: &Path, rule: Rule| {
        let Ok(real) = fs::canonicalize(path) else { return };
        if real.parent().is_none() {
            return;
        }
        let known = rules.entry(real.clone()).or_insert(rule);
        *known = (*known).max(rule);
        for up in real.ancestors().skip(1).filter(|p| p.parent().is_some()) {
            if fs::metadata(up).is_ok_and(|m| m.uid() == me) {
                rules.entry(up.to_path_buf()).or_insert(Rule::Pin);
            }
        }
    };
    for (list, dir, rule) in [
        (&paths.hidden_dirs, true, Rule::Hide),
        (&paths.hidden_files, false, Rule::Hide),
        (&paths.read_only_dirs, true, Rule::ReadOnly),
        (&paths.read_only_files, false, Rule::ReadOnly),
    ] {
        for path in list {
            note_links(path, me);
            if make(path, dir) {
                add(path, rule);
            }
        }
    }
    for socket in SOCKETS.iter().map(PathBuf::from).filter(|p| p.exists()) {
        add(&socket, Rule::Hide);
    }
    if let Some(agent) = std::env::var_os("SSH_AUTH_SOCK").map(PathBuf::from).filter(|p| p.exists()) {
        add(&agent, Rule::Hide);
    }
    // The session bus, keyrings and agents. `systemd-run --user` would start a program outside the sandbox.
    add(Path::new(&format!("/run/user/{me}")), Rule::Empty);
    for entry in fs::read_dir("/tmp").into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let mine = entry.metadata().is_ok_and(|m| m.is_dir() && m.uid() == me);
        if mine && (name.starts_with("ssh-") || name.starts_with("tmux-")) {
            add(&entry.path(), Rule::Hide);
        }
    }
    // Whatever lies in a hidden folder is gone already, and nothing could be mounted there
    let gone: Vec<PathBuf> = rules.iter().filter(|(_, r)| **r >= Rule::Empty).map(|(p, _)| p.clone()).collect();
    rules.retain(|p, _| !gone.iter().any(|g| p != g && p.starts_with(g)));
    rules
}

/// The words that start the sandbox, or nothing where it does not work.
pub fn argv(paths: &Paths) -> Vec<String> {
    let Ok(bwrap) = program() else { return Vec::new() };
    let mut words: Vec<String> = [bwrap.to_string_lossy().as_ref()].iter().chain(BASE).map(|s| s.to_string()).collect();
    for name in SOCKET_VARS {
        words.extend(["--unsetenv".to_string(), name.to_string()]);
    }
    // Parents come before what they contain
    for (path, rule) in rules(paths, my_uid()) {
        let p = path.to_string_lossy().to_string();
        let mount: Vec<&str> = match rule {
            Rule::Pin => vec!["--bind-try", &p, &p],
            Rule::ReadOnly => vec!["--ro-bind-try", &p, &p],
            Rule::Empty => vec!["--perms", "0700", "--tmpfs", &p],
            Rule::Hide if path.is_dir() => vec!["--perms", "0000", "--tmpfs", &p],
            Rule::Hide => vec!["--ro-bind", "/dev/null", &p], // devices cannot be opened there
        };
        words.extend(mount.into_iter().map(String::from));
    }
    words.push("--".to_string());
    words
}

/// For a program that ends with its caller, such as an MCP server, instead of one that may leave a server running.
pub fn end_with_caller(wrap: &[String]) -> Vec<String> {
    let mut words = wrap.to_vec();
    if words.first().is_some_and(|w| w.ends_with("bwrap")) {
        words.splice(1..1, ["--unshare-pid".to_string(), "--die-with-parent".to_string()]);
    }
    words
}

/// Another `ofch` that has just ended may have taken away what our rules sit on.
pub fn before_command() {
    let made = state().made.clone();
    for (path, content) in made {
        if !path.exists() {
            state().made.retain(|(p, _)| p != &path);
            make(&path, content.is_none());
        }
    }
}

/// Puts back links that the command has replaced, and keeps what it put there. Returns the links.
pub fn after_command() -> Vec<PathBuf> {
    let links = state().links.clone();
    links
        .into_iter()
        .filter(|(link, target)| fs::read_link(link).ok().as_ref() != Some(target))
        .filter(|(link, target)| {
            let mut aside = link.clone().into_os_string();
            aside.push(format!(".blocked-{:x}", rand::random::<u32>()));
            if link.symlink_metadata().is_ok() && fs::rename(link, aside).is_err() {
                return false;
            }
            std::os::unix::fs::symlink(target, link).is_ok()
        })
        .map(|(link, _)| link)
        .collect()
}

/// Takes away the files we made, unless somebody has written to them or a sandbox still needs them.
pub fn clean_up() {
    let made = std::mem::take(&mut state().made);
    if made.is_empty() {
        return;
    }
    let mounts: Vec<String> = fs::read_dir("/proc")
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit()))
        .filter_map(|e| fs::read_to_string(e.path().join("mountinfo")).ok())
        .collect();
    for (path, content) in made {
        let point = format!(" {} ", path.to_string_lossy().replace(' ', "\\040"));
        if mounts.iter().any(|m| m.contains(&point)) {
            continue;
        }
        let _ = match content {
            None => fs::remove_dir(&path), // fails when it is not empty
            Some(text) if fs::read_to_string(&path).is_ok_and(|now| now == text) => fs::remove_file(&path),
            Some(_) => Ok(()),
        };
    }
}

/// Our own copy, in a folder that commands cannot change. Written again when it is not the expected one.
fn unpack(bytes: &[u8]) -> Option<PathBuf> {
    let home = std::env::var_os("ONEAI_OFCH_HOME").map(PathBuf::from).or_else(|| Some(PathBuf::from(std::env::var_os("HOME")?).join(".one-ai-company-ofch")))?;
    let (dir, file) = (home.join("bin"), home.join("bin/bwrap"));
    if fs::read(&file).is_ok_and(|now| now == bytes) {
        return Some(file);
    }
    fs::create_dir_all(&dir).ok()?;
    let new = dir.join(format!("bwrap-{:x}", rand::random::<u64>()));
    fs::OpenOptions::new().write(true).create_new(true).mode(0o755).open(&new).and_then(|mut f| f.write_all(bytes)).ok()?;
    fs::rename(&new, &file).ok()?;
    Some(file)
}

/// The Bubblewrap that works here, or what the user can do about it.
pub fn program() -> &'static Result<PathBuf, String> {
    static PROGRAM: OnceLock<Result<PathBuf, String>> = OnceLock::new();
    PROGRAM.get_or_init(|| {
        let system = SYSTEM_BWRAP.iter().map(PathBuf::from).find(|p| p.is_file());
        // The system's own comes first: Ubuntu's permission profile is made for that one
        let mut refusal = None;
        for bwrap in system.iter().cloned().chain(BUNDLED.and_then(unpack)) {
            let run = Command::new(&bwrap)
                .args(BASE)
                .args(["--perms", "0000", "--tmpfs", "/tmp", "--ro-bind", "/dev/null", "/etc/passwd", "--", "/bin/sh", "-c", "exit 0"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .output();
            match run {
                Ok(out) if out.status.success() => return Ok(bwrap),
                Ok(out) => refusal = refusal.or(Some(String::from_utf8_lossy(&out.stderr).trim().to_string())),
                Err(err) => refusal = refusal.or(Some(err.to_string())),
            }
        }
        Err(how_to_fix(system.is_some(), refusal.as_deref()))
    })
}

fn how_to_fix(installed: bool, refusal: Option<&str>) -> String {
    let container = ["/.dockerenv", "/run/.containerenv"].iter().any(|p| Path::new(p).exists()) || std::env::var_os("KUBERNETES_SERVICE_HOST").is_some();
    let ubuntu = fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns").is_ok_and(|v| v.trim() == "1");
    let why = refusal.map(|r| format!(" ({r})")).unwrap_or_default();
    if container {
        return format!("This container does not allow it{why}. If the container is your protection, start `ofch` with `--trust`.");
    }
    if ubuntu {
        let install = if installed { "" } else { "bubblewrap " };
        return format!(
            "Ubuntu blocks it{why}. To allow it:\n  sudo apt install {install}apparmor-profiles\n  \
             sudo install -m 0644 /usr/share/apparmor/extra-profiles/bwrap-userns-restrict /etc/apparmor.d/\n  \
             sudo apparmor_parser -r /etc/apparmor.d/bwrap-userns-restrict"
        );
    }
    match refusal {
        Some(_) => format!("This system does not allow it{why}. It needs Bubblewrap 0.8 or newer and unprivileged user namespaces."),
        None => "It needs Bubblewrap. Install the package `bubblewrap`, for example with `sudo apt install bubblewrap`.".to_string(),
    }
}
