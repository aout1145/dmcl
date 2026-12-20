//! `download.*` 段与下载 Options 转换。

use std::time::Duration;

use dmcl_download::DownloadOptions;
use dmcl_mirror::{DEFAULT_USER_AGENT, MirrorPolicy, Source};
use serde::{Deserialize, Serialize};

use super::{Config, JavaChoice};

/// 内容下载页提交下载项的方式。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ContentDownloadMode {
    /// 下载项先加入待下载列表，由用户确认后提交。
    Confirm,
    /// 依赖解析与下载在同一个下载任务中执行，不保留待下载项。
    #[default]
    NoConfirm,
}

/// 1 MiB。
const MIB: u64 = 1024 * 1024;

/// `download.*` 段。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct DownloadConfig {
    /// 同时进行的 HTTP 请求数上限，也是全局 in-flight chunk 上限。
    pub max_connections: usize,
    /// 同时活跃的文件数上限。
    pub max_active_files: usize,
    /// CPU 密集型任务（预检 / 校验）的并发上限。
    pub max_workers: usize,
    /// 跳过 `*.ogg` 资源（音乐与音效）。
    pub skip_music: bool,
    /// 镜像使用策略（仅官方 / 官方优先 / 镜像优先）。
    #[serde(with = "mirror_policy")]
    pub mirror: MirrorPolicy,
    /// 超过这个大小（MiB）就分块下载。
    pub chunk_threshold_mib: u64,
    /// 每块大小（MiB）。
    pub chunk_size_mib: u64,
    /// 单个文件失败后最多重试几次（不含第一次尝试）。
    pub max_retries: u32,
    /// 第 1 次重试前等待多少毫秒；之后每次翻倍。
    pub retry_base_delay_ms: u64,
    /// 指数退避的等待上限（毫秒）。
    pub retry_max_delay_ms: u64,
    /// 安装器 processor 用哪个 Java，或自动选择。
    pub java: JavaChoice,
    /// 自定义 CurseForge API key；`None` 或空白字符串时回退到编译时内置的 key。
    pub curseforge_api_key: Option<String>,
    /// 内容下载页提交下载项的方式。
    pub content_download_mode: ContentDownloadMode,
    /// 是否启用进程内 HTTP 响应缓存。
    pub enable_http_cache: bool,
    /// 是否启用进程内文件摘要缓存。
    pub enable_file_hash_cache: bool,
}

impl Default for DownloadConfig {
    fn default() -> Self {
        let defaults = DownloadOptions::default();
        Self {
            max_connections: defaults.max_connections,
            max_active_files: defaults.max_active_files,
            max_workers: defaults.max_workers,
            skip_music: false,
            mirror: MirrorPolicy::OfficialFirst,
            chunk_threshold_mib: 8,
            chunk_size_mib: 4,
            max_retries: defaults.max_retries,
            retry_base_delay_ms: defaults.retry_base_delay.as_millis() as u64,
            retry_max_delay_ms: defaults.retry_max_delay.as_millis() as u64,
            java: JavaChoice::Auto,
            curseforge_api_key: None,
            content_download_mode: ContentDownloadMode::NoConfirm,
            enable_http_cache: true,
            enable_file_hash_cache: true,
        }
    }
}

impl DownloadConfig {
    /// 配置里的毫秒数 → 指数退避的（基础, 上限）。
    fn retry_delays(&self) -> (Duration, Duration) {
        (
            Duration::from_millis(self.retry_base_delay_ms),
            Duration::from_millis(self.retry_max_delay_ms),
        )
    }

    /// 自定义 CurseForge API key；未配置或为空白时返回 `None`。
    pub fn curseforge_api_key(&self) -> Option<&str> {
        self.curseforge_api_key
            .as_deref()
            .map(str::trim)
            .filter(|key| !key.is_empty())
    }

    /// 把 HTTP 响应缓存与文件摘要缓存的开关应用到进程级单例。
    pub fn apply_cache_settings(&self) {
        dmcl_mirror::set_http_cache_enabled(self.enable_http_cache);
        dmcl_cache::FILE_HASH_CACHE.set_enabled(self.enable_file_hash_cache);
    }
}

impl Config {
    /// 按配置造一个下载源（镜像策略 + 重试次数 + 退避），User-Agent 用默认值。
    pub fn download_source(&self) -> Source {
        let (base, max) = self.download.retry_delays();
        dmcl_mcmeta::source::download_source(self.download.mirror)
            .with_max_retries(self.download.max_retries)
            .with_retry_delay(base, max)
    }

    /// 配置文件里的下载策略 → [`dmcl_download::DownloadOptions`]。
    pub fn download_options(&self) -> DownloadOptions {
        let (base, max) = self.download.retry_delays();
        DownloadOptions::with_max_connections(self.download.max_connections)
            .with_chunking(
                self.download.chunk_threshold_mib.max(1) * MIB,
                self.download.chunk_size_mib.max(1) * MIB,
            )
            .with_max_active_files(self.download.max_active_files)
            .with_max_workers(self.download.max_workers)
            .with_max_retries(self.download.max_retries)
            .with_retry_delay(base, max)
            .with_user_agent(DEFAULT_USER_AGENT)
    }
}

/// `mirror` 字段在配置文件里的字符串表示。
mod mirror_policy {
    use dmcl_mirror::MirrorPolicy;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(
        policy: &MirrorPolicy,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(match policy {
            MirrorPolicy::OfficialOnly => "official-only",
            MirrorPolicy::OfficialFirst => "official-first",
            MirrorPolicy::MirrorFirst => "mirror-first",
        })
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<MirrorPolicy, D::Error> {
        let raw = String::deserialize(deserializer)?;
        match raw.as_str() {
            "official-only" => Ok(MirrorPolicy::OfficialOnly),
            "official-first" => Ok(MirrorPolicy::OfficialFirst),
            "mirror-first" => Ok(MirrorPolicy::MirrorFirst),
            other => Err(serde::de::Error::custom(format!(
                "不认识的镜像策略：{other}（可选 official-only / official-first / mirror-first）"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::Config;

    #[test]
    fn download_options_follow_the_config() {
        let mut config = Config::default();
        config.download.max_connections = 8;
        config.download.max_active_files = 4;
        config.download.max_workers = 2;
        config.download.chunk_threshold_mib = 2;
        config.download.chunk_size_mib = 1;
        config.download.max_retries = 5;
        config.download.retry_base_delay_ms = 250;
        config.download.retry_max_delay_ms = 8_000;

        let download = config.download_options();
        assert_eq!(download.max_connections, 8);
        assert_eq!(download.max_active_files, 4);
        assert_eq!(download.max_workers, 2);
        assert_eq!(download.chunk_threshold, 2 * MIB);
        assert_eq!(download.chunk_size, MIB);
        assert_eq!(download.max_retries, 5);
        assert_eq!(download.retry_base_delay, Duration::from_millis(250));
        assert_eq!(download.retry_max_delay, Duration::from_millis(8_000));
    }

    #[test]
    fn cache_switches_default_on_and_parse_independently() {
        let defaults = DownloadConfig::default();
        assert!(defaults.enable_http_cache);
        assert!(defaults.enable_file_hash_cache);

        let disabled: DownloadConfig =
            serde_json::from_str(r#"{"enable_http_cache":false,"enable_file_hash_cache":false}"#)
                .unwrap();
        assert!(!disabled.enable_http_cache);
        assert!(!disabled.enable_file_hash_cache);

        let only_http: DownloadConfig =
            serde_json::from_str(r#"{"enable_http_cache":false}"#).unwrap();
        assert!(!only_http.enable_http_cache);
        assert!(only_http.enable_file_hash_cache);

        let missing: DownloadConfig = serde_json::from_str(r#"{}"#).unwrap();
        assert!(missing.enable_http_cache);
        assert!(missing.enable_file_hash_cache);
    }

    #[test]
    fn content_download_mode_defaults_to_no_confirm_and_parses_both_values() {
        assert_eq!(
            DownloadConfig::default().content_download_mode,
            ContentDownloadMode::NoConfirm
        );
        let confirm: DownloadConfig =
            serde_json::from_str(r#"{"content_download_mode":"confirm"}"#).unwrap();
        assert_eq!(confirm.content_download_mode, ContentDownloadMode::Confirm);
        let no_confirm: DownloadConfig =
            serde_json::from_str(r#"{"content_download_mode":"no-confirm"}"#).unwrap();
        assert_eq!(
            no_confirm.content_download_mode,
            ContentDownloadMode::NoConfirm
        );
    }

    #[test]
    fn curseforge_api_key_ignores_empty_configured_values() {
        let mut download = DownloadConfig::default();
        assert_eq!(download.curseforge_api_key(), None);

        download.curseforge_api_key = Some("  custom-key  ".to_string());
        assert_eq!(download.curseforge_api_key(), Some("custom-key"));

        for empty in ["", "   "] {
            download.curseforge_api_key = Some(empty.to_string());
            assert_eq!(download.curseforge_api_key(), None);
        }
    }
}
