//! 带重试的取数层。
//!
//! 调用方把候选地址按优先级排好传进来；这里负责：
//!
//! * 第 n 次尝试轮换一个候选（A B A …）；
//! * 429 / 5xx / 网络错误按指数退避重试，429 优先遵循 `Retry-After`
//!   （bmclapi 的 `x-ratelimit-reset-short` 作为兜底）；
//! * 非 2xx 响应带上状态码与 URL，方便上层定位。

use std::fmt;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use serde::de::DeserializeOwned;

/// 默认 User-Agent，未显式设置时使用。
pub const DEFAULT_USER_AGENT: &str = concat!("dmcl/", env!("CARGO_PKG_VERSION"));

/// 单个请求默认的重试次数（不含第一次尝试）。
const DEFAULT_MAX_RETRIES: u32 = 3;
/// 第 1 次重试的基础等待时间。
const DEFAULT_RETRY_BASE_DELAY: Duration = Duration::from_secs(1);
/// 指数退避的上限。
const DEFAULT_RETRY_MAX_DELAY: Duration = Duration::from_secs(60);
/// 服务器要求等待的上限：`Retry-After` 再大也不真的睡那么久。
pub const MAX_RETRY_AFTER: Duration = Duration::from_secs(300);
/// 建立连接的超时。
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// 两次读取之间的空闲超时。
const DEFAULT_READ_TIMEOUT: Duration = Duration::from_secs(30);

/// 取数配置。
#[derive(Debug, Clone)]
pub struct FetchOptions {
    /// 请求的 User-Agent。
    pub user_agent: String,
    /// 单次请求失败后最多重试几次（不含第一次尝试）。
    pub max_retries: u32,
    /// 第 1 次重试的基础等待时间；之后每次翻倍。
    pub retry_base_delay: Duration,
    /// 指数退避的等待上限。
    pub retry_max_delay: Duration,
    /// 建立连接的超时。
    pub connect_timeout: Duration,
    /// 两次读取之间的空闲超时。
    pub read_timeout: Duration,
}

impl Default for FetchOptions {
    fn default() -> Self {
        Self {
            user_agent: DEFAULT_USER_AGENT.to_string(),
            max_retries: DEFAULT_MAX_RETRIES,
            retry_base_delay: DEFAULT_RETRY_BASE_DELAY,
            retry_max_delay: DEFAULT_RETRY_MAX_DELAY,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            read_timeout: DEFAULT_READ_TIMEOUT,
        }
    }
}

/// 单次请求的额外参数。
#[derive(Debug, Clone, Default)]
pub struct RequestOptions {
    /// 额外请求头，例如 CurseForge 的 `x-api-key`。
    pub headers: reqwest::header::HeaderMap,
    /// 非空时改用 POST，并按 `application/json` 发送。
    pub body: Option<Vec<u8>>,
}

impl RequestOptions {
    /// 以 JSON body 发起 POST。
    pub fn post_json<T: serde::Serialize>(body: &T) -> Result<Self> {
        Ok(Self {
            headers: reqwest::header::HeaderMap::new(),
            body: Some(serde_json::to_vec(body)?),
        })
    }

    /// 加上一个请求头；名字或值不合法时报错。
    pub fn with_header(mut self, name: &str, value: &str) -> Result<Self> {
        let name = reqwest::header::HeaderName::from_bytes(name.as_bytes())
            .with_context(|| format!("请求头名字不合法：{name}"))?;
        let header = reqwest::header::HeaderValue::from_str(value)
            .with_context(|| format!("请求头 {name} 的值不合法"))?;
        self.headers.insert(name, header);
        Ok(self)
    }
}

/// 一次成功取数的结果。
#[derive(Debug)]
pub struct Fetched {
    /// 真正成功的候选地址。
    pub url: String,
    pub headers: reqwest::header::HeaderMap,
    pub text: String,
}

impl Fetched {
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_str(&self.text).with_context(|| format!("解析 {} 的 JSON 失败", self.url))
    }
}

/// 复用连接池的 HTTP 取数器。
#[derive(Debug, Clone)]
pub struct Fetcher {
    client: reqwest::Client,
    options: FetchOptions,
}

impl Fetcher {
    pub fn new(options: FetchOptions) -> Self {
        let client = build_client(&options);
        Self { client, options }
    }

    /// 复用的 http 客户端（连接池 / keep-alive）。
    pub fn client(&self) -> &reqwest::Client {
        &self.client
    }

    pub fn options(&self) -> &FetchOptions {
        &self.options
    }

    /// 按候选顺序取一份文本：第 n 次尝试轮换一个候选（A B A …），第一个成功的响应体
    /// （UTF-8 文本）即返回。
    pub async fn fetch_text(&self, candidates: &[String]) -> Result<String> {
        Ok(self
            .fetch_with(candidates, &RequestOptions::default())
            .await?
            .text)
    }

    /// 取一份 JSON：`fetch_text` + 反序列化。
    pub async fn fetch_json<T: DeserializeOwned>(&self, candidates: &[String]) -> Result<T> {
        self.fetch_with(candidates, &RequestOptions::default())
            .await?
            .json()
    }

    /// 按候选顺序发一次请求，带回响应头与正文。
    ///
    /// `request` 带 body 时改用 POST；重试和退避对两种方法一视同仁。
    pub async fn fetch_with(
        &self,
        candidates: &[String],
        request: &RequestOptions,
    ) -> Result<Fetched> {
        if candidates.is_empty() {
            return Err(anyhow!("没有可用的下载地址"));
        }

        let mut last: Option<anyhow::Error> = None;
        let attempts = self.options.max_retries.saturating_add(1);
        for attempt in 1..=attempts {
            let candidate = &candidates[candidate_index(candidates.len(), attempt)];
            match self.fetch_one(candidate, request).await {
                Ok(fetched) => return Ok(fetched),
                Err(err) => {
                    // 429 等限流响应会给出明确的等待时间，优先照它等；
                    // 其它错误按指数退避，避免所有请求同时重试把源打满。
                    let retry_after = err
                        .downcast_ref::<HttpStatusError>()
                        .and_then(|error| error.retry_after);
                    last = Some(err.context(format!("从 {candidate} 取数失败")));
                    if attempt == attempts {
                        break;
                    }
                    let delay = retry_after
                        .map(|delay| delay.min(MAX_RETRY_AFTER))
                        .unwrap_or_else(|| self.retry_delay(attempt));
                    tokio::time::sleep(delay).await;
                }
            }
        }
        Err(last.unwrap_or_else(|| anyhow!("取数失败")))
    }

    /// 第 `retry` 次重试（从 1 开始）的指数退避等待时间。
    fn retry_delay(&self, retry: u32) -> Duration {
        retry_delay(
            retry,
            self.options.retry_base_delay,
            self.options.retry_max_delay,
        )
    }

    /// 单次请求（响应体按 UTF-8 文本返回）；重试由 [`Fetcher::fetch_with`] 负责。
    async fn fetch_one(&self, url: &str, request: &RequestOptions) -> Result<Fetched> {
        let mut builder = match request.body {
            Some(_) => self.client.post(url),
            None => self.client.get(url),
        };
        if request.body.is_some() {
            builder = builder.header(reqwest::header::CONTENT_TYPE, "application/json");
        }
        builder = builder.headers(request.headers.clone());
        if let Some(body) = &request.body {
            builder = builder.body(body.clone());
        }

        let response = ensure_success(builder.send().await?, url)?;
        let headers = response.headers().clone();
        let bytes = response.bytes().await?;
        let text = String::from_utf8(bytes.to_vec())
            .with_context(|| format!("{url} 的响应不是合法 UTF-8"))?;
        Ok(Fetched {
            url: url.to_string(),
            headers,
            text,
        })
    }
}

/// 非 2xx 响应转成错误；429 等限流响应带上服务器要求的等待时间。
///
/// 下载任务也用它把非 2xx 响应统一成 [`HttpStatusError`]，从而复用同一套重试判断。
pub fn ensure_success(response: reqwest::Response, url: &str) -> Result<reqwest::Response> {
    if response.status().is_success() {
        return Ok(response);
    }
    let status = response.status();
    let retry_after = retry_after(&response);
    Err(anyhow::Error::new(HttpStatusError {
        url: url.to_string(),
        status,
        retry_after,
    }))
}

/// 从响应头里取建议的重试等待时间。
///
/// 标准头 `Retry-After` 支持秒数；bmclapi 的 429 只给
/// `x-ratelimit-reset-short`（同样是秒数），作为兜底。
pub fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    let parse = |header: Option<&reqwest::header::HeaderValue>| {
        header?.to_str().ok()?.trim().parse::<u64>().ok()
    };
    let header = response.headers().get(reqwest::header::RETRY_AFTER);
    let mut seconds = parse(header);
    if seconds.is_none() && response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS {
        seconds = parse(response.headers().get("x-ratelimit-reset-short"));
    }
    seconds.map(Duration::from_secs)
}

/// 非 2xx 响应；`retry_after` 来自 [`retry_after`]。
#[derive(Debug)]
pub struct HttpStatusError {
    pub url: String,
    pub status: reqwest::StatusCode,
    pub retry_after: Option<Duration>,
}

impl fmt::Display for HttpStatusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "服务器返回 {}（{}）", self.status, self.url)
    }
}

impl std::error::Error for HttpStatusError {}

/// 候选轮换：第 `attempt` 次（从 1 开始）用第几个候选（A B A …）。
pub fn candidate_index(len: usize, attempt: u32) -> usize {
    (attempt.saturating_sub(1) as usize) % len
}

/// 第 `attempt` 次重试（从 1 开始）的指数退避等待时间。
pub fn retry_delay(attempt: u32, base: Duration, max: Duration) -> Duration {
    let factor = 1u32 << attempt.saturating_sub(1).min(31);
    base.saturating_mul(factor).min(max)
}

fn build_client(options: &FetchOptions) -> reqwest::Client {
    // 配置里只有 UA 和超时，构建失败只可能是 TLS 后端无法初始化 —— 那种情况下
    // 任何取数都做不了，直接暴露出来，不要静默退化成没有超时的默认客户端。
    reqwest::Client::builder()
        .user_agent(&options.user_agent)
        .connect_timeout(options.connect_timeout)
        .read_timeout(options.read_timeout)
        .build()
        .expect("无法初始化 HTTP 客户端")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_delays_grow_exponentially_and_stop_at_the_cap() {
        let fetcher = Fetcher::new(FetchOptions {
            retry_base_delay: Duration::from_millis(100),
            retry_max_delay: Duration::from_millis(500),
            ..FetchOptions::default()
        });
        assert_eq!(fetcher.retry_delay(1), Duration::from_millis(100));
        assert_eq!(fetcher.retry_delay(2), Duration::from_millis(200));
        assert_eq!(fetcher.retry_delay(3), Duration::from_millis(400));
        assert_eq!(fetcher.retry_delay(4), Duration::from_millis(500));
        assert_eq!(fetcher.retry_delay(u32::MAX), Duration::from_millis(500));
    }

    #[test]
    fn candidates_rotate_across_attempts() {
        assert_eq!(candidate_index(2, 1), 0);
        assert_eq!(candidate_index(2, 2), 1);
        assert_eq!(candidate_index(2, 3), 0);
        assert_eq!(candidate_index(1, 7), 0);
    }
}
