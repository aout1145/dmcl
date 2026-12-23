//! 下载分类的纯状态、防抖草稿与选项映射。
//!
//! 不依赖 GTK：页面把控件事件交给 [`DownloadDraft`]，改动先留在草稿里，防抖到点再
//! 整段写回共享配置。缓存开关是立即生效的例外，单独更新并立即保存。

use dmcl_mirror::MirrorPolicy;

use crate::config::{ContentDownloadMode, DownloadConfig, JavaChoice};

/// 镜像策略下拉里的文字；顺序与 [`MIRROR_POLICIES`] 一致。
pub(super) const MIRROR_LABELS: [&str; 3] = ["仅官方源", "官方优先", "镜像优先"];

/// 下拉里的策略顺序。
const MIRROR_POLICIES: [MirrorPolicy; 3] = [
    MirrorPolicy::OfficialOnly,
    MirrorPolicy::OfficialFirst,
    MirrorPolicy::MirrorFirst,
];

/// 「内容下载方式」下拉里的文字；顺序与 [`CONTENT_DOWNLOAD_MODES`] 一致。
pub(super) const CONTENT_DOWNLOAD_LABELS: [&str; 2] = ["需要确认", "无须确认"];

/// 下拉里的内容下载方式顺序。
const CONTENT_DOWNLOAD_MODES: [ContentDownloadMode; 2] =
    [ContentDownloadMode::Confirm, ContentDownloadMode::NoConfirm];

pub(super) fn mirror_index(policy: MirrorPolicy) -> u32 {
    MIRROR_POLICIES
        .iter()
        .position(|candidate| *candidate == policy)
        .unwrap_or(0) as u32
}

pub(super) fn mirror_from_index(index: u32) -> MirrorPolicy {
    MIRROR_POLICIES
        .get(index as usize)
        .copied()
        .unwrap_or(MirrorPolicy::OfficialFirst)
}

pub(super) fn content_download_mode_index(mode: ContentDownloadMode) -> u32 {
    match mode {
        ContentDownloadMode::Confirm => 0,
        ContentDownloadMode::NoConfirm => 1,
    }
}

pub(super) fn content_download_mode_from_index(index: u32) -> ContentDownloadMode {
    CONTENT_DOWNLOAD_MODES
        .get(index as usize)
        .copied()
        .unwrap_or(ContentDownloadMode::NoConfirm)
}

/// 配置里的计数 / 大小 / 毫秒数 → 控件能表示的 `u32`。
pub(super) fn to_u32(value: u64) -> u32 {
    value.min(u64::from(u32::MAX)) as u32
}

/// 页面内正在编辑的下载配置草稿。
#[derive(Debug)]
pub(super) struct DownloadDraft {
    download: DownloadConfig,
    /// CurseForge API key 输入框的原始文本；写配置时才去掉首尾空白。
    curseforge_text: String,
    dirty: bool,
    /// 每次改动加一；防抖到点后只接受最新一次改动对应的写回。
    generation: u64,
}

impl DownloadDraft {
    pub(super) fn new(download: DownloadConfig) -> Self {
        let curseforge_text = download.curseforge_api_key.clone().unwrap_or_default();
        Self {
            download,
            curseforge_text,
            dirty: false,
            generation: 0,
        }
    }

    pub(super) fn download(&self) -> &DownloadConfig {
        &self.download
    }

    pub(super) fn curseforge_text(&self) -> &str {
        &self.curseforge_text
    }

    pub(super) fn is_dirty(&self) -> bool {
        self.dirty
    }

    /// 从共享配置重新读取；有还没写回的本地改动时保留本地值。
    pub(super) fn reload(&mut self, download: DownloadConfig) {
        if self.dirty {
            return;
        }
        // 仅当外部确实改了规范化后的 key 才回填输入框；否则保留草稿里的原始文本
        // （例如刚防抖写回后共享配置存的是 trim 后的值，不能把用户输入的空格改掉）。
        if self.download.curseforge_api_key != download.curseforge_api_key {
            self.curseforge_text = download.curseforge_api_key.clone().unwrap_or_default();
        }
        self.download = download;
    }

    fn touch(&mut self) -> u64 {
        self.dirty = true;
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    pub(super) fn set_mirror(&mut self, index: u32) -> Option<u64> {
        let value = mirror_from_index(index);
        if self.download.mirror == value {
            return None;
        }
        self.download.mirror = value;
        Some(self.touch())
    }

    pub(super) fn set_content_download_mode(&mut self, index: u32) -> Option<u64> {
        let value = content_download_mode_from_index(index);
        if self.download.content_download_mode == value {
            return None;
        }
        self.download.content_download_mode = value;
        Some(self.touch())
    }

    pub(super) fn set_skip_music(&mut self, active: bool) -> Option<u64> {
        if self.download.skip_music == active {
            return None;
        }
        self.download.skip_music = active;
        Some(self.touch())
    }

    pub(super) fn set_max_connections(&mut self, value: u32) -> Option<u64> {
        let value = value as usize;
        if self.download.max_connections == value {
            return None;
        }
        self.download.max_connections = value;
        Some(self.touch())
    }

    pub(super) fn set_max_active_files(&mut self, value: u32) -> Option<u64> {
        let value = value as usize;
        if self.download.max_active_files == value {
            return None;
        }
        self.download.max_active_files = value;
        Some(self.touch())
    }

    pub(super) fn set_max_workers(&mut self, value: u32) -> Option<u64> {
        let value = value as usize;
        if self.download.max_workers == value {
            return None;
        }
        self.download.max_workers = value;
        Some(self.touch())
    }

    pub(super) fn set_chunk_threshold_mib(&mut self, value: u32) -> Option<u64> {
        let value = u64::from(value);
        if self.download.chunk_threshold_mib == value {
            return None;
        }
        self.download.chunk_threshold_mib = value;
        Some(self.touch())
    }

    pub(super) fn set_chunk_size_mib(&mut self, value: u32) -> Option<u64> {
        let value = u64::from(value);
        if self.download.chunk_size_mib == value {
            return None;
        }
        self.download.chunk_size_mib = value;
        Some(self.touch())
    }

    pub(super) fn set_max_retries(&mut self, value: u32) -> Option<u64> {
        if self.download.max_retries == value {
            return None;
        }
        self.download.max_retries = value;
        Some(self.touch())
    }

    pub(super) fn set_retry_base_delay_ms(&mut self, value: u32) -> Option<u64> {
        let value = u64::from(value);
        if self.download.retry_base_delay_ms == value {
            return None;
        }
        self.download.retry_base_delay_ms = value;
        Some(self.touch())
    }

    pub(super) fn set_retry_max_delay_ms(&mut self, value: u32) -> Option<u64> {
        let value = u64::from(value);
        if self.download.retry_max_delay_ms == value {
            return None;
        }
        self.download.retry_max_delay_ms = value;
        Some(self.touch())
    }

    pub(super) fn set_curseforge_text(&mut self, text: String) -> Option<u64> {
        self.curseforge_text = text;
        let trimmed = self.curseforge_text.trim();
        let next = (!trimmed.is_empty()).then(|| trimmed.to_string());
        if self.download.curseforge_api_key == next {
            return None;
        }
        self.download.curseforge_api_key = next;
        Some(self.touch())
    }

    pub(super) fn set_java(&mut self, java: JavaChoice) -> Option<u64> {
        if self.download.java == java {
            return None;
        }
        self.download.java = java;
        Some(self.touch())
    }

    /// 缓存开关立即生效，不进入防抖草稿；返回值表示字段是否真的变化。
    pub(super) fn set_http_cache(&mut self, active: bool) -> bool {
        if self.download.enable_http_cache == active {
            return false;
        }
        self.download.enable_http_cache = active;
        true
    }

    pub(super) fn set_file_hash_cache(&mut self, active: bool) -> bool {
        if self.download.enable_file_hash_cache == active {
            return false;
        }
        self.download.enable_file_hash_cache = active;
        true
    }

    /// 防抖到点：只接受最新一次改动对应的 generation，并取出要写回的配置。
    pub(super) fn take_flush_due(&mut self, generation: u64) -> Option<DownloadConfig> {
        if !self.dirty || generation != self.generation {
            return None;
        }
        self.dirty = false;
        Some(self.download.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mirror_selection_follows_the_policy_order() {
        for (index, policy) in MIRROR_POLICIES.into_iter().enumerate() {
            assert_eq!(mirror_index(policy), index as u32);
            assert_eq!(mirror_from_index(index as u32), policy);
        }
        // 配置里的非法下标回退到默认策略，而不是停在一个没有对应的选项上。
        assert_eq!(mirror_from_index(u32::MAX), MirrorPolicy::OfficialFirst);
    }

    #[test]
    fn content_download_mode_selection_follows_the_mode_order() {
        for (index, mode) in CONTENT_DOWNLOAD_MODES.into_iter().enumerate() {
            assert_eq!(content_download_mode_index(mode), index as u32);
            assert_eq!(content_download_mode_from_index(index as u32), mode);
        }
        assert_eq!(
            content_download_mode_from_index(u32::MAX),
            ContentDownloadMode::NoConfirm
        );
    }

    #[test]
    fn values_too_large_for_the_spinner_are_capped() {
        assert_eq!(to_u32(u64::from(u32::MAX)), u32::MAX);
        assert_eq!(to_u32(u64::from(u32::MAX) + 1), u32::MAX);
    }

    #[test]
    fn draft_dirty_state_is_kept_until_the_latest_generation_flushes() {
        let mut draft = DownloadDraft::new(DownloadConfig::default());
        assert!(!draft.is_dirty());
        assert!(draft.take_flush_due(0).is_none());

        let first = draft.set_skip_music(true).expect("改变应记 dirty");
        assert!(draft.is_dirty());
        let second = draft.set_max_retries(7).expect("再改一次应推进 generation");
        assert_ne!(first, second);

        // 旧的防抖到点已被新改动作废。
        assert!(draft.take_flush_due(first).is_none());
        assert!(draft.is_dirty());

        let flushed = draft.take_flush_due(second).expect("最新一次到点应写回");
        assert!(flushed.skip_music);
        assert_eq!(flushed.max_retries, 7);
        assert!(!draft.is_dirty());
        assert!(draft.take_flush_due(second).is_none());
    }

    #[test]
    fn reload_ignores_shared_config_while_local_edits_are_pending() {
        let mut draft = DownloadDraft::new(DownloadConfig::default());
        let generation = draft.set_skip_music(true).unwrap();
        let external = DownloadConfig {
            max_retries: 42,
            ..DownloadConfig::default()
        };
        draft.reload(external.clone());
        assert!(draft.download().skip_music);
        assert_ne!(draft.download().max_retries, 42);

        // 没有未写回改动时从共享配置刷新。
        assert!(draft.take_flush_due(generation).is_some());
        draft.reload(external);
        assert_eq!(draft.download().max_retries, 42);
    }

    #[test]
    fn curseforge_input_keeps_raw_text_but_saves_trimmed_value() {
        let mut draft = DownloadDraft::new(DownloadConfig::default());
        assert_eq!(draft.curseforge_text(), "");

        let generation = draft.set_curseforge_text("  abc  ".to_string()).unwrap();
        assert_eq!(draft.curseforge_text(), "  abc  ");
        assert_eq!(draft.download().curseforge_api_key.as_deref(), Some("abc"));

        // 只增加空白不改变规范化后的配置，不应重复标脏。
        assert!(draft.set_curseforge_text(" abc ".to_string()).is_none());
        assert_eq!(draft.download().curseforge_api_key.as_deref(), Some("abc"));

        // 清空使用内置 key。
        let clear_generation = draft.set_curseforge_text(String::new()).unwrap();
        assert!(clear_generation > generation);
        assert_eq!(draft.download().curseforge_api_key, None);
    }

    #[test]
    fn reload_keeps_raw_curseforge_text_after_own_flush() {
        let mut draft = DownloadDraft::new(DownloadConfig::default());
        let generation = draft.set_curseforge_text("  abc  ".to_string()).unwrap();
        let saved = draft.take_flush_due(generation).unwrap();
        draft.reload(saved);
        assert_eq!(draft.curseforge_text(), "  abc  ");

        let external = DownloadConfig {
            curseforge_api_key: Some("xyz".to_string()),
            ..DownloadConfig::default()
        };
        draft.reload(external);
        assert_eq!(draft.curseforge_text(), "xyz");
    }

    #[test]
    fn cache_switches_update_the_draft_without_entering_debounce() {
        let mut draft = DownloadDraft::new(DownloadConfig::default());
        assert!(draft.set_http_cache(false));
        assert!(!draft.set_http_cache(false));
        assert!(draft.set_file_hash_cache(false));
        assert!(!draft.is_dirty());
        assert!(!draft.download().enable_http_cache);
        assert!(!draft.download().enable_file_hash_cache);
    }

    #[test]
    fn setters_mark_dirty_only_when_the_value_changes() {
        let mut draft = DownloadDraft::new(DownloadConfig::default());
        let mirror = mirror_index(draft.download().mirror);
        let connections = draft.download().max_connections as u32;
        assert!(draft.set_mirror(mirror).is_none());
        assert!(draft.set_max_connections(connections).is_none());
        assert!(!draft.is_dirty());
        assert!(draft.set_max_connections(12).is_some());
        assert_eq!(draft.download().max_connections, 12);
    }
}
