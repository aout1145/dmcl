//! 镜像集、策略与取数的组合。
//!
//! [`Source`] 把调用方构造好的 [`MirrorSet`] 与 [`FetchOptions`] 绑在一起，保证每次取数
//! 都用同一套根表、镜像顺序与策略。它自己仍然不认识任何具体平台。

use anyhow::Result;
use serde::de::DeserializeOwned;

use crate::fetch::{FetchOptions, Fetched, Fetcher, RequestOptions};
use crate::mirror::{MirrorPolicy, MirrorSet};

/// 一组镜像 + 取数客户端。
#[derive(Debug, Clone)]
pub struct Source {
    fetcher: Fetcher,
    mirror_set: MirrorSet,
    policy: MirrorPolicy,
}

impl Source {
    pub fn new(fetch: FetchOptions, mirror_set: MirrorSet, policy: MirrorPolicy) -> Self {
        Self {
            fetcher: Fetcher::new(fetch),
            mirror_set,
            policy,
        }
    }

    /// 单次请求失败后最多重试几次（不含第一次尝试）。
    pub fn with_max_retries(self, retries: u32) -> Self {
        self.update_options(|options| options.max_retries = retries)
    }

    /// 设置指数退避：第 1 次重试等 `base`，之后翻倍，最长不超过 `max`。
    ///
    /// 服务器返回 `Retry-After` 时以响应头为准，不使用这里的退避。
    pub fn with_retry_delay(self, base: std::time::Duration, max: std::time::Duration) -> Self {
        self.update_options(|options| {
            options.retry_base_delay = base;
            options.retry_max_delay = max;
        })
    }

    pub fn client(&self) -> &reqwest::Client {
        self.fetcher.client()
    }

    pub fn mirror_set(&self) -> &MirrorSet {
        &self.mirror_set
    }

    /// 按镜像策略展开成候选链接（保序去重）。
    pub fn candidates(&self, url: impl AsRef<str>) -> Vec<String> {
        self.mirror_set.candidates(self.policy, url.as_ref())
    }

    /// 按候选顺序发一次请求，带回响应头与正文。
    pub async fn fetch(&self, url: &str, request: &RequestOptions) -> Result<Fetched> {
        let candidates = self.candidates(url);
        self.fetcher.fetch_with(&candidates, request).await
    }

    /// 按候选顺序取一份文本。
    pub async fn fetch_meta(&self, url: &str) -> Result<String> {
        let candidates = self.candidates(url);
        self.fetcher.fetch_text(&candidates).await
    }

    /// 按候选顺序取一份 JSON。
    pub async fn fetch_json<T: DeserializeOwned>(&self, url: &str) -> Result<T> {
        let candidates = self.candidates(url);
        self.fetcher.fetch_json(&candidates).await
    }

    fn update_options(self, update: impl FnOnce(&mut FetchOptions)) -> Self {
        let mut options = self.fetcher.options().clone();
        update(&mut options);
        Self {
            fetcher: Fetcher::new(options),
            mirror_set: self.mirror_set,
            policy: self.policy,
        }
    }
}
