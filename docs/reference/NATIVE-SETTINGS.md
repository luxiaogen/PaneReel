# Native Settings

Open **PaneReel Settings** from Start, run `panereel-settings.exe`, or click PaneReel's tray icon. Settings runs only while its window is open and does not start the manager automatically. Use **Start PaneReel** when ready. **Stop PaneReel** requests graceful shutdown and confirms the known process has exited.

[Configuration selection](../QUICKSTART.md#configuration) is shared with the manager. Existing Drift profiles remain in place. Validation and preview commands do not create configuration files.

**Home → Language / 语言** controls Settings and the tray menu. **Follow system** uses Simplified Chinese for Chinese Windows display languages and English for all others. Choose **简体中文** or **English** to override it. Settings updates immediately and the tray uses the choice next time its menu opens. The choice is saved per Windows user in `HKCU\Software\PaneReel\Language`, independently of KDL and unsaved edits.

The pages cover:

- **Home:** a status card (running, stopped or needs attention, with the version), the one lifecycle button that applies now, the **Start with Windows** switch, the everyday shortcuts as key caps, and links to the main pages. The complete reference is on Input & shortcuts; build/config identity and paths are on Diagnostics.
- **Layout:** gaps, column sizes, borders, focus rings, 3D depth and animations, grouped under Spacing, Columns, Border, Focus ring, Depth and Motion, with units and ranges. Color fields show a swatch of the current value. The depth switch always writes `on` together with the height, so changing only the height never turns depth on.
- **Input & shortcuts:** the Mod prefix, mouse focus and pointer behavior, touchpad swipes and the overview hot corner (Touchpad and gestures; the swipe switch writes `touchpad { off }`, which only clears panereel's opt-in); **All shortcuts** is the same grouped guide as the Mod+/ overlay (one column, or two when the window is wide enough); stage additions or explicit replacements for the listed common actions. Advanced action arguments stay in KDL.
- **Applications:** create executable-name rules, or select a root rule and choose **Edit selected rule** for opening mode, an existing named workspace and width. The rule's matching conditions and advanced content remain intact. The KDL editor is available for advanced changes. Included rules remain in their source files. Match preview uses the latest manager snapshot.
- **Displays & workspaces** includes the [workspace indicator](#workspace-indicator), workspace defaults and detected displays. Configure workspace names and per-display overrides in KDL.
- **Diagnostics:** located validation errors and warnings, build/config/log paths, backup location and the official release link. Updates are manual; this build does not contain an automatic updater.

Page navigation retains drafts. **Stage** queues a shortcut or rule; **Save changes** validates and commits all staged page changes together. Stage an unfinished shortcut or rule form before saving or selecting a different rule. **Revert** discards all drafts and reloads disk. Closing offers Save, Discard or Cancel for pending edits, including unstaged forms. Tab navigation scrolls focused controls into view. PaneReel's normal shortcuts and fallback registrations pause while Settings owns the foreground, including its dialogs.

Each setting sits on its own card with its control on the right: switches for on/off values, choice boxes for named options, and text fields that show an accent underline while focused. **Refresh** in the page header (Home, Displays, Diagnostics) asks the manager for its current state. A new window opens centered and fits inside the monitor's work area.

Settings follows the Windows app light/dark preference and accent color, including its titlebar, navigation, buttons, fields and dropdown arrows. Appearance changes refresh the window while retaining drafts and scroll position. Windows high-contrast colors take priority. This changes Settings' appearance; the window manager's configurable border/focus-ring colors remain part of your configuration.

Saves preserve source comments, advanced settings, rule order and user includes. Scalar changes use immutable same-directory include parts; app rules stay editable in the root. Each changed root has a preimage `.bak`. Keep generated `.kdl` parts with the config. Files accumulate until manually reviewed; no automatic compaction is performed. A changed root or included file rejects Save and retains the draft. As with an optimistic file transaction, an editor that replaces the root by rename in the tiny gap after the last fingerprint check can still race with replacement.

Startup is per user and always targets the matching daemon with the selected config. An entry belonging to another executable/config or an unreadable registry value is preserved and diagnosed. If running build/config identity differs, Settings can save disk changes but refuses control of that instance. A save reports disk success separately from confirmed reload; an invalid reload leaves PaneReel's previous good config active. If configuration saves but a combined startup change fails, the status reports both the startup failure and skipped manager reload.

For developers, `panereel-settings --validate --config <file>` is read-only. `--self-test <new-directory>` exercises real controls using isolated fixtures. `--render <file.bmp> --config <file> --page 0 --dpi 192 --theme dark` captures only the preview's own window offscreen; on a locked or headless desktop (no composition) it paints the window tree directly and captures the client area. `--render-guide <file.bmp> --config <file>` captures the Mod+/ shortcut guide card for that config. `--theme system` is the normal default; `light` and `dark` permit comparison without changing Windows settings. High contrast still takes priority. The DPI argument is an authored preview scale, not proof of physical mixed-monitor behavior. See the implementation plan's verification record and the private-desktop qualification script for lifecycle evidence.

## Workspace indicator

Under **Displays & workspaces → Workspace indicator**, choose the labels, shape, inactive style and displays. The picker follows the focused display. Click a workspace to switch, or right-click anywhere on the picker to open the tray menu. A click in the padding opens the same menu. The current workspace is solid and empty workspaces are dimmer.

PaneReel uses the horizontal taskbar band when available. With an auto-hidden or vertical taskbar the picker sits along the bottom of the work area. Drag it sideways to clear a control. It hides during overview and managed fullscreen. This is separate from the optional click-through `layout { status-bar true; }` clock.

```kdl
workspace "Dev" {}
workspace "Web" {}
menu-bar {
    enabled true
    workspace-style "icon_and_name"
    icons { Dev "⌘"; Web "◎"; }
    indicator "pill"
    inactive-style "outlined"
    equal-width true
    show "current"
    columns true
    columns-width 60
}
```

- `workspace-style` accepts `name`, `icon`, `icon_and_name`, `number` or `none`. Use Windows text glyphs in `icons`. Named workspaces default to a grid icon and unnamed ones use their number.
- `indicator` accepts `dot`, `pill`, `box` or `circle`. Circles use a number or icon. `inactive-style` accepts `filled` or `outlined`.
- `show` accepts `current` (focused display), `all` (every display) or `active` (one workspace).
- `columns` adds a clickable map of the current workspace, including pinned columns. Visible columns have a frame and the focused one is solid. `columns-width` limits the map to 30–300 logical pixels.
