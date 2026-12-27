# PaneReel for Windows

中文说明见同目录的 `README.txt`。

## Start and quit

1. Extract the entire ZIP into a writable folder. Keep the three executables together. This portable build is unsigned.
2. Save your work and quit any other tiling manager, including Drift or Wiri. Double-click **Try PaneReel.cmd** as a regular user. It checks `panereel.kdl` in this folder, then arranges open windows.
3. Press `Win+Alt+Left` or `Win+Alt+Right` to change columns, `Win+Alt+P` to pin the left column, or `Win+Alt+O` to search open windows. Hold `Win+Alt` for the shortcut guide.
4. Press `Ctrl+Alt+Shift+Q` or double-click **Exit PaneReel.cmd** to quit and let PaneReel restore your windows.

## Preferences

Click the tray icon to edit the active configuration. **Home → Language / 语言** switches between the Windows display language, English and Simplified Chinese. Click a workspace on the indicator to switch to it. Right-click for the tray menu.

For a theme, add `include "night.kdl"` or `include "sky.kdl"` on its own line at the end of `panereel.kdl`, then choose **Reload config** in the tray menu. Keep any included files and backups alongside your configuration when upgrading.

Running `panereel.exe` directly uses your user profile by default. If `%APPDATA%\PaneReel\config.kdl` is absent, PaneReel will reuse an existing `%APPDATA%\Drift\config.kdl` in place. Back up your previous configuration before editing it.

[Documentation](https://github.com/luxiaogen/PaneReel) · [Troubleshooting](https://github.com/luxiaogen/PaneReel/blob/main/docs/TROUBLESHOOTING.md) · [Issues](https://github.com/luxiaogen/PaneReel/issues)

Based on Wiri 0.3.0 by jolionlands, with workflows inspired by Defi. See `LICENSE` for the original MIT notice.
