//! 命令行前端。
//!
//! 参数解析 / `--help` 交给 [`clap`] derive；任务警告的「是否继续？」确认用
//! [`dialoguer`]。
//!
//! 前端的职责只有三件：把配置翻译成各 crate 的 `*Options`、打印事件流、显示结果
//! —— 业务逻辑都在 `dmcl-*` 里。命令定义、本地化与分发留在本模块；
//! 各命令的实现按文件拆在 `commands` 子模块下。

mod cancel;
mod commands;
mod progress;

use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{Context, Result, anyhow};
use clap::error::{ContextKind, ErrorKind};
use clap::{CommandFactory, FromArgMatches, Parser, Subcommand};

use dmcl_config::{Config, ConfigError, ConfigWarning, Gtk4Renderer, WarningAction};

use commands::account::login::LoginType;

/// 非官方 Minecraft 启动器。
#[derive(Parser, Debug)]
#[command(
    name = "dacite",
    version = dmcl_config::DISPLAY_VERSION,
    long_about = None,
    disable_help_subcommand = true
)]
pub struct Cli {
    /// 本次运行使用的 Minecraft 根目录（`minecraft.roots` 里的名字）
    #[arg(long, global = true, value_name = "root")]
    pub root: Option<String>,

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
const HELP_TEMPLATE_WITH_POSITIONALS: &str = "{about-with-newline}\n用法：{usage}\n\n位置参数：\n{positionals}\n\n选项：\n{options}{after-help}";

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
        ErrorKind::InvalidValue | ErrorKind::ValueValidation => Some(format!(
            "参数取值不合法：{}",
            context(ContextKind::InvalidValue)
        )),
        ErrorKind::MissingSubcommand => Some("缺少子命令".to_string()),
        _ => None,
    }
}

/// CLI 的警告主文案。
pub(crate) fn warning_message(warning: &ConfigWarning) -> String {
    let Some(path) = &warning.path else {
        return match warning.action {
            WarningAction::Defaulted => "整份配置无法解析，使用默认值".to_string(),
            WarningAction::FallbackGlobal => "实例配置使用全局 launch".to_string(),
            WarningAction::Ignored | WarningAction::Repaired => "配置发现问题".to_string(),
        };
    };
    match warning.action {
        WarningAction::Defaulted => {
            format!("配置项或配置段「{path}」无法解析，使用默认值")
        }
        WarningAction::Ignored => format!("配置项或配置段「{path}」已忽略"),
        WarningAction::Repaired => format!("配置项或配置段「{path}」已自动修复"),
        WarningAction::FallbackGlobal => {
            format!("配置项「{path}」无法解析，使用全局值")
        }
    }
}

/// 把配置加载警告与备份结果打印到 stderr；全局配置与实例配置共用。
pub fn print_config_warnings(error: &ConfigError) {
    eprintln!("警告：配置文件 {} 有问题：", error.path.display());
    for warning in &error.warnings {
        eprintln!("  - {}：{}", warning_message(warning), warning.reason);
    }
    match &error.backup {
        Some(Ok(backup)) => eprintln!("原文件已备份到 {}", backup.display()),
        Some(Err(err)) => eprintln!("备份原文件失败：{err}，未写回修复后的配置"),
        None => {}
    }
    match &error.write_back {
        Some(Ok(())) => eprintln!("修复后的配置已写回"),
        Some(Err(err)) => eprintln!("写回修复后的配置失败：{err}"),
        None => {}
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
        /// 本次启动使用的账户 id 或唯一用户名；省略时用配置里的默认账户
        #[arg(long, value_name = "id-or-username")]
        account: Option<String>,
        /// 本次启动使用的 Java 路径；省略时用配置里的选择
        #[arg(long, value_name = "path")]
        java: Option<PathBuf>,
    },

    /// 安装本地整合包（Modrinth .mrpack 或 CurseForge 整合包 zip）
    InstallModpack {
        /// 整合包文件路径
        #[arg(value_name = "file")]
        file: PathBuf,
        /// 本地版本名；省略时取整合包名称或自动取名
        #[arg(long, value_name = "name")]
        name: Option<String>,
    },

    /// 安装游戏
    Install {
        /// Minecraft 版本号
        #[arg(value_name = "mc-version-id")]
        version_id: String,
        /// 本地版本名；省略时自动取名
        #[arg(long, value_name = "name")]
        name: Option<String>,
        /// 版本目录已存在时先删除再安装
        #[arg(long)]
        force: bool,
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

    /// Minecraft 根目录
    Root {
        #[command(subcommand)]
        command: RootCommand,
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
        /// 本次运行使用的渲染器（实验性）：auto、opengl、vulkan、cairo；只覆盖配置，不写入配置
        #[arg(long, value_name = "renderer", value_parser = Gtk4Renderer::from_str)]
        renderer: Option<Gtk4Renderer>,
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
        /// 账户 id 或唯一用户名
        #[arg(value_name = "id-or-username")]
        id: String,
    },

    /// 设为默认账户
    SetDefault {
        /// 账户 id 或唯一用户名
        #[arg(value_name = "id-or-username")]
        id: String,
    },
}

/// `root` 的子命令。
#[derive(Subcommand, Debug)]
pub enum RootCommand {
    /// 添加根目录
    Add {
        /// 目录路径
        #[arg(value_name = "dir")]
        dir: PathBuf,
        /// 目录名称；省略时取路径最后一段
        #[arg(long, value_name = "name")]
        name: Option<String>,
    },

    /// 列出根目录，当前目录用 `*` 标出
    List,

    /// 删除根目录
    Remove {
        /// 目录名称
        #[arg(value_name = "name")]
        name: String,
    },

    /// 设为当前目录
    Set {
        /// 目录名称
        #[arg(value_name = "name")]
        name: String,
    },
}

/// `java` 的子命令。
#[derive(Subcommand, Debug)]
pub enum JavaCommand {
    /// 列出已配置的 Java，启动使用的条目用 `*` 标出
    List,

    /// 添加 Java
    Add {
        /// java 可执行文件或所在目录的路径
        #[arg(value_name = "path")]
        path: PathBuf,
    },

    /// 删除 Java
    Remove {
        /// Java 路径
        #[arg(value_name = "path")]
        path: PathBuf,
    },

    /// 搜索本机 java（常见安装目录与 JAVA_HOME）并写入配置
    Search {
        /// 只打印将新增或移除的条目，不写入配置
        #[arg(long)]
        dry_run: bool,
        /// 删除无法执行或版本不可用的条目
        #[arg(long)]
        prune: bool,
    },
}

/// 执行一个命令。
///
/// 全局配置加载发生恢复时的提示由入口在解析 root 之前打印；这里直接使用恢复后的配置。
pub async fn dispatch(command: Commands, config: &mut Config, root_path: &Path) -> Result<()> {
    match command {
        // GUI 必须在主线程启动（见 `main.rs`），不该走这条 tokio 路径。
        Commands::Gui { .. } => Err(anyhow!("gui 前端必须在主线程启动")),

        Commands::Launch {
            vername,
            account,
            java,
        } => {
            commands::launch::run(
                &vername,
                account.as_deref(),
                java.as_deref(),
                config,
                root_path,
            )
            .await
        }

        Commands::InstallModpack { file, name } => {
            commands::install_modpack::run(&file, name.as_deref(), config, root_path).await
        }

        Commands::Install {
            version_id,
            name,
            force,
            forge,
            neoforge,
            fabric,
            optifine,
        } => {
            let args = commands::install::InstallArgs {
                version_id,
                name,
                force,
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
            JavaCommand::List => commands::java::list::run(config),
            JavaCommand::Add { path } => commands::java::add::run(&path, config).await,
            JavaCommand::Remove { path } => commands::java::remove::run(&path, config).await,
            JavaCommand::Search { dry_run, prune } => {
                commands::java::search::run(config, dry_run, prune).await
            }
        },

        Commands::Root { command } => match command {
            RootCommand::Add { dir, name } => {
                commands::root::add::run(&dir, name.as_deref(), config).await
            }
            RootCommand::List => commands::root::list::run(config),
            RootCommand::Remove { name } => commands::root::remove::run(&name, config).await,
            RootCommand::Set { name } => commands::root::set::run(&name, config).await,
        },
    }
}

/// 仅测试使用：每个测试独占的临时目录。
#[cfg(test)]
pub(crate) fn temp_dir(label: &str) -> PathBuf {
    std::env::temp_dir().join(format!("dmcl-cli-{label}-{}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 旧的平铺命令不该再出现。
    #[test]
    fn removed_flat_commands_stay_gone() {
        use clap::CommandFactory;
        let root = Cli::command();
        let names: Vec<&str> = root.get_subcommands().map(|c| c.get_name()).collect();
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
    fn version_output_uses_the_display_version() {
        let root = localized_command();
        assert_eq!(root.get_version(), Some(dmcl_config::DISPLAY_VERSION));
    }

    #[test]
    fn warning_text_reports_the_recovered_path() {
        let warning = ConfigWarning {
            path: Some("launch".to_string()),
            action: WarningAction::Defaulted,
            reason: "invalid value: integer `-1`, expected u32".to_string(),
        };

        assert_eq!(
            warning_message(&warning),
            "配置项或配置段「launch」无法解析，使用默认值"
        );
    }

    #[test]
    fn instance_field_fallback_mentions_the_global_value() {
        let warning = ConfigWarning {
            path: Some("launch.window_width".to_string()),
            action: WarningAction::FallbackGlobal,
            reason: "invalid value: integer `-1`, expected u32".to_string(),
        };

        assert_eq!(
            warning_message(&warning),
            "配置项「launch.window_width」无法解析，使用全局值"
        );
    }

    #[test]
    fn account_login_rejects_an_unknown_type() {
        let err = Cli::try_parse_from(["dacite", "account", "login", "--type=online"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::InvalidValue);
    }

    #[test]
    fn missing_or_extra_arguments_are_rejected() {
        let err = Cli::try_parse_from(["dacite", "account", "logout"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);

        let err = Cli::try_parse_from(["dacite", "java", "search", "extra"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnknownArgument);
    }

    /// 版本名改成 `--name` 后，第二个位置参数必须报错，不能再被当成版本名。
    #[test]
    fn install_rejects_a_second_positional() {
        let err = Cli::try_parse_from(["dacite", "install", "1.20.1", "my-name"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnknownArgument);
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
    fn root_is_a_global_option() {
        let before = Cli::try_parse_from(["dacite", "--root", "test", "launch", "1.20.1"]).unwrap();
        assert_eq!(before.root.as_deref(), Some("test"));
        assert!(matches!(
            before.command,
            Some(Commands::Launch { vername, .. }) if vername == "1.20.1"
        ));

        let after = Cli::try_parse_from(["dacite", "launch", "1.20.1", "--root=test"]).unwrap();
        assert_eq!(after.root.as_deref(), Some("test"));
        assert!(matches!(
            after.command,
            Some(Commands::Launch { vername, .. }) if vername == "1.20.1"
        ));

        // 旧名字不再接受
        let err = Cli::try_parse_from(["dacite", "--minecraft-root", "test", "list"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::UnknownArgument);
    }

    #[test]
    fn gui_renderer_flag_takes_the_same_names_as_the_config() {
        let cli = Cli::try_parse_from(["dacite", "gui", "gtk4", "--renderer", "cairo"]).unwrap();
        match cli.command {
            Some(Commands::Gui { frontend, renderer }) => {
                assert_eq!(frontend.as_deref(), Some("gtk4"));
                assert_eq!(renderer, Some(Gtk4Renderer::Cairo));
            }
            other => panic!("解析结果不对: {other:?}"),
        }

        let err = Cli::try_parse_from(["dacite", "gui", "--renderer", "d3d12"]).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::ValueValidation);
    }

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
        assert!(root_help.contains("命令："));
        assert!(root_help.contains("打印帮助信息"));
        assert!(root_help.contains("--root"));
        assert!(!root_help.contains("--minecraft-root"));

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

        // `--type` 的取值只写在参数说明里，clap 的英文小节不能出现
        let login_help = root
            .find_subcommand("account")
            .unwrap()
            .find_subcommand("login")
            .unwrap()
            .clone()
            .render_long_help()
            .to_string();
        for english in ["Usage:", "Options:", "Possible values:", "Print help"] {
            assert!(
                !login_help.contains(english),
                "account login 帮助里残留 {english}:\n{login_help}"
            );
        }
        assert!(login_help.contains("microsoft"));
        assert!(login_help.contains("offline"));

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

        let err = command
            .clone()
            .try_get_matches_from(["dacite", "gui", "--renderer", "d3d12"])
            .unwrap_err();
        let message = translate_error(&err).expect("应当翻译成中文");
        assert!(message.contains("参数取值不合法"), "{message}");
        assert!(message.contains("d3d12"), "{message}");

        // `--help` 走的是"错误"通道，但绝不能被当成报错翻译
        let err = command
            .try_get_matches_from(["dacite", "--help"])
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::DisplayHelp);
        assert!(translate_error(&err).is_none());
    }
}
