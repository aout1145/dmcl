//! `download.*` 段与下载 Options 转换。

use std::time::Duration;

use dmcl_download::DownloadOptions;
use dmcl_mirror::{DEFAULT_USER_AGENT, MirrorPolicy};
use serde::{Deserialize, Serialize};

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
    /// 自定义 CurseForge API key；`None` 或空白字符串时回退到编译时内置的 key。
    pub curseforge_api_key: Option<String>,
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
            curseforge_api_key: None,
            enable_http_cache: true,
            enable_file_hash_cache: true,
        }
    }
}

impl DownloadConfig {
    /// 配置里的毫秒数 → 指数退避的（基础, 上限）。
    pub(crate) fn retry_delays(&self) -> (Duration, Duration) {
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

    /// 配置文件里的下载策略 → [`DownloadOptions`]。
    pub(crate) fn to_options(&self) -> DownloadOptions {
        let (base, max) = self.retry_delays();
        DownloadOptions::with_max_connections(self.max_connections)
            .with_chunking(
                self.chunk_threshold_mib.max(1) * MIB,
                self.chunk_size_mib.max(1) * MIB,
            )
            .with_max_active_files(self.max_active_files)
            .with_max_workers(self.max_workers)
            .with_max_retries(self.max_retries)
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
