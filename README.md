# PaneReel

**简体中文** · [English](docs/README.en.md)

**Windows 横向滚动平铺窗口管理器** · Rust / Win32 · [v0.5.0](https://github.com/luxiaogen/PaneReel/releases/tag/v0.5.0)

把文档固定在左边，在右边切换编辑器、终端和浏览器。想找窗口时，打开总览，直接搜中文标题。

[![PaneReel 横向切列，蓝色边框标出当前窗口](docs/assets/panereel-preview.jpg)](docs/assets/panereel.mp4)

下载 **[Windows x64](https://github.com/luxiaogen/PaneReel/releases/download/v0.5.0/PaneReel-v0.5.0-x86_64-pc-windows-msvc.zip)** · [Windows ARM64](https://github.com/luxiaogen/PaneReel/releases/download/v0.5.0/PaneReel-v0.5.0-aarch64-pc-windows-msvc.zip) · [SHA256SUMS](https://github.com/luxiaogen/PaneReel/releases/download/v0.5.0/SHA256SUMS)

[看 40 秒演示](docs/assets/panereel.mp4) · [编译运行](docs/QUICKSTART.md) · [使用指南](docs/README.md) · [切换主题](docs/README.md#调整窗口配色)

## 第一次运行

Intel 或 AMD 电脑选 x64，Windows on Arm 选 ARM64。便携版未签名。先退出其他平铺窗口管理器，完整解压后双击 **Try PaneReel.cmd**。按住 `Win+Alt` 查看全部快捷键。

单击[工作区指示条](docs/reference/NATIVE-SETTINGS.md#workspace-indicator)切换工作区，右键打开菜单。

界面默认跟随 Windows 显示语言。单击托盘图标，在 **主页 → 语言 / Language** 切换简体中文或 English，立即生效。

| 操作 | 默认快捷键 |
| --- | --- |
| 左右切列 | `Win+Alt+← / →` |
| 固定左列或取消固定 | `Win+Alt+P` |
| 加入或移出暂存区 | `Ctrl+Win+Alt+S` |
| 显示或收起暂存区 | `Win+Alt+S` |
| 打开总览搜索 | `Win+Alt+O` |
| 退出并恢复窗口 | `Ctrl+Alt+Shift+Q` |

## 来源与验证

基于 [jolionlands 的 Wiri 0.3.0](https://github.com/jolionlands/wiri/tree/f6c44cc4b39a2d1e552cc931cf0a4666c2b91084) 开发，固定列和暂存区的操作参考了 macOS 上的 [Defi](https://github.com/qeude/Defi)。保留原作者的 [MIT 许可与版权声明](LICENSE)。

已通过 [Windows x64 和 ARM64 原生测试及 x64 真窗测试](https://github.com/luxiaogen/PaneReel/actions/runs/52052352949)。演示取材于 Windows 虚拟机，物理双屏和触控板仍待实测。

[当前构建](https://github.com/luxiaogen/PaneReel/actions/workflows/ci.yml) · [更新记录](CHANGELOG.md) · [参与开发](CONTRIBUTING.md) · [项目沿革](docs/archive/README.md)
