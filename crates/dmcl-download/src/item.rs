//! 下载项。

use std::path::PathBuf;

use anyhow::{Context, Result};
use dmcl_mirror::Source;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue};

use crate::hash::Checksum;

/// 一个待下载项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadItem {
    /// 候选下载地址，**按优先级排列**（靠前的先试）；至少一个。
    ///
    /// 可以直接给固定列表，也可以由 [`DownloadItem::from_source`] 从「一个地址 + 镜像」
    /// 展开。
    pub urls: Vec<String>,
    /// 目标文件路径。
    pub save_to: PathBuf,
    /// 期望的校验值（md5 / sha1 / sha256）；给了就必须一致。
    pub checksum: Option<Checksum>,
    /// 期望的大小；用于分块判断，也作为没有校验值时的完整性依据。
    pub size: Option<u64>,
    /// 进度里显示的名字，默认取文件名。
    pub name: String,
    /// 附加请求头（例如 CurseForge 文件下载的 `x-api-key`）。
    ///
    /// 所有候选地址以及重定向后的请求都会携带。
    pub headers: HeaderMap,
}

impl DownloadItem {
    /// 用**候选地址列表**构造（顺序即优先级）。候选为空时下载会直接报错。
    pub fn new(urls: impl IntoIterator<Item = String>, save_to: impl Into<PathBuf>) -> Self {
        let save_to = save_to.into();
        let name = save_to
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| save_to.to_string_lossy().into_owned());
        Self {
            urls: urls.into_iter().collect(),
            save_to,
            checksum: None,
            size: None,
            name,
            headers: HeaderMap::new(),
        }
    }

    /// 用**一个地址 + 镜像配置**构造：先按 [`Source::candidates`] 展开成候选列表。
    ///
    /// 不可镜像时列表里只有原地址。
    pub fn from_source(url: impl AsRef<str>, save_to: impl Into<PathBuf>, source: &Source) -> Self {
        Self::new(source.candidates(url), save_to)
    }

    /// 指定校验值（算法随 [`Checksum`]）。
    pub fn with_checksum(mut self, checksum: Option<Checksum>) -> Self {
        self.checksum = checksum;
        self
    }

    /// 指定 sha1（Minecraft 文档里给的就是这个）。
    pub fn with_sha1(mut self, hex: Option<impl Into<String>>) -> Self {
        self.checksum = hex.map(Checksum::sha1);
        self
    }

    /// 指定 sha256。
    pub fn with_sha256(mut self, hex: Option<impl Into<String>>) -> Self {
        self.checksum = hex.map(Checksum::sha256);
        self
    }

    /// 指定 md5。
    pub fn with_md5(mut self, hex: Option<impl Into<String>>) -> Self {
        self.checksum = hex.map(Checksum::md5);
        self
    }

    pub fn with_size(mut self, size: Option<u64>) -> Self {
        self.size = size;
        self
    }

    pub fn named(mut self, name: impl Into<String>) -> Self {
        self.name = name.into();
        self
    }

    /// 加一个请求头；名字或值不合法时报错。
    pub fn with_header(mut self, name: &str, value: &str) -> Result<Self> {
        let header_name = HeaderName::from_bytes(name.as_bytes())
            .with_context(|| format!("请求头名字不合法：{name}"))?;
        let header_value =
            HeaderValue::from_str(value).with_context(|| format!("请求头 {name} 的值不合法"))?;
        self.headers.insert(header_name, header_value);
        Ok(self)
    }

    /// 临时文件路径：全部下载并校验通过之后才改名成 [`DownloadItem::save_to`]。
    pub fn part_path(&self) -> PathBuf {
        let file_name = self
            .save_to
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "download".to_string());
        self.save_to.with_file_name(format!("{file_name}.part"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::HashAlgorithm;
    use dmcl_mirror::{FetchOptions, MirrorPolicy, MirrorSet, UrlGroup};

    #[test]
    fn a_single_url_is_expanded_into_candidates() {
        let source = Source::new(
            FetchOptions::default(),
            MirrorSet::new(vec![UrlGroup::new(
                ["https://official.example".to_string()],
                ["https://mirror.example".to_string()],
            )]),
            MirrorPolicy::MirrorFirst,
        );

        let item = DownloadItem::from_source("https://official.example/a.jar", "a.jar", &source);
        assert_eq!(
            item.urls,
            vec![
                "https://mirror.example/a.jar".to_string(),
                "https://official.example/a.jar".to_string(),
            ]
        );
        assert_eq!(item.name, "a.jar");
    }

    #[test]
    fn checksums_can_be_attached_with_any_algorithm() {
        let hex = "ab".repeat(20);
        let item = DownloadItem::new(["u".to_string()], "/tmp/a")
            .with_sha1(Some(hex.clone()))
            .with_size(Some(1));
        let checksum = item.checksum.as_ref().unwrap();
        assert_eq!(checksum.algorithm(), HashAlgorithm::Sha1);
        assert_eq!(checksum.hex(), hex);

        let item =
            DownloadItem::new(["u".to_string()], "/tmp/a").with_sha256(Some("cd".repeat(32)));
        assert_eq!(
            item.checksum.as_ref().unwrap().algorithm(),
            HashAlgorithm::Sha256
        );

        let item = DownloadItem::new(["u".to_string()], "/tmp/a").with_md5(Some("ef".repeat(16)));
        assert_eq!(
            item.checksum.as_ref().unwrap().algorithm(),
            HashAlgorithm::Md5
        );

        // 显式传入 None 表示"不做校验"
        assert!(
            DownloadItem::new(["u".to_string()], "/tmp/a")
                .with_sha1(None::<String>)
                .checksum
                .is_none()
        );
    }
}
