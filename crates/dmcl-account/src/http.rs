//! 访问 Microsoft / Xbox / Minecraft 服务时共用的 HTTP 客户端。

use std::sync::LazyLock;
use std::time::Duration;

/// 访问外部服务时的 User-Agent。
///
/// 账户 crate 不依赖 `dmcl-launch`，因此在这里用 workspace 版本单独拼；与启动器自身的
/// `dmcl/{version}` 保持一致。
const USER_AGENT: &str = concat!("dmcl/", env!("CARGO_PKG_VERSION"));

/// 全 crate 共用的 HTTP 客户端，复用连接池并避免每次登录 / 刷新都重新初始化 TLS。
static CLIENT: LazyLock<reqwest::Client> = LazyLock::new(|| {
    reqwest::Client::builder()
        .user_agent(USER_AGENT)
        .timeout(Duration::from_secs(30))
        .build()
        .expect("创建访问外部服务的 HTTP 客户端失败")
});

pub(crate) fn client() -> reqwest::Client {
    CLIENT.clone()
}
