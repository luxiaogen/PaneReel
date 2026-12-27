# Run PaneReel on Windows

PaneReel is a Rust / Win32 window manager built on [Wiri 0.3.0](archive/README.md). For a portable build, [download a ZIP](https://github.com/luxiaogen/PaneReel/releases/tag/v0.5.0) for your processor and follow the [English instructions](../resources/PaneReel-README.md). This guide covers a source build.

## Build

Install the stable MSVC Rust toolchain, Visual Studio C++ build tools, a Windows SDK and Git. Run in PowerShell on an x64 or ARM64 Windows machine.

```powershell
git clone https://github.com/luxiaogen/PaneReel.git
cd PaneReel
cargo build --release --locked --bins
.\target\release\panereel-ctl.exe validate-config .\resources\panereel.kdl
```

For an offline build with the dependencies already cached, add `--offline` to the Cargo command. Keep `panereel.exe`, `panereel-ctl.exe` and `panereel-settings.exe` together.

## Start and stop

Save work, exit any other window manager, then start PaneReel as a regular user.

```powershell
.\target\release\panereel.exe
```

PaneReel immediately arranges open windows. Try these [default bindings](../resources/panereel.kdl).

| Shortcut | Result |
| --- | --- |
| `Win+Alt+←/→` | Focus the adjacent column |
| `Win+Alt+P` | Pin the current column to the left or unpin it |
| `Ctrl+Win+Alt+S` | Add or remove a scratchpad window |
| `Win+Alt+S` | Show the group or hide it when focused |
| `Win+Alt+O` | Open the overview and search by title |
| Hold `Win+Alt` for 600 ms | Display the shortcut guide |
| `Ctrl+Alt+Shift+Q` | Quit and restore managed windows |

To quit from PowerShell, use `.\target\release\panereel-ctl.exe quit`.

## Configuration

A fresh install writes `%APPDATA%\PaneReel\config.kdl`. When that file is absent and `%APPDATA%\Drift\config.kdl` exists, PaneReel uses the existing file in place. Overrides take precedence in this order: `--config`, `PANEREEL_CONFIG`, `WIRI_CONFIG`, `NIRI_CONFIG`. A portable **Try PaneReel.cmd** launch explicitly selects `panereel.kdl` next to the executable.

Use the tray menu to open [Settings](reference/NATIVE-SETTINGS.md) or reload the configuration. See [troubleshooting](TROUBLESHOOTING.md) for logging and recovery.
