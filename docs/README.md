# PaneReel 使用指南

[从源码构建](QUICKSTART.md) · [从 Drift 升级](#从-drift-升级) · [切换主题](#调整窗口配色) · [快捷键](#默认键位) · [多屏与触控板](#多屏和触控板) · [排错](#配置没生效时)

## 第一次运行

从[发布页](https://github.com/luxiaogen/PaneReel/releases/tag/v0.5.0)下载未签名的便携 ZIP。Intel 或 AMD 电脑选 `x86_64`，Windows on Arm 选 `aarch64`。

1. 保存工作，正常退出旧版 Drift、Wiri 和其他平铺窗口管理器。完整解压便携包，保留同目录下的 `panereel.exe`、`panereel-ctl.exe` 和 `panereel-settings.exe`。
2. 打开记事本和浏览器，双击 **Try PaneReel.cmd**。脚本会先校验随包的 [panereel.kdl](../resources/panereel.kdl)，然后启动平铺。资源管理器、微信和系统设置默认浮动。
3. 按 `Win+Alt+R` 切换列宽，按 `Win+Alt+P` 将当前列固定到左边，再用 `Win+Alt+→` 切换右边的窗口。聚焦固定列后再按一次 `Win+Alt+P` 即可取消固定。

按 `Ctrl+Alt+Shift+Q`、在托盘菜单选择 **退出 PaneReel（Quit PaneReel）** 或双击 **Exit PaneReel.cmd** 正常退出。程序会尝试恢复窗口原来的位置和样式。

### 从 Drift 升级

- 直接运行 **panereel.exe** 时，全新安装会创建 `%APPDATA%\PaneReel\config.kdl`。如果这个文件不存在，但 `%APPDATA%\Drift\config.kdl` 仍在，会原地读取旧文件，保留相对路径引用。保存设置会写入当前使用的文件，修改前建议备份整个配置目录。
- 显式指定文件时，`--config` 优先，其次依次为 `PANEREEL_CONFIG`、旧版 `WIRI_CONFIG` 和 `NIRI_CONFIG`。想单独试用新默认值，使用 **Try PaneReel.cmd**。
- 请先在旧版中关闭开机自启并正常退出，再启用新版本。旧版有未恢复的隐藏窗口时，先用旧程序恢复。新版本使用单独的日志、恢复记录和 IPC 管道。旧脚本请改用同一套 `panereel-ctl.exe`。

## 调整窗口配色

<p align="center">
  <img src="assets/themes.svg" width="100%" alt="PaneReel 配色示意。夜航使用深蓝背景和薄荷绿焦点环，晴空使用浅蓝背景和蓝色焦点环。">
</p>

配色示意　[夜航](../resources/examples/themes/night.kdl) · [晴空](../resources/examples/themes/sky.kdl)

用 **Try PaneReel.cmd** 启动时，配置文件是解压目录里的 `panereel.kdl`。两个主题已放在同一目录，直接在这个文件末尾加下方的 `include` 即可。用 **panereel.exe** 启动时，按下面的步骤修改用户配置。

### 用设置面板改焦点环

单击托盘里的 PaneReel 图标，打开当前运行配置的设置。进入 **布局（Layout）**，按下表修改，再点 **保存更改（Save changes）**。切回一个平铺窗口查看效果。

| 设置项 | 作用 | 示例值 |
| --- | --- | --- |
| 活动窗口边框颜色（Active border color） | 当前窗口的边框 | `#5EEAD4` |
| 焦点环颜色（Focus ring color） | 边框外的焦点环 | `#5EEAD4` |
| 焦点环宽度（Focus ring width） | 环的宽度，填 0 隐藏 | `3` |

### 应用整套配色

选一套示例。两套都保留原来的快捷键、列宽和浮动规则，应用内部的配色由应用自己控制。

| 颜色 | [夜航 · night.kdl](../resources/examples/themes/night.kdl) | [晴空 · sky.kdl](../resources/examples/themes/sky.kdl) |
| --- | --- | --- |
| 当前窗口 | `#5EEAD4` | `#2563EB` |
| 其他窗口 | `#425571` | `#99B4CF` |
| 总览背景 | `#101C2C` | `#E8F1FB` |

1. 右键 PaneReel 托盘图标，选择 **Open config folder**。默认目录是 `%APPDATA%\PaneReel`。先备份其中的 `config.kdl`，保留同目录的其他配置文件。
2. 把上表里的两个 `.kdl` 文件保存到这个目录，和 `config.kdl` 放在一起。从 GitHub 下载时选择 **Download raw file**，确认文件名末尾没有多出 `.txt`。
3. 打开 `config.kdl`，在**文件末尾**另起一行，粘贴下面这行并保存。

```kdl
include "night.kdl"
```

4. 从托盘菜单选择 **重新加载配置（Reload config）**。按 `Win+Alt+O` 检查总览背景，按 `Esc` 返回，再切换窗口看焦点环。

- **切换到晴空**　把刚才那一行改为 `include "sky.kdl"`，保存并重载。
- **恢复原配色**　删掉自己加的那一行，保存并重载。
- **微调颜色**　编辑选中的主题文件。`active-color` 控制当前窗口，`inactive-color` 控制其他窗口，`backdrop-color` 控制总览背景。

> 通过命令行或环境变量指定了配置文件时，请把主题放在那个文件旁边。

### 只切换设置窗口的深浅色

设置窗口默认跟随 Windows 的深浅色和强调色，高对比度优先。先关闭设置窗口，在解压目录打开 PowerShell，运行下面的命令即可临时使用深色界面。

```powershell
.\panereel-settings.exe --theme dark
```

将 `dark` 换成 `light` 可用浅色，换成 `system` 可跟随系统。这个参数只影响本次打开的设置窗口。

## 键鼠速查

### 避开输入法切换快捷键

新安装和 **Try PaneReel.cmd** 默认用 `Win+Alt`，避开 Windows 的 `Alt+Shift` 输入语言切换。升级会保留已有配置。要从旧版切换，可以任选一种方式。

- **设置面板**　单击 PaneReel 托盘图标，进入 **输入与快捷键 → 键盘 → 快捷键修饰键 Mod**，选 **Windows + Alt**，点 **保存更改**。想用旧键位可选 **Alt + Shift**。
- **配置文件**　用 **Try PaneReel.cmd** 启动时编辑同目录的 [panereel.kdl](../resources/panereel.kdl)。直接运行 **panereel.exe** 时编辑正在使用的 `config.kdl`。将已有 `input` 块里的那一行改为 `mod-key "win-alt"`，保存后在托盘选择 **重新加载配置（Reload config）**。改回 `mod-key "alt-shift"` 即可恢复旧键位。

按 `Win+Alt+O` 打开总览，单独按住 `Win+Alt` 约 600 毫秒显示快捷键。下表中的 `Win+Alt` 随 Mod 改变，鼠标操作也一样。**退出始终用 `Ctrl+Alt+Shift+Q`**。如果选择 `ctrl-alt`，还要把 `Ctrl+Mod+` 改成 `Shift+Mod+`，避免移动和聚焦使用同一组合键。

### 默认键位

| 操作 | 默认绑定 |
| --- | --- |
| 左右切列 | `Win+Alt+←/→` 或 `Win+Alt+H/L` |
| 同列上下切换 | `Win+Alt+↑/↓` 或 `Win+Alt+K/J` |
| 工作区提示 | 切换时在目标屏上方短暂显示编号或名称，实心圆标记当前位置，最多显示 5 个圆点 |
| 上一个 / 下一个工作区 | `Win+Alt+I/U` |
| 左右移动整列 | `Ctrl+Win+Alt+←/→` |
| 同列内移动窗口 | `Ctrl+Win+Alt+↑/↓` 或 `Ctrl+Win+Alt+K/J` |
| 整列移到上方 / 下方工作区 | `Ctrl+Win+Alt+I/U`，也可按住 `Ctrl+Win+Alt` 再按 `PageUp` 或 `PageDown` |
| 切换工作区 / 移动整列到指定工作区 | `Win+Alt+1…9` / `Ctrl+Win+Alt+1…9` |
| 居中 / 浮动 / 标签列 | `Win+Alt+C/V/W` |
| 合入相邻列或拆出 | `Win+Alt+[` 或 `Win+Alt+]` |
| 切换工作区 / 切换列 | 按住 `Win+Alt` 纵向 / 横向滚轮 |
| 移动 / 缩放窗口 | 按住 `Win+Alt` 左键 / 右键拖动 |
| 最近窗口 / 同应用窗口 | `Win+Alt+Tab` / Win+Alt+反引号 |
| 切换列宽 / 最大化当前列 | `Win+Alt+R/F` |
| 固定当前列到左侧 / 右侧 | `Win+Alt+P` / `Ctrl+Win+Alt+P`，同侧再按一次取消 |
| 加入或移出暂存区 | `Ctrl+Win+Alt+S`。首次加入会收起，移出后保持浮动，按 `Win+Alt+V` 回到平铺 |
| 取出或收起暂存区 | `Win+Alt+S` 显示整组，在同屏切换工作区时跟随。聚焦组内窗口再按收起，最小化的窗口保持最小化 |
| 打开或关闭总览 | `Win+Alt+O` |
| 总览中浏览 | 滚轮上下，`Shift` + 滚轮左右，或按住右键拖动 |
| 总览中搜索 | 输入窗口名或应用名，Tab 切换，Enter 激活，Esc 清空后再按一次退出。系统拒绝聚焦时自动退出总览。Ctrl+W 请求关闭所选窗口 |
| 总览中整理卡片 | 拖到目标卡片中央合并，拖到左右外侧四分之一区域独立成列。拖到两行间新建工作区 |
| 加入左列 / 加入右列 / 单独拆出 | Win+Alt 加分号、单引号、句号。合并不能跨越固定列，拆出的窗口紧靠原固定列 |
| 轮换浮窗 / 激活窗口 | Win+Alt 加逗号按列表倒序循环浮窗，Win+Alt 加回车激活目标窗口。全屏时也保留目标 |
| 返回上一窗口 | 鼠标前进侧键，会占用浏览器的前进键 |
| 查看快捷键 | 单独按住 `Win+Alt` 约 600 毫秒，或按 `Win+Alt+/` |
| 退出 PaneReel | `Ctrl+Alt+Shift+Q` |

## 多屏和触控板

- `Win+Alt+O` 在各屏同时打开总览。搜索框位于打开总览的屏幕，搜索范围包括各屏上的窗口和未选中的标签，不含已收起的暂存窗口和最小化窗口。
- 默认开启自由滚动。鼠标在哪块屏幕上，滚轮和右键拖动就浏览那块屏幕。在副屏点击卡片或工作区即可切换。卡片整理限同一屏幕，跨屏松手取消拖放。
- 固定列由所在显示器的各工作区共用。再次按同侧固定键即可取消固定。左侧固定列会插在当前工作区首个完整可见列之前，右侧固定列会插在最后一个完整可见列之后。如果没有完整可见列，就按部分可见列定位。滚动中按键会按滚动终点计算。
- 拔掉显示器时，接收窗口的屏幕会接手空闲侧的固定列。如果同侧已占用，原固定列不动，移来的列跟原工作区一起进入普通平铺区。
- 要把固定列里的窗口加入暂存组，先取消固定。退出 PaneReel 时会尝试显示收起的窗口。重启 PaneReel 后，仍然开着的窗口会恢复暂存组成员身份、显示或收起状态，并尽量回到之前的浮窗位置。按 `Win+Alt+S` 召回，按 `Ctrl+Win+Alt+S` 将当前窗口移出组。
- 分组标记随 Windows 窗口一起销毁。关闭再打开应用、重启电脑或系统不允许写入窗口属性时，需要重新加入。程序不会替你启动已关闭的应用。
- 平铺窗口跨过屏幕接缝或被固定列挡住时，PaneReel 会把实际窗口缩到可见范围，文字可能重新换行。原列宽保留。完全离屏时，窗口停放到所有屏幕下方。
- 如果只露出一部分，且宽或高不足应用要求，滚动中先临时停放，停稳后仍放不下才自动最小化。应用拒绝缩小且仍越界时，PaneReel 会根据实际窗口尺寸判断何时能放回。滚回足够空间时自动还原，从任务栏主动恢复会尝试把该列带回视野。自己最小化的窗口仍需手动恢复。
- 精确式触控板默认开启。四指上推进入总览，下拉退出，松手前可以反向拖回。Windows 自身的手势可能同时响应，可将 `touchpad { }` 改为 `touchpad { off; }` 后重载，关闭 PaneReel 的触控板手势。

## 配置没生效时

在解压目录打开 PowerShell，检查默认配置和它引用的主题文件。若启动时指定了其他配置，请将实际路径作为参数传给 `validate-config`。

```powershell
.\panereel-ctl.exe validate-config .\panereel.kdl
```

按报错中的文件名和行号定位问题。检查主题文件是否存在、色值是否带引号，修正后再选 **重新加载配置（Reload config）**。重载失败时会沿用上一次有效配置。日志位于 `%LOCALAPPDATA%\panereel\panereel.log`。

如果异常退出后有窗口不可见，重新启动 PaneReel，再正常退出。恢复前保留 `%LOCALAPPDATA%\panereel\hidden.json`。

## 验证范围

[Windows 双架构云测](https://github.com/luxiaogen/PaneReel/actions/runs/52052352949)覆盖了原生测试，并在 x64 上验证了工作区指示条、语言切换和托盘菜单。改名前的 v0.5 通过了 [Windows x64 原生测试和 WinForms 真窗测试](https://github.com/luxiaogen/PaneReel/actions/runs/51951685367)，包括宽窗缩窄、滚回还原和外部请求恢复。任务栏实际点击、物理双屏热插拔与混合 DPI、精确式触控板及不同输入法仍需实机验证。

[设置面板](reference/NATIVE-SETTINGS.md) · [故障排查](TROUBLESHOOTING.md) · [开发文档](reference/DOCUMENTATION.md) · [项目沿革](archive/README.md) · [返回首页](../README.md)
