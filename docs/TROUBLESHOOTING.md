# Troubleshooting

A grab-bag of issues you may hit and how to recover.

## Startup

### "Another PaneReel instance is already running"

The IPC named pipe at `\\.\pipe\panereel_control_<user>_<session>` is held by another
process.  The name carries the user and the session, so the other instance is one
of your own, in the same session.  If you're sure panereel isn't running, the pipe may
be orphaned. Either:

```pwsh
panereel-ctl quit         # graceful shutdown of the other instance
# or
Get-Process panereel | Stop-Process
```

Then start panereel again.  The name of the pipe panereel listens on is in the log
(`IPC server starting on \\.\pipe\...`); `PANEREEL_PIPE` names another one.

### Where is panereel's log?

`panereel.exe` is a GUI-subsystem program: it has no console of its own, and
starting it from Explorer, the Run key or a shell opens no extra window.  Its
log is `%LOCALAPPDATA%\panereel\panereel.log`; the file is rotated at 4 MB and the
previous log is kept as `panereel.log.1`.  `RUST_LOG` and `-v` change the level
as before.

To watch the log live, start panereel from a shell with `-v`: it attaches to that
shell's console and shows the log there as well (closing that console then
stops panereel).  `panereel.exe -v 2> out.log` redirects it to a file instead.  A plain
`panereel` never attaches to a console.

### panereel was killed and some windows disappeared

Windows on other workspaces are hidden, and windows scrolled out of view are
parked below the screen.  If panereel is killed or crashes meanwhile, they stay
that way until panereel runs again.  Every hide is recorded in
`%LOCALAPPDATA%\panereel\hidden.json` (with the process id and window class, so a
recycled window handle is never touched).  Just start panereel again: it shows
those windows before it enumerates the desktop and tiles everything.
`panereel-ctl quit`, the tray menu and a panic do the same on the way out.  The same
file also records where every managed window was before panereel first moved it, and
a restarted panereel takes that over for the windows that are still there: `quit`
after a kill or a crash puts them back in their real places.  A window whose
place is not known and that an earlier killed panereel left off-screen is moved back
onto the work area (several of them cascaded, not stacked).

With `layout { hide-method "cloak" }` the windows of other workspaces are not hidden
but cloaked (still in the taskbar and Alt+Tab, not drawn).  If panereel is killed meanwhile
they stay cloaked; `hidden.json` marks them, and starting panereel again uncloaks them
before it enumerates the desktop.  If Windows does not offer the shell interfaces
cloaking needs, the log says "does not offer the shell interfaces" once and the
windows are hidden the plain way.

### Known hotkey conflicts on Windows

Windows reserves a handful of chords for the OS itself or its GPU/accessibility
stack.  `RegisterHotKey` may "succeed" but the OS still intercepts the
keystroke before panereel sees it, so the binding silently never fires.  The
common offenders:

| Chord                  | Captured by                                  |
|------------------------|----------------------------------------------|
| `Ctrl+Alt+Tab`         | Windows task switcher. Use `Win+Alt+Tab` for recent windows in PaneReel. |
| `Ctrl+Alt+Arrows`      | Intel HD Graphics + AMD Radeon rotation hotkeys (driver-level — panereel can't take them back) |
| `Alt+Shift`            | Can switch input languages. The default prefix is `Win+Alt`. |
| `Win+L`                | Lock workstation (unconditional)             |
| `Win+Shift+S`          | Snipping tool screenshot                     |
| `Win+D`                | Show desktop                                 |
| `Ctrl+Esc`             | Open Start menu                              |
| `Ctrl+Shift+Esc`       | Open Task Manager                            |

If a binding doesn't fire:

1. Run `panereel-ctl test-bindings` to confirm the daemon actually registered it
   (entries listed there survived `RegisterHotKey`; absent ones were rejected
   by Windows up front).
2. If the binding is listed but the chord still doesn't fire, suspect a system
   capture from the table above.  Rebind to a free chord in `config.kdl`.
3. For Ctrl+Alt+Arrows: open *Intel Graphics Control Panel → Options → Hot Keys*
   and disable rotation hotkeys (or, for Radeon, use *Radeon Settings → Hotkeys*).
   panereel logs a warning at startup when it detects either GPU stack on x86_64.

The [default configuration](../resources/panereel.kdl) uses `Win+Alt+O` for overview. Press `Esc` to clear a search, then press it again to exit. The low-level keyboard hook handles Escape without reserving it globally.

### How to verify panereel received your keypress

Two tools help isolate "didn't fire" issues:

1. **`panereel-ctl test-bindings`** lists the active bindings, including the
   modifier mask, virtual key and action. With the low-level hook running,
   a binding can appear here even if its fallback registration failed.

2. **Dispatch log** — restart panereel with
   `RUST_LOG=panereel::backend::message_loop=trace .\panereel.exe -v 2>panereel.log`.
   Look for `KEYHOOK ->` when the low-level hook dispatches an action and
   `HOTKEY id=` when Windows delivers it through the fallback. Both appear
   in `%LOCALAPPDATA%\panereel\panereel.log`.

### Hotkeys don't fire on ARM64

Check the startup log for `FAIL hotkey` and error 1409. It means Windows
already has a registration for that chord. On ARM64, as on x64, PaneReel
requests `MOD_NOREPEAT` for fallback registrations with `repeat=false`.

Common conflicting tools: AutoHotkey scripts, Windows accessibility shortcuts,
PowerToys Always-On-Top.

### Config "watcher could not start"

`notify` failed to install its file-system watcher. panereel continues with the
config it loaded at startup; hot-reload is just disabled. Run with `-v` to see
the underlying OS error. Common causes:

- The config directory was removed after panereel started.
- The drive doesn't support change notifications (some network mounts).

A `panereel-ctl reload-config` still works.

### "panereel: config error" balloon, or my changes are not applied

The config file has an error, so panereel did not apply it (at startup it uses its defaults; after an edit the
previous config stays).  The balloon, the log (`%LOCALAPPDATA%\panereel\panereel.log`) and
`panereel-ctl validate-config` all say where: `...\config.kdl:12:5: error: unknown option 'gapz' in 'layout'
(did you mean 'gaps'?)` is line 12, column 5.  Fix the line and save; panereel re-reads the file about 200 ms
after the last change.  Typical causes:

- A misspelled option, section or action name (the message suggests the closest one).
- A Windows path in a string that does not start like a path: `spawn-sh "echo hi > C:\x.txt"` has the
  escape `\x`; write `\\` or use a raw string `r#"echo hi > C:\x.txt"#`.
- A `{` or a string that was never closed (the error points at the opening one).

A *warning* does not stop the file from loading: it says what panereel ignores (a niri option panereel does not
have, a bind that cannot work on Windows).  `panereel-ctl validate-config` lists them.

## Window behaviour

### A window keeps respawning at the wrong size

Some apps fight `SetWindowPos`. panereel retries up to three times; after the third
failure the window is auto-floated and stays where the app puts it. Look for
log lines like `auto-floated <hwnd> after 3 SetWindowPos failures`. Add a
window rule to make this explicit:

```kdl
window-rule {
    match app-id="^ProblemApp"
    open-floating true
}
```

### A UWP / Windows Terminal window goes blank after tiling

The `strip_frame_for_tiling` call removes Win32 frames, and a handful of apps
(Windows Terminal is the canonical example) won't repaint until they receive a
DWM frame extension. Enable shadow rendering, which also triggers a repaint:

```kdl
layout {
    shadow-enable true
}
```

### Columns are narrower than expected, or windows overlap

In the default `column-width-mode "proportional"` the screen is shared by at
most `max-visible-columns` columns (default 3): one window fills the screen,
two get halves, three get thirds, and further windows scroll in at a third.
`max-visible-columns 0` restores the old behaviour (every window gets an equal
share, down to `column-width / 2`).  Resize one column with
`panereel-ctl set-column-width 1/2` (`1/3`, `2/3`, `full`, `cycle`, `50%`, ...).

Some applications refuse to get narrower than a minimum width: Windows Terminal
needs about 460 px, while three columns on a 1366 px display are about 430 px
wide, so a terminal overlaps its neighbour.  Use `max-visible-columns 2` on
small displays.

### Borders aren't coloured on Windows 10

Coloured borders use `DWMWA_BORDER_COLOR`, which was added in Windows 11 build
22000. On Windows 10 panereel falls back to a wider visual gap for the focused
window — it still distinguishes focus, just less elegantly.

### Anti-cheat games (Valorant, Apex, etc.) crash on launch

The `WH_MOUSE_LL` global mouse hook trips kernel-mode anti-cheat. Quit panereel
before launching, or run panereel without the mouse hook:

```pwsh
.\panereel.exe --no-mouse-hook   # if the flag exists in your build
```

(If the flag isn't there yet, comment out the `start_mouse_hook(...)` call in
`src/main.rs` and rebuild — it's two lines.)

## IPC

### `panereel-ctl ...` says "panereel server busy or not running"

The pipe is unreachable. Either panereel isn't running, or the pipe wait timed out
under heavy IPC load. Bump the timeout:

```pwsh
panereel-ctl --timeout 30 state
```

If panereel *is* running, look for a deadlock — check `panereel-ctl state` for
suspicious `failed_position` entries or zero monitors.

### `panereel-ctl ...` says "panereel is busy"

panereel answers every request within 1.5 s.  This message means the engine lock
was still held after that time, typically because a layout pass is waiting on
an unresponsive window.  The request stays queued and takes effect when the
lock is free; repeat the command.  `%LOCALAPPDATA%\panereel\panereel.log` has a
`replying 'busy'` line each time it happens.

### JSON output instead of formatted text

Add `--json` if you wanted that, omit it if you didn't. Default is
human-formatted; `--json` is the explicit machine-readable opt-in.

## Build & development

### `cargo build` fails with "linker `link.exe` not found"

You need either the Microsoft Build Tools (with the Windows 10 SDK + the C++
build tools workload) or the `windows-msvc` toolchain installed via
`rustup target add aarch64-pc-windows-msvc`. The bundled `link.bat` is a
one-off `lld-link` wrapper for the original author's setup; it's not used by
`cargo build` and is gitignored.

### `--version` doesn't show the git commit hash

The `build.rs` script reads `git rev-parse --short HEAD`. If you're building
from a tarball (not a git checkout) it'll silently produce just the crate
version. If you're in a git checkout and still don't see the hash, the build
script cache is stale — delete `target/release/build/panereel-*` and rebuild.

## Reporting bugs

Open an issue at <https://github.com/luxiaogen/PaneReel/issues> with:

- Windows version (`winver`)
- panereel version output (`panereel --version`)
- The full output of `panereel-ctl list-monitors`
- A minimal config that reproduces the issue
- The tail of `%LOCALAPPDATA%\panereel\panereel.log`
