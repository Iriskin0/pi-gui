//! One app per user. macOS routes `pi-gpui://` links and reopening to the
//! running app by itself; on Linux and Windows every launch (from the dock, a
//! link handler or a terminal) is a new process. The first one listens on a
//! socket — a Unix socket in `$XDG_RUNTIME_DIR`, a named pipe on Windows —
//! and later ones hand it their link and exit.

/// Sent when the app is launched again without a link: bring it forward.
pub const ACTIVATE: &str = "activate";

#[cfg(not(target_os = "windows"))]
mod imp {
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::PathBuf;

    /// Hands `message` to an app that is already running. `true` when it took
    /// it, so this process should exit.
    pub fn forward(message: &str) -> bool {
        let Some(path) = socket_path() else {
            return false;
        };
        let Ok(mut stream) = UnixStream::connect(&path) else {
            return false;
        };
        stream.write_all(format!("{message}\n").as_bytes()).is_ok()
    }

    /// Listens for later launches; each message goes to `deliver` on a
    /// background thread.
    pub fn listen(deliver: impl Fn(String) + Send + 'static) {
        let Some(path) = socket_path() else {
            return;
        };
        // `forward` found nobody listening, so a file left here is stale.
        let _ = std::fs::remove_file(&path);
        let listener = match UnixListener::bind(&path) {
            Ok(listener) => listener,
            Err(error) => {
                eprintln!("pi-gpui: cannot listen on {}: {error}", path.display());
                return;
            }
        };
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let mut line = String::new();
                if BufReader::new(stream).read_line(&mut line).is_ok() {
                    let message = line.trim().to_string();
                    if !message.is_empty() {
                        deliver(message);
                    }
                }
            }
        });
    }

    fn socket_path() -> Option<PathBuf> {
        let runtime = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute() && path.is_dir())?;
        // Development builds keep to themselves, so `cargo run` works while the
        // installed app is open.
        Some(runtime.join(if cfg!(debug_assertions) {
            "pi-gpui-dev.sock"
        } else {
            "pi-gpui.sock"
        }))
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::OsStr;
    use std::os::windows::ffi::OsStrExt as _;

    use windows::Win32::Foundation::{CloseHandle, ERROR_PIPE_CONNECTED, INVALID_HANDLE_VALUE};
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_GENERIC_WRITE, FILE_SHARE_READ, FILE_SHARE_WRITE,
        OPEN_EXISTING, PIPE_ACCESS_INBOUND, ReadFile, WriteFile,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
        PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
    };
    use windows::core::PCWSTR;

    /// Hands `message` to an app that is already running. `true` when it took
    /// it, so this process should exit.
    pub fn forward(message: &str) -> bool {
        let name = wide(&pipe_name());
        // SAFETY: a named pipe handle, opened only to write one line and closed
        // right after; the name is a live, NUL-terminated wide string.
        unsafe {
            let Ok(handle) = CreateFileW(
                PCWSTR(name.as_ptr()),
                FILE_GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            ) else {
                return false;
            };
            let line = format!("{message}\n");
            let mut written = 0u32;
            let result = WriteFile(handle, Some(line.as_bytes()), Some(&mut written), None);
            let _ = CloseHandle(handle);
            result.is_ok()
        }
    }

    /// Listens for later launches; each message goes to `deliver` on a
    /// background thread.
    pub fn listen(deliver: impl Fn(String) + Send + 'static) {
        let name = pipe_name();
        std::thread::spawn(move || {
            let name = wide(&name);
            loop {
                // One instance per connection: a later launch connects, writes
                // and leaves, and the postbox is put back for the next one.
                let connected = listen_once(&name, &deliver);
                if !connected {
                    return;
                }
            }
        });
    }

    /// Creates the pipe, waits for one client, hands its message to `deliver`.
    /// `false` when no pipe can be created at all, which ends the loop.
    fn listen_once(name: &[u16], deliver: &impl Fn(String)) -> bool {
        // SAFETY: the pipe is created, used and closed in this thread; the name
        // outlives the call.
        unsafe {
            let handle = CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_INBOUND,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                PIPE_UNLIMITED_INSTANCES,
                4096,
                4096,
                0,
                None,
            );
            if handle == INVALID_HANDLE_VALUE {
                eprintln!(
                    "pi-gpui: cannot listen on a named pipe: {}",
                    windows::core::Error::from_win32()
                );
                return false;
            }
            let connected = ConnectNamedPipe(handle, None);
            // A client that connected between create and connect is not an error.
            let already_connected = windows::core::Error::from_win32().code().0
                == ERROR_PIPE_CONNECTED.0 as i32;
            let mut message = Vec::new();
            if connected.is_ok() || already_connected {
                let mut buffer = [0u8; 4096];
                loop {
                    let mut read = 0u32;
                    match ReadFile(handle, Some(&mut buffer), Some(&mut read), None) {
                        Ok(()) if read > 0 => {
                            message.extend_from_slice(&buffer[..read as usize]);
                            if message.contains(&b'\n') {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
            }
            let _ = DisconnectNamedPipe(handle);
            let _ = CloseHandle(handle);
            let message = String::from_utf8_lossy(&message);
            let message = message.trim().to_string();
            if !message.is_empty() {
                deliver(message);
            }
            true
        }
    }

    /// `ERROR_PIPE_CONNECTED`: a client is already waiting on the pipe.
    fn pipe_name() -> String {
        // Development builds keep to themselves, so `cargo run` works while the
        // installed app is open.
        format!(
            r"\\.\pipe\pi-gpui{}",
            if cfg!(debug_assertions) { "-dev" } else { "" }
        )
    }

    fn wide(text: &str) -> Vec<u16> {
        OsStr::new(text)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    }
}

pub use imp::{forward, listen};
