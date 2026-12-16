use crate::platform;
use std::io;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PaneBuiltinAction {
    OpenNotes,
    NewDesktopNote,
    OpenClipboard,
    OpenLauncher,
    OpenSettings,
    DesktopCardsOverview,
    CardDesktop,
    CaptureScreenshot,
    ScreenshotHistory,
    OpenDictionary,
}

#[derive(Clone, Debug)]
pub enum CommandTarget {
    Shell {
        file: &'static str,
        args: Option<&'static str>,
        admin: bool,
    },
    LockWorkstation,
    SignOut,
    Hibernate,
    EmptyRecycleBin,
    Pane(PaneBuiltinAction),
}

#[derive(Clone, Debug)]
pub struct SystemCommand {
    pub id: &'static str,
    pub name: &'static str,
    pub keywords: &'static [&'static str],
    pub detail: &'static str,
    pub target: CommandTarget,
}

impl SystemCommand {
    pub fn display_name(&self) -> &str {
        let (en, zh) = self
            .name
            .split_once(" / ")
            .unwrap_or((self.name, self.name));
        crate::i18n::tr(zh, en)
    }

    pub fn display_detail(&self) -> &str {
        match self.detail {
            "System command" => crate::i18n::tr("系统命令", "System command"),
            "System tool" => crate::i18n::tr("系统工具", "System tool"),
            "Control Panel" => crate::i18n::tr("控制面板", "Control Panel"),
            "System Properties" => crate::i18n::tr("系统属性", "System Properties"),
            "Windows Settings" => crate::i18n::tr("Windows 设置", "Windows Settings"),
            "spark233 Notes" => crate::i18n::tr("spark233 便签", "spark233 Notes"),
            "spark233 Clipboard" => crate::i18n::tr("spark233 剪贴板", "spark233 Clipboard"),
            "spark233 Desktop Cards" => {
                crate::i18n::tr("spark233 桌面卡片", "spark233 Desktop Cards")
            }
            "spark233 Card Desktop" => {
                crate::i18n::tr("spark233 卡片工作台", "spark233 Card Desktop")
            }
            "spark233 Screenshots" => crate::i18n::tr("spark233 截图", "spark233 Screenshots"),
            "spark233 Dictionary" => crate::i18n::tr("spark233 词典", "spark233 Dictionary"),
            "spark233 Host" => crate::i18n::tr("spark233 设置中心", "spark233 Host"),
            _ => self.detail,
        }
    }
}

pub const SYSTEM_COMMANDS: &[SystemCommand] = &[
    SystemCommand {
        id: "sys:lock",
        name: "Lock Screen / 锁定屏幕",
        keywords: &["lock", "suoping", "sp", "锁屏", "锁定"],
        detail: "System command",
        target: CommandTarget::LockWorkstation,
    },
    SystemCommand {
        id: "sys:logoff",
        name: "Sign out / 注销",
        keywords: &["logoff", "log off", "sign out", "zx", "注销", "登出"],
        detail: "System command",
        target: CommandTarget::SignOut,
    },
    SystemCommand {
        id: "sys:hibernate",
        name: "Hibernate / 休眠",
        keywords: &["hibernate", "xiumian", "xm", "休眠"],
        detail: "System command",
        target: CommandTarget::Hibernate,
    },
    SystemCommand {
        id: "sys:taskmgr",
        name: "Task Manager / 任务管理器",
        keywords: &["taskmgr", "task manager", "rwglq", "任务管理器"],
        detail: "System tool",
        target: CommandTarget::Shell {
            file: "taskmgr.exe",
            args: None,
            admin: false,
        },
    },
    SystemCommand {
        id: "sys:devmgmt",
        name: "Device Manager / 设备管理器",
        keywords: &["devmgmt", "device manager", "sbglq", "设备管理器"],
        detail: "Control Panel",
        target: CommandTarget::Shell {
            file: "devmgmt.msc",
            args: None,
            admin: false,
        },
    },
    SystemCommand {
        id: "sys:services",
        name: "Services / 服务管理",
        keywords: &["services", "fw", "服务"],
        detail: "System tool",
        target: CommandTarget::Shell {
            file: "services.msc",
            args: None,
            admin: false,
        },
    },
    SystemCommand {
        id: "sys:control",
        name: "Control Panel / 控制面板",
        keywords: &["control", "kzmb", "控制面板"],
        detail: "Control Panel",
        target: CommandTarget::Shell {
            file: "control.exe",
            args: None,
            admin: false,
        },
    },
    SystemCommand {
        id: "sys:appwiz",
        name: "Programs and Features / 卸载程序",
        keywords: &["appwiz", "uninstall", "programs", "xzcx", "卸载"],
        detail: "Control Panel",
        target: CommandTarget::Shell {
            file: "appwiz.cpl",
            args: None,
            admin: false,
        },
    },
    SystemCommand {
        id: "sys:network",
        name: "Network Connections / 网络连接",
        keywords: &["ncpa", "network", "wllj", "网络连接"],
        detail: "Control Panel",
        target: CommandTarget::Shell {
            file: "ncpa.cpl",
            args: None,
            admin: false,
        },
    },
    SystemCommand {
        id: "sys:sound",
        name: "Sound Settings / 声音设置",
        keywords: &["mmsys", "sound", "audio", "sy", "声音"],
        detail: "Control Panel",
        target: CommandTarget::Shell {
            file: "mmsys.cpl",
            args: None,
            admin: false,
        },
    },
    SystemCommand {
        id: "sys:power",
        name: "Power Options / 电源选项",
        keywords: &["powercfg", "power", "dyxx", "电源"],
        detail: "Control Panel",
        target: CommandTarget::Shell {
            file: "powercfg.cpl",
            args: None,
            admin: false,
        },
    },
    SystemCommand {
        id: "sys:env",
        name: "Environment Variables / 环境变量",
        keywords: &["env", "path", "hjbl", "环境变量"],
        detail: "System Properties",
        target: CommandTarget::Shell {
            file: "rundll32.exe",
            args: Some("sysdm.cpl,EditEnvironmentVariables"),
            admin: false,
        },
    },
    SystemCommand {
        id: "sys:display",
        name: "Display Settings / 显示设置",
        keywords: &["display", "dpi", "monitor", "xssz", "显示设置"],
        detail: "Windows Settings",
        target: CommandTarget::Shell {
            file: "ms-settings:display",
            args: None,
            admin: false,
        },
    },
    SystemCommand {
        id: "sys:update",
        name: "Windows Update / 系统更新",
        keywords: &["windows update", "xtgx", "系统更新"],
        detail: "Windows Settings",
        target: CommandTarget::Shell {
            file: "ms-settings:windowsupdate",
            args: None,
            admin: false,
        },
    },
    SystemCommand {
        id: "sys:regedit",
        name: "Registry Editor / 注册表编辑器",
        keywords: &["regedit", "registry", "zcb", "注册表"],
        detail: "System tool",
        target: CommandTarget::Shell {
            file: "regedit.exe",
            args: None,
            admin: true,
        },
    },
    SystemCommand {
        id: "sys:recycle",
        name: "Empty Recycle Bin / 清空回收站",
        keywords: &["recycle", "trash", "qkhsz", "清空回收站"],
        detail: "System command",
        target: CommandTarget::EmptyRecycleBin,
    },
    SystemCommand {
        id: "pane:new-note",
        name: "New Desktop Note / 新建桌面便签",
        keywords: &["new note", "xjbm", "xjbq", "新建便签", "桌面便签", "note"],
        detail: "spark233 Notes",
        target: CommandTarget::Pane(PaneBuiltinAction::NewDesktopNote),
    },
    SystemCommand {
        id: "pane:notes",
        name: "Notes Manager / 便签管理器",
        keywords: &["notes", "bq", "便签"],
        detail: "spark233 Notes",
        target: CommandTarget::Pane(PaneBuiltinAction::OpenNotes),
    },
    SystemCommand {
        id: "pane:clipboard",
        name: "Clipboard History / 剪贴板历史",
        keywords: &["clipboard", "jtb", "剪贴板"],
        detail: "spark233 Clipboard",
        target: CommandTarget::Pane(PaneBuiltinAction::OpenClipboard),
    },
    SystemCommand {
        id: "pane:cards",
        name: "Desktop Cards Overview / 桌面卡片总览",
        keywords: &["cards", "desktop cards", "kp", "卡片", "卡片总览"],
        detail: "spark233 Desktop Cards",
        target: CommandTarget::Pane(PaneBuiltinAction::DesktopCardsOverview),
    },
    SystemCommand {
        id: "pane:card-desktop",
        name: "Card Desktop / 卡片工作台",
        keywords: &["card desktop", "卡片工作台", "卡片桌面"],
        detail: "spark233 Card Desktop",
        target: CommandTarget::Pane(PaneBuiltinAction::CardDesktop),
    },
    SystemCommand {
        id: "pane:screenshot",
        name: "Capture Screenshot / 截图",
        keywords: &["screenshot", "capture", "jt", "截图"],
        detail: "spark233 Screenshots",
        target: CommandTarget::Pane(PaneBuiltinAction::CaptureScreenshot),
    },
    SystemCommand {
        id: "pane:screenshot-history",
        name: "Screenshot History / 截图历史",
        keywords: &["screenshot history", "jtls", "截图历史"],
        detail: "spark233 Screenshots",
        target: CommandTarget::Pane(PaneBuiltinAction::ScreenshotHistory),
    },
    SystemCommand {
        id: "pane:dictionary",
        name: "Offline Dictionary / 离线词典",
        keywords: &["dict", "dictionary", "cd", "词典", "查词"],
        detail: "spark233 Dictionary",
        target: CommandTarget::Pane(PaneBuiltinAction::OpenDictionary),
    },
    SystemCommand {
        id: "pane:settings",
        name: "spark233 Settings / 设置中心",
        keywords: &["settings", "config", "sz", "设置"],
        detail: "spark233 Host",
        target: CommandTarget::Pane(PaneBuiltinAction::OpenSettings),
    },
];

pub fn match_system_commands(query: &str) -> Vec<&'static SystemCommand> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return Vec::new();
    }
    SYSTEM_COMMANDS
        .iter()
        .filter(|cmd| {
            cmd.name.to_lowercase().contains(&q)
                || cmd.keywords.iter().any(|kw| kw.to_lowercase().contains(&q))
        })
        .filter(|cmd| {
            !matches!(cmd.target, CommandTarget::Hibernate)
                || platform::power::hibernate_available()
        })
        .collect()
}

pub fn execute_system_command(cmd: &SystemCommand) -> io::Result<Option<PaneBuiltinAction>> {
    match cmd.target {
        CommandTarget::Shell { file, args, admin } => {
            platform::host::open_target(file, args, admin)?;
            Ok(None)
        }
        CommandTarget::LockWorkstation => {
            platform::host::open_target("rundll32.exe", Some("user32.dll,LockWorkStation"), false)?;
            Ok(None)
        }
        CommandTarget::SignOut => platform::power::sign_out().map(|()| None),
        CommandTarget::Hibernate => platform::power::hibernate().map(|()| None),
        CommandTarget::EmptyRecycleBin => {
            platform::host::open_target(
                "powershell.exe",
                Some(
                    "-NoProfile -WindowStyle Hidden -Command Clear-RecycleBin -Force -ErrorAction SilentlyContinue",
                ),
                false,
            )?;
            Ok(None)
        }
        CommandTarget::Pane(action) => Ok(Some(action)),
    }
}

pub fn execute_terminal(command: &str) -> io::Result<()> {
    let args = format!("/k {command}");
    platform::host::open_target("cmd.exe", Some(&args), false)
}

pub async fn fetch_web_suggestions(query: &str) -> crate::storage::Result<Vec<String>> {
    let q = query.trim();
    if q.is_empty() {
        return Ok(Vec::new());
    }
    let encoded = super::state::encode_uri_component(q);
    let url = url::Url::parse(&format!("https://api.bing.com/osjson.aspx?query={encoded}"))?;
    let mut response = platform::http::request(
        &url,
        "GET",
        &[("Accept", "application/json")],
        Vec::new(),
        None,
    )
    .await?;
    if response.status >= 400 {
        return Ok(Vec::new());
    }
    let body = response.read_all().await?;
    let parsed: serde_json::Value = serde_json::from_slice(&body)?;
    let list = parsed
        .as_array()
        .and_then(|arr| arr.get(1))
        .and_then(|v| v.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .take(5)
                .collect()
        })
        .unwrap_or_default();
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_english_chinese_and_pinyin_system_commands() {
        assert!(
            match_system_commands("lock")
                .iter()
                .any(|c| c.id == "sys:lock")
        );
        assert!(
            match_system_commands("设备管理器")
                .iter()
                .any(|c| c.id == "sys:devmgmt")
        );
        assert!(
            match_system_commands("xjbq")
                .iter()
                .any(|c| c.id == "pane:new-note")
        );
        assert!(
            match_system_commands("注销")
                .iter()
                .any(|c| matches!(c.target, CommandTarget::SignOut))
        );
        assert_eq!(
            match_system_commands("hibernate")
                .iter()
                .any(|c| matches!(c.target, CommandTarget::Hibernate)),
            platform::power::hibernate_available()
        );
    }
}
