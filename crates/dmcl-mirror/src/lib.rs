//! 通用镜像策略与取数层。
//!
//! 这个 crate 负责四件事：
//!
//! 1. **镜像策略** —— [`MirrorPolicy`] 决定官方源放在候选的最前、最后还是只留官方；
//! 2. **地址分组** —— [`UrlGroup`] 把一个官方 base 与它的镜像 base 归成一组；
//! 3. **取数** —— [`Fetcher`] 按候选顺序发请求，负责重试、指数退避与限流响应；
//! 4. **组合** —— [`Source`] 把分组表、策略与取数客户端绑在一起，供上层直接使用。
//!
//! 它不认识 Minecraft、Modrinth 或 CurseForge：有哪些 base、哪些 base 等价，都由调用方
//! 构造 [`MirrorSet`] 时传入。调用方只在构造时传一次，之后一直复用。

pub mod fetch;
pub mod mirror;
pub mod source;

pub use fetch::{
    CandidateRotation, DEFAULT_USER_AGENT, FetchOptions, Fetched, Fetcher, HttpStatusError,
    RequestOptions, RetryTarget, SHORT_RETRY_WAIT, ensure_success,
};
pub use mirror::{MirrorPolicy, MirrorSet, UrlGroup};
pub use source::Source;
