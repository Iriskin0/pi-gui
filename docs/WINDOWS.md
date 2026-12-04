# Windows

Windows is not a supported platform upstream, but the app builds and runs on
Windows 10/11 (x86_64, MSVC). This is a local port: the macOS and Linux
behaviour is unchanged, and nothing here has been tested by the maintainers.

## Build

Needs the MSVC toolchain; the Rust version comes from `rust-toolchain.toml`.

1. Visual Studio Build Tools (or Visual Studio) with the **Desktop development
   with C++** workload — `link.exe` and the Windows SDK:

   ```sh
   winget install Microsoft.VisualStudio.2022.BuildTools --override "--add Microsoft.VisualStudio.Workload.VCTools"
   ```

2. Rust:

   ```sh
   winget install Rustlang.Rustup
   ```

3. The app:

   ```sh
   cargo build --release
   ```

   The binary is `target\release\pi-gpui.exe` (about 23 MB) and needs nothing
   beside it. `gpui` builds its Windows backend from crates.io, so no extra
   Windows crates are vendored; `windows` is used for the Recycle Bin, the
   single-instance pipe and process checks.

Close the app before rebuilding: Windows will not replace a running `.exe`.

The build is a GUI-subsystem binary (`#![windows_subsystem = "windows"]` in
`src/main.rs`), so a shortcut or Explorer start shows no console window. Run
from a terminal and the app still prints there (`--version`, `--pi-compat`),
since it inherits the terminal's handles. Every child it starts is given
`CREATE_NO_WINDOW` for the same reason, `pi` included — otherwise each session
would bring up its own terminal window.

## Run

```sh
target\release\pi-gpui.exe                     # the window, last projects
target\release\pi-gpui.exe C:\path\project     # add this project, new session
```

`pi` is found in `PI_EXECUTABLE`, then on `PATH` (with `PATHEXT`, so npm's
`pi.cmd` works) and in npm's global folder (`%APPDATA%\npm`) and the Node
installer's folder (`%ProgramFiles%\nodejs`), which a GUI app started from
Explorer does not always inherit. There is no login shell to ask, as on macOS.

A second launch does not start a second app: it hands its folder or link to the
running one over a named pipe (`\\.\pipe\pi-gpui`; development builds use
`\\.\pipe\pi-gpui-dev`). The `pi-gpui://` scheme itself is not registered, so
links from other programs only work as a command-line argument.

The app keeps its files in `%APPDATA%\pi-gpui` and its cache in
`%LOCALAPPDATA%\pi-gpui\cache`.

## What is Windows-specific

| Area | Windows |
|---|---|
| Paths | `canonicalize` answers `\\?\C:\…`; the prefix is stripped (`sessions::plain_path`) so paths match the ones pi writes into its session files |
| Projects, sessions | `%USERPROFILE%`, `%APPDATA%`, `%LOCALAPPDATA%`; pi's own session folder is unchanged (`%USERPROFILE%\.pi\agent\sessions`) |
| Single instance | Named pipe instead of a Unix socket |
| Trash | `SHFileOperationW` with undo, so deleting a session goes to the Recycle Bin |
| Reveal, open | `explorer /select,`; Zed, VS Code or whatever opens the file |
| Attachments | Hard link (or a copy) instead of a symlink; clipboard BMP/TIFF is turned into PNG by the `image` crate instead of `sips` |
| Session leases | pi-gui's `.lease` files name a pid; Windows keeps a pid alive while any handle to the process is open, so liveness comes from `GetExitCodeProcess`, not from being able to open it — a closed pi-gui frees its sessions at once instead of after the five-minute TTL |
| Child processes | every program the app starts goes through `platform::command`, which passes `CREATE_NO_WINDOW`: a GUI app has no console, so Windows would otherwise open one (Windows Terminal here) for each `cmd`, `git` or `curl` |
| Icon | `resources/windows/pi-gpui.ico` is compiled into the exe as resource 1 by `build.rs` (with `embed-resource`), which is what gpui's Windows backend loads for the window class: the taskbar, Alt+Tab and Explorer take it from there. The `.ico` is the Linux icon at 16–256 px |
| Provider login | `pi auth login` runs on pipes: same questions, but pi cannot hide a typed key the way a terminal does |
| Keys | `cmd-…` bindings already map to Ctrl off macOS, unchanged |
| Updates | Off: a bare `.exe` is not a bundle, so the app never checks for releases. "Restart" relaunches through `cmd` |

## Known gaps

- **No pseudo-terminal for `pi auth login`.** Prompts arrive on pipes, so a
  typed secret is visible while typing and Ctrl+C kills the process instead of
  being delivered. Signing in from a terminal first (`pi auth login`) and
  letting the app read the stored credentials avoids the flow entirely.
- **No clipboard file paths.** Files copied in Explorer and pasted into the
  message field are not turned into attachments; pasted images and drag and
  drop work.
- **No auto-update** and no `pi-gpui://` registration (see above).
- Window management comes from gpui's Windows backend, which is less finished
  than the macOS one. Dragging by the title bar is the app's own
  (`platform::start_window_drag` posts a caption drag to the window, which
  Windows runs itself); double-clicking it maximizes, a right click there opens
  the window menu.
