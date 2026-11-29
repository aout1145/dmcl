//! 命令行前端。
//!
//! 参数解析 / `--help` 交给 [`clap`] derive；任务警告的「是否继续？」确认用
//! [`dialoguer`]。
//!
//! 前端的职责只有三件：把配置翻译成各 crate 的 `*Options`、打印事件流、显示结果
//! —— 业务逻辑都在 `dmcl-*` 里。命令定义、本地化与分发留在本模块；
//! 各命令的实现按文件拆在 `commands` 子模块下。

mod commands;
mod progress;

use std::path::Path;

use anyhow::{anyhow, Context, Result};
use clap::error::{ContextKind, ErrorKind};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};

use crate::config::{Config, ConfigError};

use commands::account::login::LoginType;

/// 非官方 Minecraft 启动器。
#[derive(Parser, Debug)]
#[command(
    name = "dacite",
    version = env!("CARGO_PKG_VERSION"),
    long_about = None,
    disable_help_subcommand = true
)]
pub struct Cli {
    /// 本次运行使用的 Minecraft 根目录（`minecraft_roots` 里的名字）
    #[arg(long, global = true, value_name = "name")]
    pub minecraft_root: Option<String>,

    #[command(subcommand)]
    pub command: Option<Commands>,
}

// ---------------------------------------------------------------------------
// 全中文的帮助输出
// ---------------------------------------------------------------------------
//
// `clap` 自动生成的小节标题（`Usage:` / `Arguments:` / `Options:`）和
// `--help` / `--version` 的说明都是英文的，只能在构建命令树时逐层替换。
// 参数定义仍然只有一份 —— 就是 [`Cli`] 与 [`Commands`] 上的那些属性。

/// 有位置参数的命令（`install`、`list forge` …）。
const HELP_TEMPLATE_WITH_POSITIONALS: &str =
    "{about-with-newline}\n用法：{usage}\n\n位置参数：\n{positionals}\n\n选项：\n{options}{after-help}";

/// 没有位置参数的命令（`list`、`account` …）—— 不打出空的小节。
const HELP_TEMPLATE_WITHOUT_POSITIONALS: &str =
    "{about-with-newline}\n用法：{usage}\n\n选项：\n{options}{after-help}";

/// 带子命令的命令（根命令）—— 额外列出子命令。
const HELP_TEMPLATE_WITH_SUBCOMMANDS: &str =
    "{about-with-newline}\n用法：{usage}\n\n选项：\n{options}\n\n命令：\n{subcommands}{after-help}";

impl Cli {
    /// 解析命令行，并让帮助文本与常见错误提示保持全中文。
    ///
    /// 与 `Cli::parse()` 的区别只有两处：先把命令树里的英文小节标题与
    /// `--help` / `--version` 说明替换掉，再把 clap 的英文报错翻成中文。
    pub fn parse_localized() -> Self {
        let command = localized_command();
        match command.try_get_matches() {
            Ok(matches) => Self::from_arg_matches(&matches).unwrap_or_else(|err| err.exit()),
            Err(err) => match err.kind() {
                // `--help` / `--version` 走的是"错误"通道，照常打印并退出
                ErrorKind::DisplayHelp | ErrorKind::DisplayVersion => err.exit(),
                _ => {
                    match translate_error(&err) {
                        Some(message) => eprintln!("错误：{message}"),
                        // 认不出来的错误就照原样打印，免得把信息丢掉
                        None => eprint!("{err}"),
                    }
                    eprintln!("提示：用 dacite --help 查看用法");
                    std::process::exit(2);
                }
            },
        }
    }
}

/// 把 clap 的英文报错翻成中文。
///
/// 只处理最常见的几种（少参数、参数不认识、命令不认识、取值不合法），
/// 其余返回 `None`，由调用者退回到 clap 原文。
fn translate_error(err: &clap::Error) -> Option<String> {
    let context = |kind: ContextKind| {
        err.get(kind)
            .map(|value| value.to_string().replace(", ", "、"))
            .unwrap_or_default()
    };
    match err.kind() {
        ErrorKind::MissingRequiredArgument => Some(format!(
            "缺少必填参数：{}",
            context(ContextKind::InvalidArg)
        )),
        ErrorKind::UnknownArgument => Some(format!(
            "不认识的参数：{}",
            context(ContextKind::InvalidArg)
        )),
        ErrorKind::InvalidSubcommand => Some(format!(
            "不认识的命令：{}",
            context(ContextKind::InvalidSubcommand)
        )),
        ErrorKind::InvalidValue => Some(format!(
            "参数取值不合法：{}",
            context(ContextKind::InvalidValue)
        )),
        ErrorKind::MissingSubcommand => Some("缺少子命令".to_string()),
        _ => None,
    }
}

/// 把 clap 自动生成的英文说明换成中文（递归处理子命令）。
fn localized_command() -> clap::Command {
    fn localize(mut command: clap::Command) -> clap::Command {
        // `--help` / `--version` 是 clap 在 build 阶段补进命令树的，先 build 一次才能改到它们
        command.build();
        let has_subcommands = command.get_subcommands().next().is_some();
        let has_positionals = command.get_positionals().next().is_some();
        let template = if has_subcommands {
            HELP_TEMPLATE_WITH_SUBCOMMANDS
        } else if has_positionals {
            HELP_TEMPLATE_WITH_POSITIONALS
        } else {
            HELP_TEMPLATE_WITHOUT_POSITIONALS
        };
        let mut command = command.help_template(template);
        // `mut_arg` 遇到不存在的参数会 panic，所以先问一句在不在
        if command.get_arguments().any(|arg| arg.get_id() == "help") {
            command = command.mut_arg("help", |arg| {
                arg.help("打印帮助信息").long_help("打印帮助信息")
            });
        }
        if command.get_arguments().any(|arg| arg.get_id() == "version") {
            command = command.mut_arg("version", |arg| arg.help("打印版本信息"));
        }

        // 递归处理子命令
        let names: Vec<String> = command
            .get_subcommands()
            .map(|sub| sub.get_name().to_string())
            .collect();
        for name in names {
            command = command.mut_subcommand(name, localize);
        }
        command
    }

    localize(Cli::command())
}

/// 打印中文帮助；无 GUI 且无子命令时用。
pub fn print_help() -> Result<()> {
    localized_command()
        .print_help()
        .context("无法打印帮助信息")?;
    println!();
    Ok(())
}

/// 全部子命令。
#[derive(Subcommand, Debug)]
pub enum Commands {
    /// 启动游戏
    Launch {
        /// 本地版本名
        #[arg(value_name = "version-name")]
        vername: String,
        /// 本次启动使用的账户 id；省略时用配置里的默认账户
        #[arg(long, value_name = "id")]
        account: Option<String>,
    },

    /// 安装游戏
    Install {
        /// Minecraft 版本号
        #[arg(value_name = "mc-version-id")]
        version_id: String,
        /// 本地版本名；省略时自动取名
        #[arg(long, value_name = "name")]
        name: Option<String>,
        /// 安装 Forge，省略版本时用最新版
        #[arg(
            long,
            value_name = "version",
            value_parser = clap::builder::NonEmptyStringValueParser::new()
        )]
        forge: Option<Option<String>>,
        /// 安装 NeoForge，省略版本时用最新版
        #[arg(
            long,
            value_name = "version",
            value_parser = clap::builder::NonEmptyStringValueParser::new()
        )]
        neoforge: Option<Option<String>>,
        /// 安装 Fabric，省略版本时用最新版
        #[arg(
            long,
            value_name = "version",
            value_parser = clap::builder::NonEmptyStringValueParser::new()
        )]
        fabric: Option<Option<String>>,
        /// 安装 OptiFine，省略版本时用最新版
        #[arg(
            long,
            value_name = "version",
            value_parser = clap::builder::NonEmptyStringValueParser::new()
        )]
        optifine: Option<Option<String>>,
    },

    /// 列出已安装的版本，或某一来源的可用版本
    List {
        #[command(subcommand)]
        command: Option<ListCommand>,
    },

    /// 账户
    Account {
        #[command(subcommand)]
        command: AccountCommand,
    },

    /// Java
    Java {
        #[command(subcommand)]
        command: JavaCommand,
    },

    /// 启动图形界面
    Gui {
        /// 前端名称（默认 gtk4）
        #[arg(value_name = "frontend")]
        frontend: Option<String>,
    },
}

/// `list` 的子命令；不写子命令时列出已安装的版本。
#[derive(Subcommand, Debug)]
pub enum ListCommand {
    /// 列出 Minecraft 原版版本
    Vanilla {
        /// 版本类型，逗号分隔
        #[arg(
            long = "type",
            value_name = "type",
            value_delimiter = ',',
            default_value = "release",
            hide_default_value = true
        )]
        r#type: Vec<String>,
    },

    /// 列出 Forge 版本
    Forge {
        /// Minecraft 版本号
        #[arg(value_name = "mc-version-id")]
        verid: String,
    },

    /// 列出 NeoForge 版本
    #[command(name = "neoforge")]
    NeoForge {
        /// Minecraft 版本号
        #[arg(value_name = "mc-version-id")]
        verid: String,
    },

    /// 列出 Fabric 版本
    Fabric {
        /// Minecraft 版本号
        #[arg(value_name = "mc-version-id")]
        verid: String,
    },

    /// 列出 OptiFine 版本
    #[command(name = "optifine")]
    OptiFine {
        /// Minecraft 版本号
        #[arg(value_name = "mc-version-id")]
        verid: String,
    },
}

/// `account` 的子命令。
#[derive(Subcommand, Debug)]
pub enum AccountCommand {
    /// 列出账户
    List,

    /// 登录账户
    Login {
        /// 账户类型：microsoft（微软，默认）或 offline（离线账户）
        #[arg(
            long = "type",
            value_name = "type",
            value_enum,
            default_value = "microsoft",
            hide_default_value = true,
            hide_possible_values = true
        )]
        r#type: LoginType,
        /// 离线账户的玩家名
        #[arg(long, value_name = "username")]
        username: Option<String>,
    },

    /// 删除账户，微软账户同时清理系统钥匙串凭据
    Logout {
        /// 账户 id
        #[arg(value_name = "id")]
        id: String,
    },

    /// 设为默认账户
    SetDefault {
        /// 账户 id
        #[arg(value_name = "id")]
        id: String,
    },
}

/// `java` 的子命令。
#[derive(Subcommand, Debug)]
pub enum JavaCommand {
    /// 搜索本机 java（常见安装目录与 JAVA_HOME）并写入配置
    Search,
}

/// 执行一个命令。
///
/// 配置加载有问题时（`error` 非空），CLI 把每条问题作为错误打到 stderr 并结束，
/// 不继续执行命令。
pub async fn dispatch(
    command: Commands,
    config: &mut Config,
    error: Option<ConfigError>,
    root_path: &Path,
) -> Result<()> {
    if let Some(error) = error {
        for warning in &error.warnings {
            eprintln!("错误：{warning}");
        }
        return Err(error.into());
    }

    match command {
        // GUI 必须在主线程启动（见 `main.rs`），不该走这条 tokio 路径。
        Commands::Gui { .. } => Err(anyhow!("gui 前端必须在主线程启动")),

        Commands::Launch { vername, account } => {
            commands::launch::run(&vername, account.as_deref(), config, root_path).await
        }

        Commands::Install {
            version_id,
            name,
            forge,
            neoforge,
            fabric,
            optifine,
        } => {
            let args = commands::install::InstallArgs {
                version_id,
                name,
                forge,
                neoforge,
                fabric,
                optifine,
            };
            commands::install::run(args, config, root_path).await
        }

        Commands::List { command } => match command {
            None => commands::list::installed::run(root_path).await,
            Some(ListCommand::Vanilla { r#type }) => {
                commands::list::vanilla::run(config, &r#type).await
            }
            Some(ListCommand::Forge { verid }) => commands::list::forge::run(config, &verid).await,
            Some(ListCommand::NeoForge { verid }) => {
                commands::list::neoforge::run(config, &verid).await
            }
            Some(ListCommand::Fabric { verid }) => {
                commands::list::fabric::run(config, &verid).await
            }
            Some(ListCommand::OptiFine { verid }) => {
                commands::list::optifine::run(config, &verid).await
            }
        },

        Commands::Account { command } => match command {
            AccountCommand::List => commands::account::list::run(config),
            AccountCommand::Login { r#type, username } => {
                commands::account::login::run(r#type, username.as_deref(), config).await
            }
            AccountCommand::Logout { id } => commands::account::logout::run(&id, config).await,
            AccountCommand::SetDefault { id } => {
                commands::account::set_default::run(&id, config).await
            }
        },

        Commands::Java { command } => match command {
            JavaCommand::Search => commands::java::search::run(config).await,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commands_are_grouped() {
        use clap::CommandFactory;
        let root = Cli::command();
        let names: Vec<&str> = root.get_subcommands().map(|c| c.get_name()).collect();
        assert_eq!(
            names,
            ["launch", "install", "list", "account", "java", "gui"]
        );

        let subcommands = |name: &str| -> Vec<String> {
            root.find_subcommand(name)
                .unwrap()
                .get_subcommands()
                .map(|command| command.get_name().to_string())
                .collect()
        };
        assert_eq!(
            subcommands("list"),
            ["vanilla", "forge", "neoforge", "fabric", "optifine"]
        );
        assert_eq!(
            subcommands("account"),
            ["list", "login", "logout", "set-default"]
        );
        assert_eq!(subcommands("java"), ["search"]);

        // 旧的平铺命令不该再出现
        for removed in [
            "list-mc",
            "list-forge",
            "list-neoforge",
            "list-fabric",
            "list-optifine",
            "login",
            "search-java",
            "install-forge",
            "prompt",
            "config",
            "version",
            "help",
        ] {
            assert!(
                !names.contains(&removed),
                "不该还有命令 {removed}: {names:?}"
            );
        }
    }

    #[test]
    fn list_without_a_subcommand_lists_installed_versions() {
        let cli = Cli::try_parse_from(["dacite", "list"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Commands::List { command: None })
        ));
    }

    #[test]
    fn list_vanilla_defaults_to_release() {
        let cli = Cli::try_parse_from(["dacite", "list", "vanilla"]).unwrap();
        match cli.command {
            Some(Commands::List {
                command: Some(ListCommand::Vanilla { r#type }),
            }) => assert_eq!(r#type, vec!["release"]),
            other => panic!("解析结果不对: {other:?}"),
        }
    }

    #[test]
    fn account_login_defaults_to_microsoft() {
        let cli = Cli::try_parse_from(["dacite", "account", "login"]).unwrap();
        match cli.command {
            Some(Commands::Account {
                command: AccountCommand::Login { r#type, username },
            }) => {
                assert_eq!(r#type, LoginType::Microsoft);
                assert!(username.is_none());
            }
            other => panic!("解析结果不对: {other:?}"),
        }
    }

    #[test]
    fn offline_login_takes_a_username() {
        let cli = Cli::try_parse_from([
            "dacite",
            "account",
            "login",
            "--type=offline",
            "--username",
            "Steve",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Account {
                command: AccountCommand::Login { r#type, username },
            }) => {
                assert_eq!(r#type, LoginType::Offline);
                assert_eq!(username.as_deref(), Some("Steve"));
            }
            other => panic!("解析结果不对: {other:?}"),
        }
    }

    #[test]
    fn account_login_rejects_an_unknown_type() {
        let err = Cli::try_parse_from(["dacite", "account", "login", "--type=online"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidValue);
    }

    #[test]
    fn account_logout_and_default_take_an_id() {
        let cli = Cli::try_parse_from(["dacite", "account", "logout", "steve"]).unwrap();
        match cli.command {
            Some(Commands::Account {
                command: AccountCommand::Logout { id },
            }) => assert_eq!(id, "steve"),
            other => panic!("解析结果不对: {other:?}"),
        }

        let cli = Cli::try_parse_from(["dacite", "account", "set-default", "steve"]).unwrap();
        match cli.command {
            Some(Commands::Account {
                command: AccountCommand::SetDefault { id },
            }) => assert_eq!(id, "steve"),
            other => panic!("解析结果不对: {other:?}"),
        }

        let err = Cli::try_parse_from(["dacite", "account", "logout"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn install_name_is_optional() {
        let cli = Cli::try_parse_from(["dacite", "install", "1.20.1"]).unwrap();
        match cli.command {
            Some(Commands::Install { name, .. }) => assert!(name.is_none()),
            other => panic!("解析结果不对: {other:?}"),
        }

        let cli =
            Cli::try_parse_from(["dacite", "install", "1.20.1", "--name", "my-name"]).unwrap();
        match cli.command {
            Some(Commands::Install { name, .. }) => {
                assert_eq!(name.as_deref(), Some("my-name"));
            }
            other => panic!("解析结果不对: {other:?}"),
        }
    }

    /// 版本名改成 `--name` 后，第二个位置参数必须报错，不能再被当成版本名。
    #[test]
    fn install_rejects_a_second_positional() {
        let err = Cli::try_parse_from(["dacite", "install", "1.20.1", "my-name"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnknownArgument);
    }

    #[test]
    fn install_loaders_take_optional_versions() {
        let cli = Cli::try_parse_from([
            "dacite",
            "install",
            "1.20.1",
            "--name",
            "1.20.1-forge",
            "--forge=47.2.0",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Install {
                name,
                forge,
                neoforge,
                ..
            }) => {
                assert_eq!(name.as_deref(), Some("1.20.1-forge"));
                assert_eq!(forge, Some(Some("47.2.0".to_string())));
                assert!(neoforge.is_none());
            }
            other => panic!("解析结果不对: {other:?}"),
        }
    }

    #[test]
    fn install_loader_accepts_a_space_separated_version() {
        let cli =
            Cli::try_parse_from(["dacite", "install", "1.20.1", "--forge", "47.3.0"]).unwrap();
        match cli.command {
            Some(Commands::Install { forge, .. }) => {
                assert_eq!(forge, Some(Some("47.3.0".to_string())));
            }
            other => panic!("解析结果不对: {other:?}"),
        }
    }

    /// `--forge` 后面的词会被当成 Forge 版本，不能悄悄退化成原版安装。
    #[test]
    fn install_loader_before_the_version_reports_a_missing_version() {
        let err = Cli::try_parse_from(["dacite", "install", "--forge", "1.20.1"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn install_loader_without_value_means_latest() {
        let cli = Cli::try_parse_from([
            "dacite",
            "install",
            "1.19",
            "--forge",
            "--optifine",
            "--fabric=0.15.0",
        ])
        .unwrap();
        match cli.command {
            Some(Commands::Install {
                forge,
                neoforge,
                fabric,
                optifine,
                ..
            }) => {
                assert_eq!(forge, Some(None));
                assert_eq!(optifine, Some(None));
                assert_eq!(fabric, Some(Some("0.15.0".to_string())));
                assert!(neoforge.is_none());
            }
            other => panic!("解析结果不对: {other:?}"),
        }
    }

    #[test]
    fn install_loaders_reject_an_empty_version() {
        let err = Cli::try_parse_from(["dacite", "install", "1.20.1", "--forge="]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidValue);
    }

    #[test]
    fn java_search_takes_no_arguments() {
        let cli = Cli::try_parse_from(["dacite", "java", "search"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Commands::Java {
                command: JavaCommand::Search
            })
        ));

        let err = Cli::try_parse_from(["dacite", "java", "search", "extra"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnknownArgument);
    }

    #[test]
    fn minecraft_root_is_a_global_option() {
        let before =
            Cli::try_parse_from(["dacite", "--minecraft-root", "test", "launch", "1.20.1"])
                .unwrap();
        assert_eq!(before.minecraft_root.as_deref(), Some("test"));
        assert!(matches!(
            before.command,
            Some(Commands::Launch { vername, .. }) if vername == "1.20.1"
        ));

        let after =
            Cli::try_parse_from(["dacite", "launch", "1.20.1", "--minecraft-root=test"]).unwrap();
        assert_eq!(after.minecraft_root.as_deref(), Some("test"));
        assert!(matches!(
            after.command,
            Some(Commands::Launch { vername, .. }) if vername == "1.20.1"
        ));
    }

    #[test]
    fn launch_account_override_is_optional_and_not_positional() {
        let cli = Cli::try_parse_from(["dacite", "launch", "1.20.1"]).unwrap();
        assert!(matches!(
            cli.command,
            Some(Commands::Launch { account: None, .. })
        ));

        let cli = Cli::try_parse_from(["dacite", "launch", "1.20.1", "--account=steve"]).unwrap();
        match cli.command {
            Some(Commands::Launch { vername, account }) => {
                assert_eq!(vername, "1.20.1");
                assert_eq!(account.as_deref(), Some("steve"));
            }
            other => panic!("解析结果不对: {other:?}"),
        }
    }

    /// 帮助文本里不该再出现 clap 的英文小节标题。
    #[test]
    fn help_output_is_chinese() {
        let root = localized_command();

        let root_help = root.clone().render_long_help().to_string();
        for english in ["Usage:", "Options:", "Commands:", "Print help"] {
            assert!(
                !root_help.contains(english),
                "根帮助里残留 {english}:\n{root_help}"
            );
        }
        assert!(root_help.contains("用法："));
        assert!(root_help.contains("打印帮助信息"));

        let install_help = root
            .find_subcommand("install")
            .unwrap()
            .clone()
            .render_long_help()
            .to_string();
        for english in ["Usage:", "Arguments:", "Options:", "Print help"] {
            assert!(
                !install_help.contains(english),
                "install 帮助里残留 {english}:\n{install_help}"
            );
        }
        assert!(install_help.contains("位置参数："));
        assert!(install_help.contains("Minecraft 版本号"));
        assert!(install_help.contains("--name"));

        // 根命令要列出子命令
        assert!(root_help.contains("命令："));
        for expected in ["list", "account", "java"] {
            assert!(
                root_help.contains(expected),
                "帮助里缺少 {expected}:\n{root_help}"
            );
        }

        // 分组后的 list 也要列出自己的子命令
        let list_help = root
            .find_subcommand("list")
            .unwrap()
            .clone()
            .render_long_help()
            .to_string();
        assert!(list_help.contains("命令："));
        for expected in ["vanilla", "forge", "neoforge", "fabric", "optifine"] {
            assert!(
                list_help.contains(expected),
                "list 帮助里缺少 {expected}:\n{list_help}"
            );
        }

        // 分组后的 account 也要列出自己的子命令与登录选项
        let account_help = root
            .find_subcommand("account")
            .unwrap()
            .clone()
            .render_long_help()
            .to_string();
        assert!(account_help.contains("命令："));
        for expected in ["list", "login", "logout", "set-default"] {
            assert!(
                account_help.contains(expected),
                "account 帮助里缺少 {expected}:\n{account_help}"
            );
        }
        let login_help = root
            .find_subcommand("account")
            .unwrap()
            .find_subcommand("login")
            .unwrap()
            .clone()
            .render_long_help()
            .to_string();
        assert!(login_help.contains("--type"));
        assert!(login_help.contains("--username"));
        assert!(login_help.contains("microsoft"));
        assert!(login_help.contains("offline"));
        for english in ["Usage:", "Options:", "Possible values:", "Print help"] {
            assert!(
                !login_help.contains(english),
                "account login 帮助里残留 {english}:\n{login_help}"
            );
        }

        for removed in ["prompt", "config"] {
            assert!(
                !root_help.contains(removed),
                "帮助里残留 {removed}:\n{root_help}"
            );
        }
        assert!(root.find_subcommand("version").is_none());
        assert!(root.find_subcommand("help").is_none());
    }

    /// clap 的报错也要是中文。
    #[test]
    fn clap_errors_are_translated() {
        let command = localized_command();

        let err = command
            .clone()
            .try_get_matches_from(["dacite", "list", "forge"])
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);
        let message = translate_error(&err).expect("应当翻译成中文");
        assert!(message.contains("缺少必填参数"), "{message}");
        assert!(message.contains("mc-version-id"), "{message}");

        let err = command
            .clone()
            .try_get_matches_from(["dacite", "--nope"])
            .unwrap_err();
        assert!(translate_error(&err).unwrap().contains("不认识的参数"));

        let err = command
            .clone()
            .try_get_matches_from(["dacite", "bogus"])
            .unwrap_err();
        assert!(translate_error(&err).unwrap().contains("不认识的命令"));

        // `--help` 走的是"错误"通道，但绝不能被当成报错翻译
        let err = command
            .try_get_matches_from(["dacite", "--help"])
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::DisplayHelp);
        assert!(translate_error(&err).is_none());
    }
}
