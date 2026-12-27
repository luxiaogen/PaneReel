PaneReel  ·  Windows  ·  v0.5.0 便携版

先保存工作，退出其他平铺窗口管理器（包括旧版 Drift 和 Wiri）。解压整个文件夹，
用普通用户双击 Try PaneReel.cmd。它先校验随包配置，再启动 PaneReel 并重排窗口。
默认不开机启动。第一次试用建议只打开记事本和浏览器等几个普通窗口。

语言和工作区
  单击托盘图标，打开“主页 → 语言 / Language”，可选跟随系统、简体中文或 English。
  单击工作区指示条切换工作区，右键打开菜单。可在“显示器与工作区”中调整或隐藏指示条。

退出和恢复
  按 Ctrl + Alt + Shift + Q，或在托盘右键 PaneReel，选择“退出 PaneReel”（Quit PaneReel）。
  也可以双击 Exit PaneReel.cmd，通过同目录的 panereel-ctl.exe 请求正常退出。
  正常退出时会尝试恢复窗口的位置和样式。避免在任务管理器中强制结束。
  如果异常结束后有窗口不可见，请重新启动 panereel.exe，再正常退出。
  恢复记录在 %LOCALAPPDATA%\panereel\hidden.json，恢复前请保留它。

先试这几个操作
  Win + Alt + 左 / 右     在各列之间切换，也可以用 H / L
  Win + Alt + 上 / 下     切换同列中的窗口，也可以用 K / J
  Win + Alt + I / U       上一个 / 下一个工作区，工作区指示条上的实心圆表示当前位置
  Win + Alt + O           打开或关闭总览
  Win + Alt + R           切换列宽，预设为 33%、50%、66%、80%
  Win + Alt + F           最大化当前列，再按一次恢复
  Win + Alt + /           快捷键提示
  Ctrl + Win + Alt + 左 / 右    左右移动当前列
  Ctrl + Win + Alt + 上 / 下    在同一列内移动当前窗口
  Ctrl + Win + Alt + I / U      将当前列移到上方 / 下方工作区
  Win + Alt + 1 到 9      切工作区，额外按住 Ctrl 移动整列
  Win + Alt + C / V / W   居中、切换浮动、切换标签列
  Win + Alt + [ 或 ]      与相邻列合并或从堆叠拆出
  Win + Alt + 滚轮        上下切换工作区，横向滚动切换列
  Win + Alt + 左键拖动    拖动窗口，右键拖动调整大小
  单独按住 Win + Alt      约 0.6 秒后显示提示，松开关闭
  Win + Alt + Tab          最近窗口，反引号键只切换同应用窗口
  Win + Alt + 分号 / 单引号   加入左列或右列，不能跨固定列。句号拆到固定列旁
  Win + Alt + 逗号 / 回车     倒序轮换浮窗 / 激活目标窗口，全屏时也保留目标
  Win + Alt + P           固定左列，额外按 Ctrl 固定右列，同侧再按取消
  Ctrl + Win + Alt + S    加入或移出暂存区，首次加入会收起，移出后保持浮动
  Win + Alt + S           显示暂存组，同屏切换工作区时跟随，聚焦后再按收起
  取消固定会放回当前可见列的相应一侧，优先选完整可见列。
  拔屏后目标屏的空闲侧继承固定列，已占用时移来的列随工作区改为平铺。
  退出时会尝试显示隐藏窗口。重启 PaneReel 会恢复仍开着的暂存窗口及其显隐状态。
  关闭再开应用、重启电脑或系统拒绝写入窗口属性后，需要重新加入。
  总览中输入标题或程序名，Tab 切换，Enter 激活，Esc 清空后再按一次退出。
  系统拒绝聚焦时自动退出总览。Ctrl+W 请求关闭所选窗口，注意保存工作。
  把卡片拖到另一张卡片的中间合并，拖到它的左右边缘独立成列。
  鼠标前进侧键              切回上一个窗口，会占用浏览器的前进键

总览
  在总览中用滚轮上下浏览，用 Shift + 滚轮横向浏览，或按住右键拖动。
  多屏同时显示，搜索框可以查各屏窗口。滚轮跟随鼠标所在屏幕。
  单击缩略图切换窗口。卡片限同屏拖放，跨屏松手取消。按 Esc 返回。
  接缝或固定列旁会缩窄实际窗口，列宽保留。完全离屏时停放到屏幕外。
  部分露出但宽高不足时，滚动中先停放，停稳后仍放不下或应用拒绝缩小且越界时自动最小化。
  滚回足够空间时自动还原。任务栏恢复会带回该列。手动最小化不会自动还原。
  试用时可以先把一列移到下一个工作区，再比较滚动浏览和点击切换。
  精确式触控板四指上推进入，下拉退出。松手前可反向拖回。若与系统手势冲突，可将 touchpad { } 改为 touchpad { off; }。

配置和日志
  新安装首次运行会创建 %APPDATA%\PaneReel\config.kdl。
  如果新配置尚不存在，会原地使用已有的 %APPDATA%\Drift\config.kdl。
  已有配置会保留。要试用本版全部默认操作，请双击 Try PaneReel.cmd。
  试用脚本加载同目录的 panereel.kdl。直接双击 panereel.exe 使用用户配置。
  试用夜航主题时，在 panereel.kdl 末尾另起一行加入 include "night.kdl"。
  换成 include "sky.kdl" 可试晴空主题。只保留一行，保存后用托盘菜单的“重新加载配置”。
  默认 Win + Alt，升级保留旧配置。单击托盘图标，在 “输入与快捷键 → 键盘
  → 快捷键修饰键 Mod” 选 Windows + Alt 或旧版 Alt + Shift，点“保存更改”。也可以在当前配置的
  input 段把 mod-key 改为 "win-alt"，保存后用托盘菜单的“重新加载配置”。
  默认按 Win + Alt + O 打开总览，长按 Win + Alt 显示提示。退出键不变。
  若使用 "ctrl-alt"，请把 Ctrl+Mod+ 同步改为 Shift+Mod+，避免绑定冲突。
  默认让文件资源管理器、微信和系统设置浮动。日志在 %LOCALAPPDATA%\panereel\panereel.log。
  如需单独检查配置，可在解压目录的命令提示符运行 panereel.exe --config panereel.kdl validate。

PaneReel 基于 jolionlands 的 Wiri 0.3.0（f6c44cc）开发，操作方式参考 macOS 的 Defi。
三份 exe 请放在同一目录。本版未签名。旧版有隐藏窗口时，请先用旧版恢复并正常退出。
许可和原作者版权声明见随包的 LICENSE。
https://github.com/luxiaogen/PaneReel
https://github.com/jolionlands/wiri
