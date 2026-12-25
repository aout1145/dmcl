//! 下载分类的纯状态、防抖草稿与选项映射。
//!
//! 不依赖 GTK：页面把控件事件交给 [`DownloadDraft`]，改动先留在草稿里，防抖到点再
//! 整段写回共享配置。缓存开关是立即生效的例外，单独更新并立即保存。

use dmcl_mirror::MirrorPolicy;

use crate::config::{DownloadConfig, JavaChoice};

/// 镜像策略下拉里的文字；顺序与 [`MIRROR_POLICIES`] 一致。
pub(super) const MIRROR_LABELS: [&str; 3] = ["仅官方源", "官方优先", "镜像优先"];

/// 下拉里的策略顺序。
const MIRROR_POLICIES: [MirrorPolicy; 3] = [
    MirrorPolicy::OfficialOnly,
    MirrorPolicy::OfficialFirst,
    MirrorPolicy::MirrorFirst,
];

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

/// 配置里的计数 / 大小 / 毫秒数 → 控件能表示的 `u32`。
pub(super) fn to_u32(value: u64) -> u32 {
    value.min(u64::from(u32::MAX)) as u32
}

/// 页面内正在编辑的下载配置草稿。
#[derive(Debug)]
pub(super) struct DownloadDraft {
    download: DownloadConfig,
    /// 安装器 processor 的 Java 选择；与下载设置共享同一份草稿与防抖写回。
    installer: JavaChoice,
    /// CurseForge API key 输入框的原始文本；写配置时才去掉首尾空白。
    curseforge_text: String,
    /// 下载设置部分是否有还没写回的改动。
    download_dirty: bool,
    /// 安装器 Java 选择是否有还没写回的改动；与下载设置分开跟踪，
    /// 外部修改其中一部分时不会把另一部分的本地编辑覆盖掉。
    installer_dirty: bool,
    /// 每次改动加一；防抖到点后只接受最新一次改动对应的写回。
    generation: u64,
}

impl DownloadDraft {
    pub(super) fn new(download: DownloadConfig, installer: JavaChoice) -> Self {
        let curseforge_text = download.curseforge_api_key.clone().unwrap_or_default();
        Self {
            download,
            installer,
            curseforge_text,
            download_dirty: false,
            installer_dirty: false,
            generation: 0,
        }
    }

    pub(super) fn download(&self) -> &DownloadConfig {
        &self.download
    }

    pub(super) fn installer(&self) -> &JavaChoice {
        &self.installer
    }

    pub(super) fn curseforge_text(&self) -> &str {
        &self.curseforge_text
    }

    pub(super) fn is_dirty(&self) -> bool {
        self.download_dirty || self.installer_dirty
    }

    /// 从共享配置重新读取；只保留仍有本地改动的那一部分。
    pub(super) fn reload(&mut self, download: DownloadConfig, installer: JavaChoice) {
        if !self.download_dirty {
            // 仅当外部确实改了规范化后的 key 才回填输入框；否则保留草稿里的原始文本
            // （例如刚防抖写回后共享配置存的是 trim 后的值，不能把用户输入的空格改掉）。
            if self.download.curseforge_api_key != download.curseforge_api_key {
                self.curseforge_text = download.curseforge_api_key.clone().unwrap_or_default();
            }
            self.download = download;
        }
        if !self.installer_dirty {
            self.installer = installer;
        }
    }

    fn touch_download(&mut self) -> u64 {
        self.download_dirty = true;
        self.touch()
    }

    fn touch_installer(&mut self) -> u64 {
        self.installer_dirty = true;
        self.touch()
    }

    fn touch(&mut self) -> u64 {
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    pub(super) fn set_mirror(&mut self, index: u32) -> Option<u64> {
        let value = mirror_from_index(index);
        if self.download.mirror == value {
            return None;
        }
        self.download.mirror = value;
        Some(self.touch_download())
    }

    pub(super) fn set_skip_music(&mut self, active: bool) -> Option<u64> {
        if self.download.skip_music == active {
            return None;
        }
        self.download.skip_music = active;
        Some(self.touch_download())
    }

    pub(super) fn set_max_connections(&mut self, value: u32) -> Option<u64> {
        let value = value as usize;
        if self.download.max_connections == value {
            return None;
        }
        self.download.max_connections = value;
        Some(self.touch_download())
    }

    pub(super) fn set_max_active_files(&mut self, value: u32) -> Option<u64> {
        let value = value as usize;
        if self.download.max_active_files == value {
            return None;
        }
        self.download.max_active_files = value;
        Some(self.touch_download())
    }

    pub(super) fn set_max_workers(&mut self, value: u32) -> Option<u64> {
        let value = value as usize;
        if self.download.max_workers == value {
            return None;
        }
        self.download.max_workers = value;
        Some(self.touch_download())
    }

    pub(super) fn set_chunk_threshold_mib(&mut self, value: u32) -> Option<u64> {
        let value = u64::from(value);
        if self.download.chunk_threshold_mib == value {
            return None;
        }
        self.download.chunk_threshold_mib = value;
        Some(self.touch_download())
    }

    pub(super) fn set_chunk_size_mib(&mut self, value: u32) -> Option<u64> {
        let value = u64::from(value);
        if self.download.chunk_size_mib == value {
            return None;
        }
        self.download.chunk_size_mib = value;
        Some(self.touch_download())
    }

    pub(super) fn set_max_retries(&mut self, value: u32) -> Option<u64> {
        if self.download.max_retries == value {
            return None;
        }
        self.download.max_retries = value;
        Some(self.touch_download())
    }

    pub(super) fn set_retry_base_delay_ms(&mut self, value: u32) -> Option<u64> {
        let value = u64::from(value);
        if self.download.retry_base_delay_ms == value {
            return None;
        }
        self.download.retry_base_delay_ms = value;
        Some(self.touch_download())
    }

    pub(super) fn set_retry_max_delay_ms(&mut self, value: u32) -> Option<u64> {
        let value = u64::from(value);
        if self.download.retry_max_delay_ms == value {
            return None;
        }
        self.download.retry_max_delay_ms = value;
        Some(self.touch_download())
    }

    pub(super) fn set_curseforge_text(&mut self, text: String) -> Option<u64> {
        self.curseforge_text = text;
        let trimmed = self.curseforge_text.trim();
        let next = (!trimmed.is_empty()).then(|| trimmed.to_string());
        if self.download.curseforge_api_key == next {
            return None;
        }
        self.download.curseforge_api_key = next;
        Some(self.touch_download())
    }

    pub(super) fn set_java(&mut self, java: JavaChoice) -> Option<u64> {
        if self.installer == java {
            return None;
        }
        self.installer = java;
        Some(self.touch_installer())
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

    /// 防抖到点：只接受最新一次改动对应的 generation，并取出确实改过的部分。
    pub(super) fn take_flush_due(
        &mut self,
        generation: u64,
    ) -> Option<(Option<DownloadConfig>, Option<JavaChoice>)> {
        if !self.is_dirty() || generation != self.generation {
            return None;
        }
        let download = self.download_dirty.then(|| {
            self.download_dirty = false;
            self.download.clone()
        });
        let installer = self.installer_dirty.then(|| {
            self.installer_dirty = false;
            self.installer.clone()
        });
        Some((download, installer))
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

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
    fn values_too_large_for_the_spinner_are_capped() {
        assert_eq!(to_u32(u64::from(u32::MAX)), u32::MAX);
        assert_eq!(to_u32(u64::from(u32::MAX) + 1), u32::MAX);
    }

    #[test]
    fn draft_dirty_state_is_kept_until_the_latest_generation_flushes() {
        let mut draft = DownloadDraft::new(DownloadConfig::default(), JavaChoice::Auto);
        assert!(!draft.is_dirty());
        assert!(draft.take_flush_due(0).is_none());

        let first = draft.set_skip_music(true).expect("改变应记 dirty");
        assert!(draft.is_dirty());
        let second = draft.set_max_retries(7).expect("再改一次应推进 generation");
        assert_ne!(first, second);

        // 旧的防抖到点已被新改动作废。
        assert!(draft.take_flush_due(first).is_none());
        assert!(draft.is_dirty());

        let (flushed, _) = draft.take_flush_due(second).expect("最新一次到点应写回");
        let flushed = flushed.expect("下载设置应写回");
        assert!(flushed.skip_music);
        assert_eq!(flushed.max_retries, 7);
        assert!(!draft.is_dirty());
        assert!(draft.take_flush_due(second).is_none());
    }

    #[test]
    fn reload_ignores_shared_config_while_local_edits_are_pending() {
        let mut draft = DownloadDraft::new(DownloadConfig::default(), JavaChoice::Auto);
        let generation = draft.set_skip_music(true).unwrap();
        let external = DownloadConfig {
            max_retries: 42,
            ..DownloadConfig::default()
        };
        draft.reload(external.clone(), JavaChoice::Auto);
        assert!(draft.download().skip_music);
        assert_ne!(draft.download().max_retries, 42);

        // 没有未写回改动时从共享配置刷新。
        assert!(draft.take_flush_due(generation).is_some());
        draft.reload(external, JavaChoice::Auto);
        assert_eq!(draft.download().max_retries, 42);
    }

    #[test]
    fn reload_updates_the_part_without_local_changes() {
        let mut draft = DownloadDraft::new(DownloadConfig::default(), JavaChoice::Auto);
        let generation = draft.set_skip_music(true).unwrap();
        let external = DownloadConfig {
            max_retries: 42,
            ..DownloadConfig::default()
        };
        let new_installer = JavaChoice::Selected(PathBuf::from("/jvm/external/bin"));
        draft.reload(external.clone(), new_installer.clone());
        // 下载设置有本地改动：保留本地值。
        assert!(draft.download().skip_music);
        assert_ne!(draft.download().max_retries, 42);
        // 安装器选择没有本地改动：接受外部更新。
        assert_eq!(draft.installer(), &new_installer);

        let (download, installer) = draft.take_flush_due(generation).unwrap();
        assert!(download.is_some());
        assert!(installer.is_none());

        // 只在本地改安装器时，外部下载设置变化应刷新下载草稿。
        let generation = draft.set_java(JavaChoice::Auto).unwrap();
        draft.reload(external, new_installer);
        assert_eq!(draft.download().max_retries, 42);
        assert_eq!(draft.installer(), &JavaChoice::Auto);
        let (download, installer) = draft.take_flush_due(generation).unwrap();
        assert!(download.is_none());
        assert_eq!(installer, Some(JavaChoice::Auto));
    }

    #[test]
    fn curseforge_input_keeps_raw_text_but_saves_trimmed_value() {
        let mut draft = DownloadDraft::new(DownloadConfig::default(), JavaChoice::Auto);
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
        let mut draft = DownloadDraft::new(DownloadConfig::default(), JavaChoice::Auto);
        let generation = draft.set_curseforge_text("  abc  ".to_string()).unwrap();
        let (saved, installer) = draft.take_flush_due(generation).unwrap();
        draft.reload(
            saved.expect("下载设置应写回"),
            installer.unwrap_or(JavaChoice::Auto),
        );
        assert_eq!(draft.curseforge_text(), "  abc  ");

        let external = DownloadConfig {
            curseforge_api_key: Some("xyz".to_string()),
            ..DownloadConfig::default()
        };
        draft.reload(external, JavaChoice::Auto);
        assert_eq!(draft.curseforge_text(), "xyz");
    }

    #[test]
    fn cache_switches_update_the_draft_without_entering_debounce() {
        let mut draft = DownloadDraft::new(DownloadConfig::default(), JavaChoice::Auto);
        assert!(draft.set_http_cache(false));
        assert!(!draft.set_http_cache(false));
        assert!(draft.set_file_hash_cache(false));
        assert!(!draft.is_dirty());
        assert!(!draft.download().enable_http_cache);
        assert!(!draft.download().enable_file_hash_cache);
    }

    #[test]
    fn setters_mark_dirty_only_when_the_value_changes() {
        let mut draft = DownloadDraft::new(DownloadConfig::default(), JavaChoice::Auto);
        let mirror = mirror_index(draft.download().mirror);
        let connections = draft.download().max_connections as u32;
        assert!(draft.set_mirror(mirror).is_none());
        assert!(draft.set_max_connections(connections).is_none());
        assert!(!draft.is_dirty());
        assert!(draft.set_max_connections(12).is_some());
        assert_eq!(draft.download().max_connections, 12);
    }
}
