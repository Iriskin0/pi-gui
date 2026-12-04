//! Installed pi: discovery, version gating and starting `pi --mode rpc`.
//!
//! Everything here blocks; call it from a background task.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::RwLock;
use std::thread;
use std::time::{Duration, Instant};

use futures::channel::mpsc;

use crate::jsonl::{JsonlMessage, JsonlProcess};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(10);

/// Where `node` lives when it is not next to pi (mise, fnm, or pi's own
/// installer with the user's node). Looking it up can need a login shell, so
/// `check_installation` does that in the background and spawning pi only
/// reads the answer.
static NODE_DIRECTORY: RwLock<Option<NodeDirectory>> = RwLock::new(None);

/// The directory of the `node` pi should run with, and where it goes in the
/// child's PATH.
#[derive(Clone, Debug, PartialEq)]
struct NodeDirectory {
    directory: PathBuf,
    /// The inherited PATH entry whose other `node` would win; ours goes right
    /// before it. `None`: no other node is ahead of ours.
    before: Option<PathBuf>,
}

/// Field order makes the derived ordering compare major, then minor, then patch.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl Version {
    /// Finds the first `x.y.z` in `text`, ignoring prefixes such as `v` or `pi `.
    pub fn find_in(text: &str) -> Option<Self> {
        text.split(|character: char| !(character.is_ascii_digit() || character == '.'))
            .find_map(|candidate| {
                let mut parts = candidate.split('.');
                let major = parts.next()?.parse().ok()?;
                let minor = parts.next()?.parse().ok()?;
                let patch = parts.next()?.parse().ok()?;
                Some(Self {
                    major,
                    minor,
                    patch,
                })
            })
    }

    pub fn app() -> Self {
        Self {
            major: env!("CARGO_PKG_VERSION_MAJOR").parse().unwrap_or(0),
            minor: env!("CARGO_PKG_VERSION_MINOR").parse().unwrap_or(0),
            patch: env!("CARGO_PKG_VERSION_PATCH").parse().unwrap_or(0),
        }
    }
}

impl fmt::Display for Version {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// The oldest pi the app supports. Newer pi versions with the same major are
/// supported too; a new major is not (see docs/APP_PRINCIPLES.md).
pub const MIN_PI: Version = Version {
    major: 1,
    minor: 4,
    patch: 0,
};

/// The newest pi minor the app was tested with. Newer minors of the same
/// major still run, with a note that they are untested.
pub const TESTED_PI: Version = Version {
    major: 1,
    minor: 5,
    patch: 0,
};

/// Whether this app supports `pi`: at least `MIN_PI`, same major.
pub fn supports(pi: Version) -> bool {
    pi >= MIN_PI && pi.major == MIN_PI.major
}

/// Supported, but newer than anything the app was tested with.
pub fn is_untested(pi: Version) -> bool {
    (pi.major, pi.minor) > (TESTED_PI.major, TESTED_PI.minor)
}

/// The app's pi support as JSON, published next to each release so the
/// updater can tell which release fits the installed pi.
pub fn compatibility_json() -> String {
    serde_json::json!({
        "app": env!("CARGO_PKG_VERSION"),
        "pi": {
            "min": MIN_PI.to_string(),
            "major": MIN_PI.major,
            "tested": format!("{}.{}", TESTED_PI.major, TESTED_PI.minor),
        },
    })
    .to_string()
}

#[derive(Clone, Debug)]
pub struct Installation {
    pub executable: PathBuf,
    pub version: Version,
}

impl Installation {
    pub fn is_untested(&self) -> bool {
        is_untested(self.version)
    }
}

#[derive(Clone, Debug)]
pub enum CheckError {
    NotFound,
    VersionUnreadable {
        executable: PathBuf,
        details: String,
    },
    Unsupported {
        installation: Installation,
    },
}

impl fmt::Display for CheckError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CheckError::NotFound => write!(
                formatter,
                "pi was not found. Install pi or set its path in PI_EXECUTABLE."
            ),
            CheckError::VersionUnreadable {
                executable,
                details,
            } => write!(
                formatter,
                "Could not read the version of {}: {details}",
                executable.display()
            ),
            CheckError::Unsupported { installation } if installation.version < MIN_PI => write!(
                formatter,
                "Installed pi {} ({}) is too old: this app needs pi {MIN_PI} or newer. Update pi, then reopen the app.",
                installation.version,
                installation.executable.display(),
            ),
            CheckError::Unsupported { installation } => write!(
                formatter,
                "Installed pi {} ({}) is a new major version: this app supports pi {}.x. Check for app updates.",
                installation.version,
                installation.executable.display(),
                MIN_PI.major,
            ),
        }
    }
}

/// Finds pi, reads its version and checks that the app supports it.
pub fn check_installation() -> Result<Installation, CheckError> {
    let executable = discover().ok_or(CheckError::NotFound)?;
    remember_node_directory(&executable);
    let output = run_with_timeout(
        crate::platform::command(&executable)
            .arg("--version")
            .env("PATH", path_with_executable_dir(&executable)),
        COMMAND_TIMEOUT,
    )
    .map_err(|details| CheckError::VersionUnreadable {
        executable: executable.clone(),
        details,
    })?;

    let version = Version::find_in(&output).ok_or_else(|| CheckError::VersionUnreadable {
        executable: executable.clone(),
        details: format!("unexpected output `{}`", output.trim()),
    })?;

    let installation = Installation {
        executable,
        version,
    };
    if supports(installation.version) {
        Ok(installation)
    } else {
        Err(CheckError::Unsupported { installation })
    }
}

/// Explicit `PI_EXECUTABLE` first, then the general lookup.
fn discover() -> Option<PathBuf> {
    if let Some(explicit) = std::env::var_os("PI_EXECUTABLE") {
        let path = PathBuf::from(explicit);
        return path.is_file().then_some(path);
    }
    find_executable("pi")
}

/// The inherited `PATH`, then the user's login shell. Apps started from Finder
/// do not inherit PATH entries added by shell rc files (nvm, fnm, volta), so
/// the shell lookup can find programs such as `pi` there. Blocking.
pub fn find_executable(name: &str) -> Option<PathBuf> {
    find_on_path(name).or_else(|| find_in_login_shell(name))
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let names = file_names(name);
    let inherited = std::env::var_os("PATH")?;
    std::env::split_paths(&inherited)
        .chain(extra_directories())
        .find_map(|directory| {
            names
                .iter()
                .map(|name| directory.join(name))
                .find(|candidate| candidate.is_file())
        })
}

/// The file names a program can have. On Windows npm installs `pi` as
/// `pi.cmd` next to an extension-less shell script, and the native installer
/// as `pi.exe`; `Command` needs the name with its extension, so those come
/// first and the script is only a last resort.
pub fn file_names(program: &str) -> Vec<String> {
    let mut names = Vec::new();
    if cfg!(target_os = "windows") {
        let extensions =
            std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_string());
        for extension in extensions.split(';').map(str::trim) {
            if !extension.is_empty() {
                names.push(format!("{program}{}", extension.to_ascii_lowercase()));
            }
        }
    }
    names.push(program.to_string());
    names
}

/// Places a GUI app started from Explorer or the Start menu does not always
/// inherit: npm's global bin folder and the Node installer's directory.
fn extra_directories() -> Vec<PathBuf> {
    let mut directories = Vec::new();
    if cfg!(target_os = "windows") {
        if let Some(appdata) = std::env::var_os("APPDATA") {
            directories.push(PathBuf::from(appdata).join("npm"));
        }
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            directories.push(PathBuf::from(&local).join("npm"));
            directories.push(PathBuf::from(local).join("Programs/nodejs"));
        }
        if let Some(program_files) = std::env::var_os("ProgramFiles") {
            directories.push(PathBuf::from(program_files).join("nodejs"));
        }
    }
    directories
}

fn find_in_login_shell(name: &str) -> Option<PathBuf> {
    // Windows GUI apps inherit the user's PATH from the registry, and there is
    // no login shell that would know better (see `extra_directories`).
    if cfg!(target_os = "windows") {
        return None;
    }
    // `name` comes from our code or a plugin manifest: only plain names are looked up.
    if !name
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character))
    {
        return None;
    }
    let shell = std::env::var_os("SHELL").unwrap_or_else(|| {
        OsString::from(if cfg!(target_os = "macos") {
            "/bin/zsh"
        } else {
            "/bin/bash"
        })
    });
    let output = run_with_timeout(
        crate::platform::command(shell).args(["-ilc", &format!("command -v {name}")]),
        COMMAND_TIMEOUT,
    )
    .ok()?;

    // Interactive shells may print banners; the answer is the last absolute path.
    output
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| line.starts_with('/'))
        .map(PathBuf::from)
        .filter(|path| path.is_file())
}

/// Finds `node` for a pi that has none next to it and keeps its directory for
/// `path_with_executable_dir`. Every check looks again, so "Check again" picks
/// up a node installed or switched since. Blocking.
fn remember_node_directory(executable: &Path) {
    let beside_pi = executable
        .parent()
        .is_some_and(|directory| directory.join("node").is_file());
    let node_directory = if beside_pi {
        None
    } else {
        // The node a terminal would use: the login shell's choice (mise, fnm
        // and others set it up in shell rc files), else the inherited PATH.
        let on_path = find_on_path("node");
        find_in_login_shell("node")
            .or_else(|| on_path.clone())
            .and_then(|node| {
                Some(NodeDirectory {
                    directory: node.parent()?.to_path_buf(),
                    before: on_path
                        .filter(|other| !same_file(other, &node))
                        .and_then(|other| other.parent().map(Path::to_path_buf)),
                })
            })
    };
    if let Ok(mut remembered) = NODE_DIRECTORY.write() {
        *remembered = node_directory;
    }
}

/// Whether two paths are the same file, through symlinks too.
fn same_file(left: &Path, right: &Path) -> bool {
    left == right
        || matches!(
            (left.canonicalize(), right.canonicalize()),
            (Ok(left), Ok(right)) if left == right
        )
}

/// pi is usually a `#!/usr/bin/env node` script, so the child needs `node` on
/// PATH: the executable's directory comes first (nvm puts `node` there), then
/// the inherited PATH with the remembered node's directory (see
/// `child_path`). Does not block.
pub fn path_with_executable_dir(executable: &Path) -> OsString {
    let node_directory = NODE_DIRECTORY
        .read()
        .ok()
        .and_then(|remembered| remembered.clone());
    child_path(
        executable,
        std::env::var_os("PATH").as_deref(),
        node_directory.as_ref(),
    )
}

/// The node directory moves as little as it can, so the other tools on the
/// PATH (the agent's shell commands use it too) keep their order: right
/// before the entry whose node it must beat, or at the end when it only
/// fills a gap.
fn child_path(
    executable: &Path,
    inherited: Option<&OsStr>,
    node: Option<&NodeDirectory>,
) -> OsString {
    let mut directories: Vec<PathBuf> = executable
        .parent()
        .map(|directory| vec![directory.to_path_buf()])
        .unwrap_or_default();
    let inherited = inherited.map(std::env::split_paths).into_iter().flatten();
    match node {
        Some(NodeDirectory {
            directory,
            before: Some(before),
        }) => {
            let mut placed = false;
            for entry in inherited {
                if !placed && entry == *before {
                    directories.push(directory.clone());
                    placed = true;
                }
                // Its old place further down would be a duplicate.
                if entry != *directory {
                    directories.push(entry);
                }
            }
            if !placed {
                directories.push(directory.clone());
            }
        }
        Some(NodeDirectory {
            directory,
            before: None,
        }) => {
            directories.extend(inherited);
            if !directories.contains(directory) {
                directories.push(directory.clone());
            }
        }
        None => directories.extend(inherited),
    }
    std::env::join_paths(directories).unwrap_or_default()
}

fn run_with_timeout(command: &mut Command, timeout: Duration) -> Result<String, String> {
    let mut child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| error.to_string())?;

    let mut stdout = child.stdout.take().ok_or("stdout is unavailable")?;
    let mut stderr = child.stderr.take().ok_or("stderr is unavailable")?;
    let reader = thread::spawn(move || {
        let mut text = String::new();
        stdout.read_to_string(&mut text).map(|_| text)
    });
    // Read stderr too, so a chatty child cannot block on a full pipe; its
    // last line explains failures (e.g. "env: node: No such file or directory").
    let error_reader = thread::spawn(move || {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text);
        text
    });

    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let text = reader
                    .join()
                    .map_err(|_| "the reader thread panicked".to_string())?
                    .map_err(|error| error.to_string())?;
                let error_text = error_reader.join().unwrap_or_default();
                return if status.success() {
                    Ok(text)
                } else {
                    match error_text
                        .lines()
                        .rev()
                        .map(str::trim)
                        .find(|line| !line.is_empty())
                    {
                        Some(line) => Err(line.to_string()),
                        None => Err(format!("exited with {status}")),
                    }
                };
            }
            Ok(None) if started.elapsed() > timeout => {
                if let Err(error) = child.kill() {
                    return Err(format!("timed out and could not be stopped: {error}"));
                }
                return Err(format!("no answer within {} s", timeout.as_secs()));
            }
            Ok(None) => thread::sleep(Duration::from_millis(20)),
            Err(error) => return Err(error.to_string()),
        }
    }
}

/// Starts `pi --mode rpc` in `workspace`: a new session, or `session` resumed.
pub fn spawn_pi(
    installation: &Installation,
    workspace: &Path,
    session: Option<&Path>,
    extensions: &[PathBuf],
) -> std::io::Result<(JsonlProcess, mpsc::Receiver<JsonlMessage>)> {
    let mut command = crate::platform::command(&installation.executable);
    command.args(["--mode", "rpc"]);
    if let Some(bridge) = bridge_extension() {
        command.arg("--extension").arg(bridge);
    }
    // Tools that plugins ship for the agent, e.g. one whose calls a plugin draws.
    for extension in extensions {
        command.arg("--extension").arg(extension);
    }
    if let Some(session) = session {
        command.arg("--session").arg(session);
    }
    command
        .current_dir(workspace)
        .env("PATH", path_with_executable_dir(&installation.executable));
    JsonlProcess::spawn(&mut command)
}

/// The app's own extension (session tree navigation, see
/// `extensions/pi-gpui-bridge.ts`). It is embedded in the binary and written
/// to the app's data directory, then loaded with `--extension` for our pi
/// processes only. `None` if it cannot be written; tree navigation is then
/// unavailable but everything else works.
pub fn bridge_extension() -> Option<&'static Path> {
    static PATH: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    PATH.get_or_init(|| {
        const SOURCE: &str = include_str!("../extensions/pi-gpui-bridge.ts");
        let dir = crate::sessions::app_data_directory()?.join("extensions");
        let path = dir.join("pi-gpui-bridge.ts");
        // Left over from when the app was called Pi GPU UI.
        let _ = std::fs::remove_file(dir.join("pi-gpu-ui-bridge.ts"));
        if std::fs::read_to_string(&path).ok().as_deref() != Some(SOURCE) {
            let written =
                std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, SOURCE));
            if let Err(error) = written {
                eprintln!("pi-gpui: could not write the bridge extension: {error}");
                return None;
            }
        }
        Some(path)
    })
    .as_deref()
}

/// Names a session that is not open: starts pi on it just long enough to send
/// `set_session_name`, so pi itself writes the change.
pub async fn rename_session(
    installation: Installation,
    workspace: PathBuf,
    session: PathBuf,
    name: String,
) -> Result<(), String> {
    use futures::StreamExt as _;
    let (process, mut receiver) = spawn_pi(&installation, &workspace, Some(&session), &[])
        .map_err(|error| error.to_string())?;
    process
        .send(serde_json::json!({ "id": "rename", "type": "set_session_name", "name": name }))?;
    let mut result = Err("pi exited before renaming the session".to_string());
    while let Some(message) = receiver.next().await {
        match message {
            JsonlMessage::Record(record)
                if record["type"] == "response" && record["id"] == "rename" =>
            {
                result = if record["success"].as_bool() == Some(true) {
                    Ok(())
                } else {
                    Err(record["error"]
                        .as_str()
                        .unwrap_or("rename failed")
                        .to_string())
                };
                break;
            }
            JsonlMessage::Exited { stderr_tail, .. } => {
                if !stderr_tail.trim().is_empty() {
                    result = Err(stderr_tail.trim().to_string());
                }
                return result;
            }
            _ => {}
        }
    }
    // Closing stdin ends pi; wait for it so the session file is complete.
    drop(process);
    while let Some(message) = receiver.next().await {
        if matches!(message, JsonlMessage::Exited { .. }) {
            break;
        }
    }
    result
}

/// The bridge's command; hidden from the command menu.
pub const NAVIGATE_COMMAND: &str = "pi-gpui-navigate";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supports_the_minimum_and_newer_minors_of_the_same_major() {
        let version = |text| Version::find_in(text).expect("version");
        assert!(!supports(version("1.3.9")));
        assert!(supports(version("1.4.0")));
        assert!(supports(version("1.4.7")));
        assert!(supports(version("1.9.0")));
        assert!(!supports(version("2.0.0")));
        assert!(!is_untested(version("1.4.7")));
        assert!(!is_untested(version("1.5.2")));
        assert!(is_untested(version("1.6.0")));
    }

    #[test]
    fn version_is_found_inside_noise() {
        assert_eq!(
            Version::find_in("pi v1.4.0\n"),
            Some(Version {
                major: 1,
                minor: 4,
                patch: 0
            })
        );
        assert_eq!(Version::find_in("no version"), None);
    }

    fn node(directory: &str, before: Option<&str>) -> NodeDirectory {
        NodeDirectory {
            directory: PathBuf::from(directory),
            before: before.map(PathBuf::from),
        }
    }

    /// A `PATH` as this platform writes it: `:` on macOS and Linux, `;` on Windows.
    fn path_list(directories: &[&str]) -> OsString {
        std::env::join_paths(directories).expect("paths")
    }

    #[test]
    fn node_directory_goes_before_the_node_it_must_beat() {
        // Finder's PATH has Homebrew's node; the shell picked mise's.
        let inherited = path_list(&["/pyenv/shims", "/opt/homebrew/bin", "/usr/bin"]);
        let path = child_path(
            Path::new("/pi/bin/pi"),
            Some(&inherited),
            Some(&node("/mise/node/bin", Some("/opt/homebrew/bin"))),
        );
        assert_eq!(
            path,
            path_list(&[
                "/pi/bin",
                "/pyenv/shims",
                "/mise/node/bin",
                "/opt/homebrew/bin",
                "/usr/bin"
            ])
        );
    }

    #[test]
    fn node_directory_behind_another_node_moves_before_it() {
        let inherited = path_list(&["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin"]);
        let path = child_path(
            Path::new("/pi/bin/pi"),
            Some(&inherited),
            Some(&node("/usr/local/bin", Some("/opt/homebrew/bin"))),
        );
        assert_eq!(
            path,
            path_list(&[
                "/pi/bin",
                "/usr/local/bin",
                "/opt/homebrew/bin",
                "/usr/bin"
            ])
        );
    }

    #[test]
    fn node_directory_fills_a_gap_at_the_end() {
        let inherited = path_list(&["/usr/bin", "/bin"]);
        let path = child_path(
            Path::new("/pi/bin/pi"),
            Some(&inherited),
            Some(&node("/mise/node/bin", None)),
        );
        assert_eq!(
            path,
            path_list(&["/pi/bin", "/usr/bin", "/bin", "/mise/node/bin"])
        );
    }

    #[test]
    fn node_directory_that_already_wins_keeps_its_place() {
        let inherited = path_list(&["/pyenv/shims", "/usr/bin"]);
        let path = child_path(
            Path::new("/pi/bin/pi"),
            Some(&inherited),
            Some(&node("/usr/bin", None)),
        );
        assert_eq!(path, path_list(&["/pi/bin", "/pyenv/shims", "/usr/bin"]));
    }

    #[test]
    fn path_without_a_remembered_node_is_unchanged() {
        let inherited = path_list(&["/usr/bin"]);
        let path = child_path(Path::new("/pi/bin/pi"), Some(&inherited), None);
        assert_eq!(path, path_list(&["/pi/bin", "/usr/bin"]));
    }
}
