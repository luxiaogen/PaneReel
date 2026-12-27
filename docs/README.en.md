# PaneReel

[简体中文](../README.md) · **English**

**A scrolling tiling window manager for Windows** · Rust / Win32 · [v0.5.0](https://github.com/luxiaogen/PaneReel/releases/tag/v0.5.0)

Pin a document on the left and scroll through your editor, terminal and browser on the right. Open the overview to search window titles, including Chinese text.

[![PaneReel scrolling between columns, with a blue border around the focused window](assets/panereel-preview.jpg)](assets/panereel.mp4)

Download **[Windows x64](https://github.com/luxiaogen/PaneReel/releases/download/v0.5.0/PaneReel-v0.5.0-x86_64-pc-windows-msvc.zip)** · [Windows ARM64](https://github.com/luxiaogen/PaneReel/releases/download/v0.5.0/PaneReel-v0.5.0-aarch64-pc-windows-msvc.zip) · [SHA256SUMS](https://github.com/luxiaogen/PaneReel/releases/download/v0.5.0/SHA256SUMS)

[Watch the 40-second demo](assets/panereel.mp4) · [Build and run](QUICKSTART.md) · [Settings](reference/NATIVE-SETTINGS.md) · [Themes (中文)](README.md#调整窗口配色)

## First run

Choose x64 for Intel or AMD, or ARM64 for Windows on Arm. The portable build is unsigned. Quit any other tiling window managers, extract the entire ZIP and double-click **Try PaneReel.cmd**. Hold `Win+Alt` to see all shortcuts.

Click a workspace on the [workspace indicator](reference/NATIVE-SETTINGS.md#workspace-indicator) to switch to it. Right-click for the tray menu.

PaneReel follows the Windows display language by default. Click the tray icon and choose **Home → Language / 语言** to switch to English or 简体中文 immediately.

| Action | Default shortcut |
| --- | --- |
| Focus the column to the left or right | `Win+Alt+← / →` |
| Pin or unpin the left column | `Win+Alt+P` |
| Add a window to the scratchpad or remove it | `Ctrl+Win+Alt+S` |
| Show or hide the scratchpad | `Win+Alt+S` |
| Open overview search | `Win+Alt+O` |
| Quit and restore windows | `Ctrl+Alt+Shift+Q` |

## Origins and testing

PaneReel builds on [Wiri 0.3.0 by jolionlands](https://github.com/jolionlands/wiri/tree/f6c44cc4b39a2d1e552cc931cf0a4666c2b91084). Pinned columns and the scratchpad take inspiration from [Defi](https://github.com/qeude/Defi) on macOS. The original [MIT license and copyright notice](../LICENSE) are preserved.

PaneReel passed [native x64 and ARM64 tests and live UI tests on x64](https://github.com/luxiaogen/PaneReel/actions/runs/52052352949). The demo was captured in a Windows VM. Physical dual-monitor and touchpad tests are still pending.

[CI](https://github.com/luxiaogen/PaneReel/actions/workflows/ci.yml) · [Changelog](../CHANGELOG.md) · [Contributing](../CONTRIBUTING.md) · [Project history](archive/README.md)
