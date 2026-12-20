//! 带重试的取数层。
//!
//! 调用方把候选地址按优先级排好传进来；这里负责：
//!
//! * 候选轮转与每个源的冷却时间：服务器要求短等待（≤ [`SHORT_RETRY_WAIT`]）就等完
//!   继续用同一个源，否则换下一个；换走的源在冷却结束前不会被重试，冷却还很久就直接放弃；
//! * 429 / 5xx / 网络错误按指数退避重试，429 优先遵循 `Retry-After`
//!   （bmclapi 的 `retry-after-short` 作为兜底）；
//! * 非 2xx 响应带上状态码与 URL，方便上层定位；请求自带条件验证头时，
//!   `304 Not Modified` 作为成功响应返回。

use std::fmt;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use serde::de::DeserializeOwned;

/// 默认 User-Agent，未显式设置时使用。
pub const DEFAULT_USER_AGENT: &str = concat!("dmcl/", env!("CARGO_PKG_VERSION"));

/// 单个请求默认的重试次数（不含第一次尝试）。
const DEFAULT_MAX_RETRIES: u32 = 3;
/// 第 1 次重试的基础等待时间。
const DEFAULT_RETRY_BASE_DELAY: Duration = Duration::from_secs(1);
/// 指数退避的上限。
const DEFAULT_RETRY_MAX_DELAY: Duration = Duration::from_mins(1);
/// 服务器要求等待的上限：`Retry-After` 再大也不真的睡那么久。
const MAX_RETRY_AFTER: Duration = Duration::from_mins(5);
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
#[derive(Debug, Clone)]
pub struct RequestOptions {
    /// 请求方法；默认 GET。
    pub method: reqwest::Method,
    /// 额外请求头，例如 CurseForge 的 `x-api-key`。
    pub headers: reqwest::header::HeaderMap,
    /// 请求体；`post_json` 同时把方法设为 POST 并按 `application/json` 发送。
    pub body: Option<Vec<u8>>,
    /// 为 true 时本次请求完全绕过响应缓存（只允许由 `without_cache` 设置）。
    pub(crate) bypass_cache: bool,
}

impl Default for RequestOptions {
    fn default() -> Self {
        Self {
            method: reqwest::Method::GET,
            headers: reqwest::header::HeaderMap::new(),
            body: None,
            bypass_cache: false,
        }
    }
}

impl RequestOptions {
    /// 以 JSON body 发起 POST。
    pub fn post_json<T: serde::Serialize>(body: &T) -> Result<Self> {
        Ok(Self {
            method: reqwest::Method::POST,
            body: Some(serde_json::to_vec(body)?),
            ..Self::default()
        })
    }

    /// 以 HEAD 发起请求；无正文，GET 与 HEAD 默认都允许走响应缓存。
    pub fn head() -> Self {
        Self {
            method: reqwest::Method::HEAD,
            ..Self::default()
        }
    }

    /// 本次请求绕过响应缓存：不读、不写也不更新缓存，直接取网络响应。
    pub fn without_cache(mut self) -> Self {
        self.bypass_cache = true;
        self
    }

    /// 当前请求是否允许经过响应缓存：仅未绕过缓存的 GET / HEAD。
    pub(crate) fn cacheable(&self) -> bool {
        !self.bypass_cache && matches!(self.method, reqwest::Method::GET | reqwest::Method::HEAD)
    }

    /// `remember_json` 只允许未绕过缓存的 GET 请求写入。
    pub(crate) fn rememberable(&self) -> bool {
        !self.bypass_cache && self.method == reqwest::Method::GET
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
#[derive(Debug, Clone)]
pub struct Fetched {
    /// 响应状态码。
    pub status: reqwest::StatusCode,
    pub headers: reqwest::header::HeaderMap,
    pub text: String,
}

impl Fetched {
    pub fn json<T: DeserializeOwned>(&self) -> Result<T> {
        serde_json::from_str(&self.text).context("无法解析响应 JSON")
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

    /// 取一份 JSON：按候选顺序发请求并反序列化。
    pub async fn fetch_json<T: DeserializeOwned>(&self, candidates: &[String]) -> Result<T> {
        self.fetch_with(candidates, &RequestOptions::default())
            .await?
            .json()
    }

    /// 按候选顺序发一次请求，带回状态、响应头与正文。
    ///
    /// `request.method` 决定请求方法；重试和退避对各方法一视同仁。请求自带条件验证头时，
    /// 服务器的 `304 Not Modified` 作为成功响应返回，供缓存层合并旧响应。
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
        let mut rotation = CandidateRotation::new(candidates.len());
        for attempt in 1..=attempts {
            // 轮转回一个还在冷却的源时，冷却不久就等够再试，太久就直接放弃。
            if let Some(delay) = rotation.cooldown() {
                if delay > SHORT_RETRY_WAIT {
                    last = last.map(|error| {
                        error.context(format!("候选地址仍在冷却（还需 {} 秒）", delay.as_secs()))
                    });
                    break;
                }
                tokio::time::sleep(delay).await;
            }
            let candidate = &candidates[rotation.cursor()];
            match self.fetch_one(candidate, request).await {
                Ok(fetched) => return Ok(fetched),
                Err(err) => {
                    let retry_after = err
                        .downcast_ref::<HttpStatusError>()
                        .and_then(|error| error.retry_after);
                    let is_status_error = err.downcast_ref::<HttpStatusError>().is_some();
                    // HTTP 状态错误自己已经带上 URL，不再重复包一层候选地址。
                    last = Some(if is_status_error {
                        err
                    } else {
                        err.context(format!("从 {candidate} 取数失败"))
                    });
                    if attempt == attempts {
                        break;
                    }
                    rotation.failed(
                        attempt,
                        retry_after,
                        self.options.retry_base_delay,
                        self.options.retry_max_delay,
                    );
                }
            }
        }
        Err(last.unwrap_or_else(|| anyhow!("取数失败")))
    }

    /// 单次请求（响应体按 UTF-8 文本返回）；重试由 [`Fetcher::fetch_with`] 负责。
    async fn fetch_one(&self, url: &str, request: &RequestOptions) -> Result<Fetched> {
        let mut builder = self.client.request(request.method.clone(), url);
        if request.body.is_some() {
            builder = builder.header(reqwest::header::CONTENT_TYPE, "application/json");
        }
        builder = builder.headers(request.headers.clone());
        if let Some(body) = &request.body {
            builder = builder.body(body.clone());
        }

        // 调用方会给非 HTTP 状态错误包上候选 URL，这里去掉 reqwest 自带的 URL，
        // 避免同一条错误里出现两遍地址。
        let response = builder
            .send()
            .await
            .map_err(|err| anyhow::Error::new(err.without_url()))?;
        if response.status() == reqwest::StatusCode::NOT_MODIFIED
            && has_conditional_headers(&request.headers)
        {
            return Ok(Fetched {
                status: response.status(),
                headers: response.headers().clone(),
                text: String::new(),
            });
        }
        let response = ensure_success(response, url)?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response
            .bytes()
            .await
            .map_err(|err| anyhow::Error::new(err.without_url()))?;
        let text = String::from_utf8(bytes.to_vec()).context("响应不是合法 UTF-8")?;
        Ok(Fetched {
            status,
            headers,
            text,
        })
    }
}

fn has_conditional_headers(headers: &reqwest::header::HeaderMap) -> bool {
    headers.contains_key(reqwest::header::IF_NONE_MATCH)
        || headers.contains_key(reqwest::header::IF_MODIFIED_SINCE)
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
/// 标准头 `Retry-After` 优先；bmclapi 的 429 不给标准头，只给
/// `retry-after-short`（同样是剩余秒数），仅对 429 作为兜底。
fn retry_after(response: &reqwest::Response) -> Option<Duration> {
    let parse = |name: &str| {
        response
            .headers()
            .get(name)?
            .to_str()
            .ok()?
            .trim()
            .parse::<u64>()
            .ok()
    };
    let seconds = parse(reqwest::header::RETRY_AFTER.as_str()).or_else(|| {
        (response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS)
            .then(|| parse("retry-after-short"))
            .flatten()
    });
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

/// 服务器要求的等待不超过这个值就等它，超过就换源或放弃。
///
/// 换源要重新建连，通常比等几秒更贵；但等太久不如直接试别的源，也避免界面静默卡住。
pub const SHORT_RETRY_WAIT: Duration = Duration::from_secs(5);

/// 一次失败之后，下一次尝试用哪个源。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryTarget {
    /// 留在当前源：先等它的冷却结束。
    Same,
    /// 换到轮转中的下一个源。
    Next,
}

/// 候选地址的重试轮转。
///
/// 记住每个源的冷却截止时间：换走的源不会被提前重试，轮转回来时如果还没到点，
/// 调用方先查到剩余冷却再决定等还是放弃。
pub struct CandidateRotation {
    cursor: usize,
    cooldown: Vec<Option<tokio::time::Instant>>,
}

impl CandidateRotation {
    pub fn new(len: usize) -> Self {
        Self {
            cursor: 0,
            cooldown: vec![None; len],
        }
    }

    /// 当前候选下标。
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// 当前候选还要冷却多久；`None` 表示可以立刻请求。
    pub fn cooldown(&self) -> Option<Duration> {
        let now = tokio::time::Instant::now();
        self.cooldown[self.cursor]
            .filter(|until| *until > now)
            .map(|until| until - now)
    }

    /// 记录一次失败，决定下一次用哪个源。
    ///
    /// 服务器给了明确的短等待（例如限流一秒）就留在同一个源；其它情况（等待太长、
    /// 网络错误、5xx）换下一个源，把时间花在还能用的源上。
    pub fn failed(
        &mut self,
        attempt: u32,
        retry_after: Option<Duration>,
        base: Duration,
        max: Duration,
    ) -> RetryTarget {
        let delay = retry_after
            .map(|delay| delay.min(MAX_RETRY_AFTER))
            .unwrap_or_else(|| retry_delay(attempt, base, max));
        self.cooldown[self.cursor] = Some(tokio::time::Instant::now() + delay);

        if retry_after.is_some_and(|delay| delay <= SHORT_RETRY_WAIT) {
            RetryTarget::Same
        } else {
            self.cursor = (self.cursor + 1) % self.cooldown.len();
            RetryTarget::Next
        }
    }
}

/// 第 `attempt` 次重试（从 1 开始）的指数退避等待时间。
fn retry_delay(attempt: u32, base: Duration, max: Duration) -> Duration {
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
        let base = Duration::from_millis(100);
        let max = Duration::from_millis(500);
        assert_eq!(retry_delay(1, base, max), Duration::from_millis(100));
        assert_eq!(retry_delay(2, base, max), Duration::from_millis(200));
        assert_eq!(retry_delay(3, base, max), Duration::from_millis(400));
        assert_eq!(retry_delay(4, base, max), Duration::from_millis(500));
        assert_eq!(retry_delay(u32::MAX, base, max), Duration::from_millis(500));
    }

    /// 测试里的退避不参与判断，只求不拖慢用例。
    const NO_BACKOFF: Duration = Duration::from_millis(1);

    #[test]
    fn short_rate_limits_stay_on_the_same_candidate() {
        let mut rotation = CandidateRotation::new(2);
        assert_eq!(
            rotation.failed(1, Some(Duration::from_secs(1)), NO_BACKOFF, NO_BACKOFF),
            RetryTarget::Same
        );
        assert_eq!(rotation.cursor(), 0);
        assert!(rotation.cooldown().is_some());
    }

    #[test]
    fn long_rate_limits_move_to_the_next_candidate() {
        let mut rotation = CandidateRotation::new(2);
        assert_eq!(
            rotation.failed(1, Some(Duration::from_secs(30)), NO_BACKOFF, NO_BACKOFF),
            RetryTarget::Next
        );
        assert_eq!(rotation.cursor(), 1);
        assert_eq!(rotation.cooldown(), None);
    }

    #[test]
    fn rotating_back_to_a_cooling_candidate_reports_the_remaining_wait() {
        let mut rotation = CandidateRotation::new(2);
        // A 被限流 30 秒，换到 B；B 网络错误后又轮转回 A。
        rotation.failed(1, Some(Duration::from_secs(30)), NO_BACKOFF, NO_BACKOFF);
        rotation.failed(2, None, NO_BACKOFF, NO_BACKOFF);
        assert_eq!(rotation.cursor(), 0);
        let remaining = rotation.cooldown().unwrap();
        assert!(remaining > Duration::from_secs(25), "{remaining:?}");
        assert!(remaining <= Duration::from_secs(30), "{remaining:?}");
    }
}
