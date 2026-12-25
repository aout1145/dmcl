//! 配置到各业务 crate `*Options` 的转换。

use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Result, anyhow};
use dmcl_game::{GameFilesOptions, VersionRef};
use dmcl_install::InstallOptions;
use dmcl_java::{JavaInstalledHook, JavaResolver, JreAutoInstall};
use dmcl_launch::{
    GameIntegrity as LaunchGameIntegrity, GameLaunchOptions,
    JvmCompatibility as LaunchJvmCompatibility, LaunchChainOptions, MemoryOptions, ProcessOptions,
    ProcessPriority as LaunchPriority, QuickPlay as LaunchQuickPlay,
    WindowMode as LaunchWindowMode,
};
use dmcl_mirror::Source;

use crate::config::model::Config;
use crate::config::model::launch::{
    GameIntegrity, JvmCompatibility, LaunchConfig, ProcessPriority, QuickPlayTarget,
};

impl Config {
    /// 按配置造一个下载源（镜像策略 + 重试次数 + 退避），User-Agent 用默认值。
    pub fn download_source(&self) -> Source {
        let (base, max) = self.download.retry_delays();
        dmcl_mcmeta::source::download_source(self.download.mirror)
            .with_max_retries(self.download.max_retries)
            .with_retry_delay(base, max)
    }

    /// 配置文件里的下载策略 → [`dmcl_download::DownloadOptions`]。
    pub fn download_options(&self) -> dmcl_download::DownloadOptions {
        self.download.to_options()
    }

    /// 配置 + 下载源 → 文件物化选项。
    pub fn game_files_options(&self, source: Source) -> GameFilesOptions {
        GameFilesOptions {
            source,
            download: self.download_options(),
            skip_music: self.download.skip_music,
        }
    }

    /// 安装流程的 JRE 安装位置：官方 runtime 目录，取不到时回退到 `<root>/runtime`。
    pub fn install_jre_auto_install(&self, root: &Path) -> JreAutoInstall {
        let runtime_root =
            dmcl_java::official_runtime_root().unwrap_or_else(|| root.join("runtime"));
        JreAutoInstall::new(runtime_root)
    }

    /// 启动流程的 JRE 安装位置：只有「自动选择 + 检查并补全」才允许自动下载。
    pub fn launch_jre_auto_install(&self, launch: &LaunchConfig) -> Option<JreAutoInstall> {
        if launch.java.is_auto() && launch.jvm_compatibility == JvmCompatibility::Complete {
            dmcl_java::official_runtime_root().map(JreAutoInstall::new)
        } else {
            None
        }
    }

    /// 配置 + 下载源 → [`InstallOptions`]。
    ///
    /// 安装器 processor 用的 Java 由 `java.installer` 选择，与 `launch.java` 无关；
    /// 找不到匹配 Java 时总是尝试下载 JRE。
    pub fn install_options(&self, source: Source, root: &Path) -> Result<InstallOptions> {
        Ok(InstallOptions::new(
            root.to_path_buf(),
            self.game_files_options(source),
            Arc::new(crate::config::model::java::InstallJavaResolver::new(
                self.java.installer.clone(),
                self.java.installations.clone(),
            )),
            self.install_jre_auto_install(root),
        ))
    }

    /// 配置 + 版本 + Java 解析器 → 启动链 / 游戏参数 / 游戏目录 / 进程参数。
    pub fn launch_options(
        &self,
        launch: &LaunchConfig,
        version: VersionRef,
        java: Arc<dyn JavaResolver>,
        java_installed_hook: Option<Arc<dyn JavaInstalledHook>>,
    ) -> Result<(
        LaunchChainOptions,
        GameLaunchOptions,
        PathBuf,
        ProcessOptions,
    )> {
        let account_source = self.selected_account_source(launch)?;
        let game_dir = if launch.version_isolation {
            version.dir()
        } else {
            version.root.clone()
        };
        let process = ProcessOptions {
            working_dir: game_dir.clone(),
            priority: match launch.process_priority {
                ProcessPriority::Low => LaunchPriority::Low,
                ProcessPriority::Normal => LaunchPriority::Normal,
                ProcessPriority::High => LaunchPriority::High,
            },
            prefer_discrete_gpu: launch.prefer_discrete_gpu,
            log_path: None,
        };
        let chain = LaunchChainOptions {
            account_source,
            version,
            java,
            jvm_compatibility: match launch.jvm_compatibility {
                JvmCompatibility::Ignore => LaunchJvmCompatibility::Ignore,
                JvmCompatibility::Check => LaunchJvmCompatibility::Check,
                JvmCompatibility::Complete => LaunchJvmCompatibility::Complete {
                    hook: java_installed_hook,
                },
            },
            game_integrity: match launch.game_integrity {
                GameIntegrity::Ignore => LaunchGameIntegrity::Ignore,
                GameIntegrity::Check => LaunchGameIntegrity::Check,
                GameIntegrity::Complete => LaunchGameIntegrity::Complete,
            },
            memory: MemoryOptions {
                min: launch.min_memory,
                max: launch.max_memory,
            },
        };
        let game = GameLaunchOptions {
            window: if launch.fullscreen {
                LaunchWindowMode::Fullscreen
            } else {
                LaunchWindowMode::Windowed {
                    width: launch.window_width,
                    height: launch.window_height,
                }
            },
            quick_play: launch.quick_play.as_ref().and_then(|quick| {
                let value = quick.value.trim();
                if value.is_empty() {
                    return None;
                }
                Some(match quick.target {
                    QuickPlayTarget::Singleplayer => {
                        LaunchQuickPlay::Singleplayer(value.to_string())
                    }
                    QuickPlayTarget::Multiplayer => LaunchQuickPlay::Multiplayer(value.to_string()),
                    QuickPlayTarget::Realms => LaunchQuickPlay::Realms(value.to_string()),
                })
            }),
            client_id: String::new(),
            custom_info: launch.custom_info.clone(),
            additional_jvm: launch
                .additional_jvm
                .as_deref()
                .unwrap_or_default()
                .split_whitespace()
                .map(str::to_string)
                .collect(),
            additional_game: shell_words::split(&launch.additional_game)
                .map_err(|_| anyhow!("游戏参数引号不配对：{}", launch.additional_game))?,
        };
        Ok((chain, game, game_dir, process))
    }
}
