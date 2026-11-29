# pi-gpui

`/gpui` for pi: move the session you have open in the terminal over to [Pi GPUI](https://pi-gpui.dev), a native desktop GUI for the pi coding agent on macOS and Linux, written in Rust with GPUI. The app's code is on [GitHub](https://github.com/bytesbay/pi-gpui).

![Pi GPUI](https://raw.githubusercontent.com/bytesbay/pi-gpui/main/docs/banner.png)

## Install

```sh
pi install npm:pi-gpui
```

The app, if you don't have it yet:

```sh
brew install --cask bytesbay/tap/pi-gpui            # macOS
curl -fsSL https://pi-gpui.dev/install.sh | sh      # Linux
```

## Use

Type `/gpui` in pi. This pi exits, and the same session opens in Pi GPUI with its project in the sidebar. Without a saved session (`--no-session`), the project opens there with a new session.

The terminal pi exits first because pi does not protect a session file from two writers.

Needs Pi GPUI 0.1.10 or newer on macOS, 0.2.0 or newer on Linux. Any tool can do the same with a link:

```sh
open "pi-gpui://open?workspace=/path/to/project&session=/path/to/session.jsonl"      # macOS
pi-gpui "pi-gpui://open?workspace=/path/to/project&session=/path/to/session.jsonl"   # Linux
```

## License

MIT
