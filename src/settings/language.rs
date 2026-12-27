//! The companion and the tray share a per-user preference, independent of
//! any open configuration or unsaved edits.
use windows::{
    core::{w, PCWSTR},
    Win32::{
        Globalization::GetUserDefaultUILanguage,
        System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD},
    },
};

const KEY: PCWSTR = w!("Software\\PaneReel");
const NAME: PCWSTR = w!("Language");

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
pub(super) enum Preference {
    System = 0,
    Chinese = 1,
    English = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Locale {
    English,
    Chinese,
}

impl Preference {
    pub(super) fn from_index(index: u32) -> Self {
        match index {
            1 => Self::Chinese,
            2 => Self::English,
            _ => Self::System,
        }
    }

    pub(super) fn load() -> Self {
        Self::from_index(super::theme::registry_dword(KEY, NAME).unwrap_or(0))
    }

    pub(super) fn save(self) -> windows::core::Result<()> {
        let value = self as u32;
        unsafe {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                KEY,
                NAME,
                REG_DWORD.0,
                Some(std::ptr::addr_of!(value).cast()),
                std::mem::size_of::<u32>() as u32,
            )
            .ok()
        }
    }

    fn resolve(self, lang_id: u16) -> Locale {
        // PRIMARYLANGID: zh-CN, zh-TW, zh-HK etc. share the same translation.
        match self {
            Self::Chinese => Locale::Chinese,
            Self::System if lang_id & 0x03ff == 4 => Locale::Chinese,
            _ => Locale::English,
        }
    }

    pub(super) fn locale(self) -> Locale {
        self.resolve(unsafe { GetUserDefaultUILanguage() })
    }
}

impl Locale {
    pub(crate) fn current() -> Self {
        Preference::load().locale()
    }

    pub(super) fn action(self, label: &str) -> String {
        if self == Self::Chinese {
            for prefix in [
                "Go to workspace",
                "Send window to workspace",
                "Column width",
            ] {
                if let Some(suffix) = label.strip_prefix(prefix).and_then(|s| s.strip_prefix(' ')) {
                    return format!("{} {suffix}", self.text(prefix));
                }
            }
            if let Some(program) = label
                .strip_prefix("Open ")
                .filter(|_| label != "Open Settings" && label != "Open the overview selection")
            {
                return format!("打开 {program}");
            }
        }
        self.text(label).into()
    }

    pub(super) fn status(self, value: &str) -> String {
        if self == Self::English {
            return value.into();
        }
        if let Some((version, pid)) = value
            .strip_prefix("Running · ")
            .and_then(|s| s.split_once(" · process "))
        {
            return format!("运行中 · {version} · 进程 {pid}");
        }
        // Field validation reports the field label followed by its reason.
        if let Some((label, reason)) = value.split_once(": ") {
            if super::fields::FIELDS
                .iter()
                .any(|field| field.label == label)
            {
                return format!("{}：{}", self.text(label), self.validation(reason));
            }
            if self.text(label) != label {
                return format!("{}：{reason}", self.text(label));
            }
        }
        if let Some((chord, command)) = value
            .strip_suffix(". Select Replace existing shortcut to change it.")
            .and_then(|v| v.split_once(" already runs "))
        {
            return format!("{chord} 已绑定 {command}。请勾选“替换”后重试。");
        }
        self.validation(value)
    }

    fn validation(self, reason: &str) -> String {
        for (prefix, kind) in [
            ("Enter a whole number between ", "整数"),
            ("Enter a number between ", "数字"),
        ] {
            if let Some((min, max)) = reason
                .strip_prefix(prefix)
                .and_then(|s| s.strip_suffix('.'))
                .and_then(|s| s.split_once(" and "))
            {
                return format!("请输入 {min} 到 {max} 之间的{kind}。");
            }
        }
        self.text(reason).into()
    }

    // Only UI-owned strings go through the catalogue. Keep keys, paths,
    // raw diagnostics and user-authored names in their original form.
    pub(crate) fn text(self, value: &str) -> &str {
        if self == Self::English {
            return value;
        }
        match value {
            "Language / 语言" => "语言 / Language",
            "Follow system" => "跟随系统",
            "Could not save the language preference" => "无法保存语言偏好",
            "&Revert" => "还原(&R)",
            "Start PaneReel, then refresh to see your displays and workspaces." => "启动 PaneReel 后刷新，即可查看显示器和工作区。",
            "Process" => "进程",
            "process" => "进程",
            "Settings" => "设置",
            "Focus previous window" => "切换到上一个窗口",
            "Show or hide tiled windows" => "显示或隐藏平铺窗口",
            "Take screenshot" => "截取屏幕",
            "Capture focused window" => "截取焦点窗口",
            "About PaneReel" => "关于 PaneReel",
            "Version" => "版本",
            "A scrollable tiling window manager for Windows." => "适用于 Windows 的滚动平铺窗口管理器。",
            "PaneReel — screenshot failed" => "PaneReel — 截图失败",
            "Top-left corner" => "左上角",
            "Top-right corner" => "右上角",
            "Bottom-left corner" => "左下角",
            "Bottom-right corner" => "右下角",
            "Wheel ↑" => "滚轮 ↑",
            "Wheel ↓" => "滚轮 ↓",
            "Wheel ←" => "滚轮 ←",
            "Wheel →" => "滚轮 →",
            "All applications" => "所有应用",
            "Choose on or off." => "请选择开或关。",
            "Enter a hex color such as #3381D9." => "请输入十六进制颜色，例如 #3381D9。",
            "Choose a listed value." => "请从列表中选择。",
            "Choose a listed modifier." => "请从列表中选择修饰键。",
            "Choose an action from the list." => "请从列表中选择操作。",
            "Enter an executable name, for example notepad.exe." => "请输入可执行文件名，例如 notepad.exe。",
            "Use an executable name on one line." => "请在一行内输入可执行文件名。",
            "Invalid shortcut" => "无效的快捷键",
            "This chord has a built-in action. Select Replace existing shortcut to change it." => "此组合键已有内置操作，请勾选“替换”后重试。",
            "Saved on disk, but reload failed" => "已保存，但重新加载失败",
            "The config file changed outside Settings and no longer loads" => "配置文件已在外部修改，无法加载",
            "Configuration saved on disk. Startup was not changed and the running manager was not reloaded" => "配置已保存，启动项未更改，管理器未重新加载",
            "Left click" => "左键",
            "Right click" => "右键",
            "Middle click" => "中键",
            "Back button" => "后退键",
            "Forward button" => "前进键",
            "Gap between windows" => "窗口间距",
            "Logical pixels, 0–1000" => "逻辑像素，0–1000",
            "Gap at screen edges" => "屏幕边缘间距",
            "Column sizing" => "列宽模式",
            "Proportional shares the available width" => "按比例分配可用宽度",
            "Column width" => "列宽",
            "Pixels, 80–16384; also sets the proportional minimum" => "80–16384 像素，也用作按比例分配时的最小宽度",
            "New-column width" => "新建列宽度",
            "Pixels, percentage (50%), or blank for app default" => "像素或百分比（如 50%），留空使用应用默认值",
            "Border width" => "边框宽度",
            "Pixels, 0–128; 0 hides borders" => "0–128 像素，设为 0 隐藏边框",
            "Active border color" => "活动窗口边框颜色",
            "Hex color, #RRGGBB or #RRGGBBAA" => "十六进制颜色，#RRGGBB 或 #RRGGBBAA",
            "Focus ring width" => "焦点环宽度",
            "Pixels, 0–128; 0 hides the focus ring" => "0–128 像素，设为 0 隐藏焦点环",
            "Focus ring color" => "焦点环颜色",
            "3D depth" => "立体阴影",
            "Windows float on shadows, the focused one highest" => "用阴影突出窗口层次，焦点窗口浮在最上方",
            "Depth height" => "悬浮高度",
            "0.25–3; 1 is normal, 2 floats twice as high" => "范围 0.25–3，1 为正常高度，2 为两倍高度",
            "Animate window movement" => "窗口移动动画",
            "Switch off to reduce motion" => "关闭可减少动态效果",
            "Animation speed factor" => "动画时长倍数",
            "0.1–10; 1 is normal, 2 is twice as slow" => "范围 0.1–10，1 为正常速度，2 为半速",
            "Mod shortcut prefix" => "快捷键修饰键 Mod",
            "Try Windows + Alt if Alt + Shift switches input languages" => "若 Alt + Shift 触发输入法切换，可改用 Windows + Alt",
            "Focus follows mouse" => "焦点跟随鼠标",
            "Focus the window under the pointer" => "自动聚焦鼠标指向的窗口",
            "Mouse focus delay" => "聚焦延迟",
            "Milliseconds, 0–60000" => "毫秒，0–60000",
            "Move pointer to focused window" => "将鼠标移至焦点窗口",
            "Applies when keyboard focus changes" => "用键盘切换焦点时生效",
            "Touchpad swipes" => "触控板滑动",
            "3 and 4 fingers navigate; set Windows’ swipes to Nothing" => "支持三指和四指导航，请将 Windows 对应手势设为“无”",
            "Overview hot corner" => "总览触发角",
            "Push the pointer into the top-left corner" => "将鼠标移到屏幕左上角打开总览",
            "Show shortcut guide on start" => "启动时显示快捷键提示",
            "The guide can also be opened with its shortcut" => "也可以用快捷键随时查看",
            "Columns before scrolling" => "开始滚动前的列数",
            "0–32; 0 allows unlimited columns" => "范围 0–32，0 表示不限列数",
            "Center the focused column" => "居中显示焦点列",
            "Controls the workspace camera" => "调整工作区视口的位置",
            "Keep an empty workspace above first" => "在首个工作区上方保留空工作区",
            "Makes the upward workspace action available" => "允许从首个工作区继续向上切换",
            "Share horizontal position across workspaces" => "工作区共享横向滚动位置",
            "PaneReel’s unified-grid layout" => "使用 PaneReel 的统一网格布局",
            "Show workspace indicator" => "显示工作区指示条",
            "Click a workspace to switch, right-click for the tray menu" => "单击切换工作区，右键打开托盘菜单",
            "Workspaces to show" => "显示范围",
            "Current display, all displays or active workspace only" => "当前显示器、所有显示器或仅当前工作区",
            "Workspace labels" => "工作区标签",
            "Names fall back to numbers. Set custom icons in menu-bar." => "没有名称时显示编号，可在 menu-bar 中自定义图标",
            "Indicator shape" => "指示器形状",
            "Circles show a number or an icon" => "圆形中可显示编号或图标",
            "Inactive workspaces" => "非活动工作区样式",
            "Empty workspaces are dimmer" => "空工作区显示较暗",
            "Equal widths" => "等宽显示",
            "Applies to pills and boxes" => "适用于胶囊和方框",
            "Show column map" => "显示列地图",
            "Click a bar to focus that column" => "单击竖条可聚焦对应列",
            "Column map width" => "列地图宽度",
            "30–300 logical pixels" => "30–300 逻辑像素",
            "Home" => "主页",
            "Layout" => "布局",
            "Input & shortcuts" => "输入与快捷键",
            "Applications" => "应用程序",
            "Displays & workspaces" => "显示器与工作区",
            "Diagnostics" => "诊断",
            "Your windows, arranged your way." => "按你的习惯管理窗口。",
            "Spacing, column sizes and the details around each window." => "调整窗口间距、列宽和窗口外观。",
            "How you move between windows, and every shortcut PaneReel knows." => "调整窗口切换方式，查看和设置快捷键。",
            "Decide where applications open and how they are arranged." => "设置应用打开的位置和排列方式。",
            "Workspace defaults and the displays PaneReel can see." => "设置工作区，查看已识别的显示器。",
            "Configuration health, installed build and useful locations." => "检查配置、版本和相关文件的位置。",
            "Spacing" => "间距",
            "Columns" => "列",
            "Border" => "边框",
            "Focus ring" => "焦点环",
            "Depth" => "立体效果",
            "Motion" => "动画",
            "Keyboard" => "键盘",
            "Mouse" => "鼠标",
            "Touchpad and gestures" => "触控板与手势",
            "Workspaces" => "工作区",
            "Workspace indicator" => "工作区指示条",
            "Proportional" => "按比例",
            "Fixed width" => "固定宽度",
            "Windows key" => "Windows 键",
            "Never" => "从不",
            "Always" => "始终",
            "When columns overflow" => "列超出屏幕时",
            "Name" => "名称",
            "Icon" => "图标",
            "Icon and name" => "图标和名称",
            "Number" => "编号",
            "No label" => "无标签",
            "Dot" => "圆点",
            "Box" => "方框",
            "Pill" => "胶囊",
            "Circle" => "圆形",
            "Outlined" => "描边",
            "Filled" => "实心",
            "Current display" => "当前显示器",
            "All displays" => "所有显示器",
            "Active workspace" => "当前工作区",
            "size unknown" => "尺寸未知",
            "an unknown display" => "未知显示器",
            ", focused" => "，已聚焦",
            ", active" => "，活动",
            "No workspaces reported." => "未检测到工作区。",
            "On" => "开",
            "Off" => "关",
            "Preview only. The window manager was not started." => "仅供预览，未启动窗口管理器。",
            "Checking PaneReel…" => "正在检查 PaneReel…",
            "Window manager" => "窗口管理器",
            "&Save changes" => "保存更改(&S)",
            "Re&fresh" => "刷新(&F)",
            "The configuration needs attention" => "配置需要检查",
            "Open Diagnostics for the validation error and the file location." => "请前往“诊断”查看错误和文件位置。",
            "Open config file" => "打开配置文件",
            "PaneReel is running" => "PaneReel 正在运行",
            "Your windows stay where they are until you start it." => "启动前，窗口会保持在原位。",
            "PaneReel is stopped" => "PaneReel 已停止",
            "Checking PaneReel" => "正在检查 PaneReel",
            "PaneReel needs attention" => "PaneReel 需要检查",
            "&Start PaneReel" => "启动 PaneReel(&S)",
            "S&top PaneReel" => "停止 PaneReel(&T)",
            "Start with Windows" => "随 Windows 启动",
            "Everyday shortcuts" => "常用快捷键",
            "See all shortcuts" => "查看全部快捷键",
            "None of the everyday actions has a shortcut. See all shortcuts lists yours." => "常用操作尚未绑定快捷键，可查看全部快捷键。",
            "No shortcuts are configured yet. Add them on Input & shortcuts." => "尚未设置快捷键，请在“输入与快捷键”中添加。",
            "Configuration or startup needs attention. Open Diagnostics for details." => "配置或启动项需要检查，请查看“诊断”。",
            "All shortcuts" => "全部快捷键",
            "No shortcuts are configured yet." => "尚未设置快捷键。",
            "Add or change a shortcut" => "添加或修改快捷键",
            "Keys" => "按键组合",
            "For example Mod+Shift+H" => "例如 Mod+Shift+H",
            "Action" => "操作",
            "What the keys do" => "按下组合键时执行的操作",
            "Replace the shortcut already on these keys" => "替换此组合键已绑定的操作",
            "&Add shortcut" => "添加快捷键(&A)",
            "Added shortcuts take effect when you save." => "保存更改后，新快捷键生效。",
            "1 shortcut change added. Save changes applies it." => "已添加 1 个快捷键更改，保存后生效。",
            "Rules in your config" => "应用规则",
            "Order is kept. Rules in included files stay in those files." => "保留原有顺序。引用文件中的规则仍在原文件中。",
            "No application rules yet" => "尚未添加应用规则",
            "Rules decide where an app opens and how wide it starts. Add one below." => "规则决定应用打开的位置和初始宽度，可在下方添加。",
            "Edit selected rule" => "编辑选中的规则",
            "Edit the KDL directly, or load the rule into the form below." => "直接编辑 KDL，或在下方表单中编辑。",
            "Edit the selected rule" => "编辑此规则",
            "Add a rule" => "添加规则",
            "New rule" => "新建规则",
            "Its match and any advanced settings stay as they are." => "保留原有匹配条件和高级设置。",
            "Match an app by its executable name, then choose how it opens." => "填写应用的可执行文件名，然后选择打开方式。",
            "Executable name" => "可执行文件名",
            "For example notepad.exe" => "例如 notepad.exe",
            "Workspace" => "工作区",
            "A named workspace, or blank to inherit" => "填写已有工作区名称，留空沿用原设置",
            "Pixels, a percentage, app, or blank to inherit" => "像素、百分比或 app，留空沿用原设置",
            "Opening mode" => "打开方式",
            "Floating windows sit above the columns" => "浮动窗口显示在平铺列上方",
            "Use default" => "使用默认值",
            "Floating" => "浮动",
            "Tiled" => "平铺",
            "Update rule" => "更新规则",
            "Add rule" => "添加规则",
            "Preview matches" => "预览匹配",
            "Preview matches checks the windows PaneReel saw last." => "预览使用 PaneReel 最近检测到的窗口。",
            "1 new rule added. Save changes applies it." => "已添加 1 条规则，保存后生效。",
            "What PaneReel sees now" => "当前显示器与工作区",
            "Named workspaces and per-display settings are in the config file. Resolution and refresh rate are in Windows Settings." => "请在配置文件中设置工作区名称和各显示器选项。分辨率和刷新率请在 Windows 设置中调整。",
            "Valid. The root and included files passed PaneReel’s decoder." => "配置有效，主配置和引用文件均已通过检查。",
            "No changes saved in this session." => "本次尚未保存更改。",
            "On for this config." => "已为当前配置启用。",
            "Off." => "已关闭。",
            "Configuration" => "配置状态",
            "Settings build" => "设置程序版本",
            "Config file" => "配置文件",
            "Running manager" => "运行中的管理器",
            "Last backup" => "最近备份",
            "Open config folder" => "打开配置文件夹",
            "Open log folder" => "打开日志文件夹",
            "Releases on GitHub" => "在 GitHub 查看版本",
            "Settings saves its changes in small files next to your config, with backups, so keep them together. Your comments and hand-written settings are never removed." => "更改和备份保存在配置文件旁，请将它们放在一起。手写配置和注释会保留。",
            "No config" => "无配置",
            "The selected rule is no longer available" => "所选规则已不可用",
            "Choose Update rule, or Revert, before editing another rule." => "请先更新规则或还原更改，再编辑其他规则。",
            "Select a rule first." => "请先选择一条规则。",
            "selected rule" => "所选规则",
            "Fix this rule’s KDL before using its common controls." => "请先修复规则中的 KDL，再使用表单编辑。",
            "No window rule found" => "未找到窗口规则",
            "Existing match (unchanged)" => "现有匹配条件（不变）",
            "Use an existing named workspace. Numbers are not workspace indices here; configure a name in the advanced config first." => "请输入已有的工作区名称。这里的数字不代表工作区编号，请先在配置中指定名称。",
            "Unsaved changes." => "有未保存的更改。",
            "PaneReel Settings (unsaved changes)" => "PaneReel 设置（有未保存的更改）",
            "PaneReel Settings" => "PaneReel 设置",
            "PaneReel Settings could not open." => "无法打开 PaneReel 设置。",
            "Contacting PaneReel… Your drafts are kept." => "正在连接 PaneReel，草稿已保留。",
            "Add the unfinished shortcut or rule first, or choose Revert to discard drafts. Your other edits are kept." => "请先添加未完成的快捷键或规则，或选择“还原”放弃草稿。其他修改已保留。",
            "Startup changes are disabled in an isolated UI test." => "独立界面测试中无法修改启动项。",
            "Fix the configuration errors first." => "请先修复配置错误。",
            "Saved. PaneReel will use these settings the next time it starts." => "已保存，PaneReel 下次启动时生效。",
            "Reloaded the saved configuration. Unsaved changes were discarded." => "已重新加载配置，未保存的更改已放弃。",
            "The config file changed outside Settings. Revert loads it; until then your unsaved changes are kept." => "配置文件已在外部修改。选择“还原”可加载新配置，在此之前保留当前草稿。",
            "Updated from the config file." => "已从配置文件更新。",
            "Choose Update rule, or Revert, before selecting another rule." => "请先更新规则或还原更改，再选择其他规则。",
            "No config folder" => "找不到配置文件夹",
            "Local AppData is unavailable" => "本地应用数据目录不可用",
            "These keys already have an unsaved change. Tick Replace to change it again." => "此组合键已有未保存的修改。勾选“替换”后可以再次修改。",
            "Shortcut added. Save changes applies it with your other edits." => "已添加快捷键，保存后生效。",
            "Rule added. Save changes applies it with your other edits." => "已添加规则，保存后生效。",
            "Choose Update rule, or Revert, before starting a new rule." => "请先更新规则或还原更改，再新建规则。",
            "Start the matching PaneReel manager and refresh to preview observed windows." => "请启动对应版本的 PaneReel 并刷新，再预览匹配窗口。",
            "Enter an executable name first." => "请先输入可执行文件名。",
            "External applications are disabled in a UI test." => "界面测试中无法打开外部应用。",
            "Untitled window" => "无标题窗口",
            "Settings is handling another message" => "设置正在处理其他消息",
            "Save your changes before closing?\n\nUnfinished shortcut or rule forms are saved only after you add them. Choose Cancel to add them, or No to discard all changes." => "关闭前保存更改吗？\n\n尚未添加的快捷键或规则不会保存。选择“取消”返回添加，或选择“否”放弃所有更改。",
            "Save your changes before closing?" => "关闭前保存更改吗？",
            "The running instance did not provide a valid process identity." => "运行中的管理器未提供有效的进程信息。",
            "The running PaneReel process changed. Refresh before trying again." => "PaneReel 进程已更换，请刷新后重试。",
            "The manager returned an empty or oversized reply." => "管理器返回空数据或数据过大。",
            "The manager returned an invalid reply" => "管理器返回了无效数据",
            "The manager rejected this request. It may be an older build." => "管理器拒绝了请求，可能是版本过旧。",
            "The manager's process identity does not match its IPC pipe." => "管理器进程与通信管道不匹配。",
            "PaneReel is stopped. Settings can be changed before starting it." => "PaneReel 已停止，启动前也可以修改设置。",
            "App folder is unavailable" => "找不到程序目录",
            "The PaneReel startup command contains an embedded NUL; it has been left unchanged." => "启动命令含有空字符，已保留原命令。",
            "The PaneReel startup command could not be parsed; it has been left unchanged." => "启动命令无法解析，已保留原命令。",
            "The PaneReel startup command is not valid Unicode; it has been left unchanged" => "启动命令的 Unicode 编码无效，已保留原命令。",
            "The existing PaneReel startup entry points elsewhere. It has been left unchanged. Repair the installation before changing startup." => "现有启动项指向其他位置，已保留原设置。请修复安装后重试。",
            "PaneReel.exe is missing beside Settings. Repair the installation." => "设置程序旁缺少 panereel.exe，请修复安装。",
            "PaneReel was not started because the selected configuration is invalid or changed while loading" => "配置无效或在加载时发生变化，未启动 PaneReel",
            "Stop was requested, but PaneReel has not exited yet. Refresh to check it." => "已请求停止，PaneReel 尚未退出。请刷新查看。",
            "Could not observe process exit" => "无法确认进程是否退出",
            "PaneReel stopped. Your application windows remain open." => "PaneReel 已停止，应用窗口保持打开。",
            "Saved and reloaded successfully." => "已保存并重新加载。",
            "Saved on disk; reload has not been confirmed. Refresh or inspect the log." => "已保存，尚未确认重新加载。请刷新或查看日志。",
            "Focus" => "聚焦",
            "Move" => "移动",
            "Size" => "尺寸",
            "Window" => "窗口",
            "Launch and capture" => "启动与截图",
            "More" => "更多",
            "Focus left / right" => "向左 / 向右聚焦",
            "Focus left" => "向左聚焦",
            "Focus right" => "向右聚焦",
            "Focus up / down" => "向上 / 向下聚焦",
            "Focus up" => "向上聚焦",
            "Focus down" => "向下聚焦",
            "First / last column" => "第一列 / 最后一列",
            "First column" => "第一列",
            "Last column" => "最后一列",
            "Previous window" => "上一个窗口",
            "Scroll left / right" => "向左 / 向右滚动",
            "Scroll left" => "向左滚动",
            "Scroll right" => "向右滚动",
            "Focus display left / right" => "聚焦左屏 / 右屏",
            "Focus display left" => "聚焦左屏",
            "Focus display right" => "聚焦右屏",
            "Switch floating / tiled focus" => "切换浮动和平铺焦点",
            "Go to workspace" => "切换到工作区",
            "Workspace up / down" => "上一个 / 下一个工作区",
            "Workspace up" => "切换到上方工作区",
            "Workspace down" => "切换到下方工作区",
            "Last used workspace" => "上次使用的工作区",
            "Send window to workspace" => "发送窗口到工作区",
            "Column to workspace up / down" => "将列移到上方 / 下方工作区",
            "Column to workspace up" => "将列移到上方工作区",
            "Column to workspace down" => "将列移到下方工作区",
            "Window to workspace up / down" => "将窗口移到上方 / 下方工作区",
            "Window to workspace up" => "将窗口移到上方工作区",
            "Window to workspace down" => "将窗口移到下方工作区",
            "Reorder workspace up / down" => "上移 / 下移工作区",
            "Reorder workspace up" => "上移工作区",
            "Reorder workspace down" => "下移工作区",
            "Overview" => "总览",
            "Open the overview selection" => "打开总览选中项",
            "Move column left / right" => "左移 / 右移列",
            "Move column left" => "左移列",
            "Move column right" => "右移列",
            "Move window up / down" => "上移 / 下移窗口",
            "Move window up" => "上移窗口",
            "Move window down" => "下移窗口",
            "Column to start / end" => "移至首列 / 末列",
            "Column to start" => "移至首列",
            "Column to end" => "移至末列",
            "Pull window in / push out" => "并入 / 拆出窗口",
            "Pull next window into column" => "将下个窗口并入本列",
            "Push window out of column" => "从列中拆出窗口",
            "Window into column left / right" => "并入左列 / 右列",
            "Window into column left" => "并入左列",
            "Window into column right" => "并入右列",
            "Swap window left / right" => "向左 / 向右交换窗口",
            "Swap window left" => "向左交换窗口",
            "Swap window right" => "向右交换窗口",
            "Center column" => "居中当前列",
            "Previous floating window" => "上一个浮动窗口",
            "Activate selected window" => "激活选中窗口",
            "Pin column left" => "固定到左侧",
            "Pin column right" => "固定到右侧",
            "Show or hide scratchpad" => "显示或隐藏暂存区",
            "Add to or remove from scratchpad" => "加入或移出暂存区",
            "Join column on the left" => "加入左列",
            "Join column on the right" => "加入右列",
            "Detach selected window" => "拆出选中窗口",
            "Center visible columns" => "居中可见列",
            "Column to display left / right" => "将列移到左屏 / 右屏",
            "Column to display left" => "将列移到左屏",
            "Column to display right" => "将列移到右屏",
            "Window to display left / right" => "将窗口移到左屏 / 右屏",
            "Window to display left" => "将窗口移到左屏",
            "Window to display right" => "将窗口移到右屏",
            "Resize with arrow keys" => "用方向键调整大小",
            "Cycle column widths" => "循环切换列宽",
            "Narrower / wider" => "缩窄 / 加宽",
            "Narrower" => "缩窄",
            "Wider" => "加宽",
            "Shorter / taller" => "降低 / 增高",
            "Shorter" => "降低",
            "Taller" => "增高",
            "Fill the free width" => "填满可用宽度",
            "Full-width column" => "全宽列",
            "Maximize window" => "最大化窗口",
            "Fullscreen" => "全屏",
            "Cycle window heights" => "循环切换窗口高度",
            "Reset window height" => "重置窗口高度",
            "Close window" => "关闭窗口",
            "Float or tile" => "切换浮动与平铺",
            "Tabbed column" => "标签列",
            "Previous / next tab" => "上一个 / 下一个标签页",
            "Previous tab" => "上一个标签页",
            "Next tab" => "下一个标签页",
            "Always on top" => "置顶",
            "Show on every workspace" => "在所有工作区显示",
            "Minimize" => "最小化",
            "Rule opacity on / off" => "切换规则透明度",
            "Cycle window backdrop" => "切换窗口背景",
            "Screenshot" => "截图",
            "Window screenshot" => "窗口截图",
            "Show shortcut guide" => "显示快捷键提示",
            "Open Settings" => "打开设置",
            "Pause PaneReel shortcuts" => "暂停 PaneReel 快捷键",
            "Reload config" => "重新加载配置",
            "Quit PaneReel" => "退出 PaneReel",
            "Scroll the view" => "滚动视图",
            "3 fingers" => "三指",
            "4 fingers" => "四指",
            "Drag the view" => "拖动视图",
            "Middle drag" => "中键拖动",
            "Overview (hot corner)" => "总览（触发角）",
            "Mouse and touchpad" => "鼠标与触控板",
            _ => value,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_uses_windows_display_language_with_english_fallback() {
        for id in [0x0804, 0x0404, 0x0c04, 0x1004, 0x1404] {
            assert_eq!(Preference::System.resolve(id), Locale::Chinese);
            assert_eq!(Preference::English.resolve(id), Locale::English);
        }
        for id in [0, 0x0409, 0x0411, 0x0407] {
            assert_eq!(Preference::System.resolve(id), Locale::English);
            assert_eq!(Preference::Chinese.resolve(id), Locale::Chinese);
        }
        assert_eq!(Preference::from_index(99), Preference::System);
    }

    #[test]
    fn translated_validation_preserves_numbers_and_raw_diagnostics() {
        let message = "Column width: Enter a whole number between 80 and 16384.";
        assert_eq!(
            Locale::Chinese.status(message),
            "列宽：请输入 80 到 16384 之间的整数。"
        );
        assert_eq!(Locale::English.status(message), message);
        assert_eq!(
            Locale::Chinese.status("Saved on disk, but reload failed: config.kdl:35"),
            "已保存，但重新加载失败：config.kdl:35"
        );
    }

    #[test]
    fn chinese_covers_all_settings_fields_and_descriptions() {
        for field in crate::settings::fields::FIELDS {
            for text in [field.label, field.hint] {
                assert_ne!(Locale::Chinese.text(text), text);
                assert_eq!(Locale::English.text(text), text);
            }
        }
        assert_eq!(
            Locale::Chinese.action("Go to workspace 3"),
            "切换到工作区 3"
        );
        assert_eq!(Locale::Chinese.action("Column width 50%"), "列宽 50%");
    }
}
