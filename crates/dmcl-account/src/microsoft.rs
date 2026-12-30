//! 微软账户：设备代码登录、refresh token 刷新，以及 Xbox / Minecraft 会话。
//!
//! 登录分两段：
//!
//! * [`device_code_login`] 是交互式授权，只在交互式登录场景里调用：展示一次性代码，
//!   轮询 Microsoft 登录服务，成功后再换 Xbox / Minecraft 会话；
//! * [`MicrosoftAccountSource`] 是启动链使用的账户源：读取持久化的凭据（uuid +
//!   refresh token + 可选 Minecraft 会话缓存），不会在启动游戏时突然要求用户去浏览器授权。
//!
//! Minecraft access token 还在有效期内时，启动只用它刷新一次档案；缓存过期或被服务端
//! 拒绝时再回退到完整刷新。凭据怎么存由调用方通过 [`RefreshTokenStore`] 决定；这个
//! crate 不直接依赖系统钥匙串，测试与无桌面环境也能换成内存实现。

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow};
use serde::{Deserialize, Serialize};

use crate::account::{Account, AccountSource};
use crate::http;

/// 编译时嵌入的 Microsoft Entra 公共客户端 ID。
///
/// 构建时设置环境变量 `DMCL_MICROSOFT_CLIENT_ID`。未设置时仍可编译，只是微软登录
/// 会返回一条说明怎么重新构建的错误。
pub const CLIENT_ID: Option<&str> = option_env!("DMCL_MICROSOFT_CLIENT_ID");

const DEVICE_CODE_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode";
const TOKEN_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/token";
const SCOPE: &str = "XboxLive.signin offline_access";
const XBOX_LIVE_URL: &str = "https://user.auth.xboxlive.com/user/authenticate";
const XSTS_URL: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
/// 换 Minecraft 登录用的 XSTS token；这个 RelyingParty 的响应不保证带 `xid`。
const MINECRAFT_XSTS_RELYING_PARTY: &str = "rp://api.minecraftservices.com/";
/// 只用来取 XUID（`xid`），这个 RelyingParty 的响应才带。
const XBOX_LIVE_XSTS_RELYING_PARTY: &str = "http://xboxlive.com";
const MINECRAFT_LOGIN_URL: &str =
    "https://api.minecraftservices.com/authentication/login_with_xbox";
const MINECRAFT_PROFILE_URL: &str = "https://api.minecraftservices.com/minecraft/profile";
/// Minecraft 登录响应没给 `expires_in` 时按一小时缓存；估算偏差会由 401 回退兜底。
const DEFAULT_MINECRAFT_TOKEN_LIFETIME_SECS: u64 = 60 * 60;
/// 缓存过期前留出的余量，避免启动过程中 token 刚好失效。
const CACHED_SESSION_MARGIN_SECS: u64 = 5 * 60;

/// 设备代码流要展示给用户的信息。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceCodePrompt {
    /// 用户在验证页面输入的短代码。
    pub user_code: String,
    /// 验证页面地址。
    pub verification_uri: String,
    /// 代码有效期（秒）。
    pub expires_in: u64,
}

/// 由调用方决定怎么把设备代码登录的进展告诉用户。
pub trait DeviceCodePresenter: Send + Sync {
    /// 设备代码就绪，需要展示给用户。
    fn present(&self, prompt: &DeviceCodePrompt);
    /// 浏览器授权已完成；接下来要换取 Xbox / Minecraft 会话，可能还需要等待。
    fn authorized(&self);
}

/// 一次交互式设备代码登录的结果。
#[derive(Clone)]
pub struct DeviceCodeLogin {
    /// 可启动的账户快照。
    pub account: Account,
    /// 需要由调用方保存的凭据；下一次启动靠它静默刷新。
    pub credential: StoredCredential,
}

impl std::fmt::Debug for DeviceCodeLogin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceCodeLogin")
            .field("account", &self.account)
            .field("credential", &"<已隐藏>")
            .finish()
    }
}

/// 缓存的 Minecraft 会话：有效期内启动只需刷新一次档案。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedMinecraftSession {
    /// `login_with_xbox` 换到的 Minecraft access token。
    pub access_token: String,
    /// Xbox User ID；完整刷新时从 XSTS 响应取得，缓存命中时直接复用。
    pub xuid: String,
    /// 到期时间（Unix 秒）。
    pub expires_at: u64,
}

impl CachedMinecraftSession {
    fn is_usable_at(&self, now: u64) -> bool {
        now.saturating_add(CACHED_SESSION_MARGIN_SECS) < self.expires_at
    }
}

/// 持久化的微软凭据。
///
/// 除了 refresh token 还记住它属于哪个 Minecraft 档案：账户键被删掉又复用给另一个
/// 微软账户时，靠 uuid 认出旧凭据，而不是静默登录成上一个账户。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredCredential {
    /// 该凭据对应的 Minecraft 档案 uuid。
    pub uuid: String,
    /// 用来换新会话的 refresh token。
    pub refresh_token: String,
    /// 上次完整刷新得到的 Minecraft 会话；缺失、过期或被服务端拒绝时重新完整刷新。
    pub cached_session: Option<CachedMinecraftSession>,
}

/// 微软凭据的持久化。
///
/// 应用层用系统钥匙串实现；测试或没有钥匙串的环境可以换成内存实现。
#[async_trait::async_trait]
pub trait RefreshTokenStore: Send + Sync {
    async fn load(&self) -> Result<Option<StoredCredential>>;
    async fn save(&self, credential: &StoredCredential) -> Result<()>;
}

/// 启动链使用的微软账户源：只做静默刷新。
///
/// `login` 与 `refresh` 的语义相同：读取持久化的凭据换一份新的 Minecraft 会话。
/// 没有凭据、凭据不属于配置里的档案或已失效时返回错误 —— 启动游戏不应该变成一次
/// 浏览器交互。
#[derive(Clone)]
pub struct MicrosoftAccountSource {
    name: String,
    uuid: String,
    store: Arc<dyn RefreshTokenStore>,
    http: reqwest::Client,
}

impl MicrosoftAccountSource {
    /// `name` 是配置里的账户键，用于日志和错误提示；`uuid` 是配置里记录的玩家
    /// uuid，用来确认钥匙串里的凭据属于同一个档案。
    pub fn new(
        name: impl Into<String>,
        uuid: impl Into<String>,
        store: Arc<dyn RefreshTokenStore>,
    ) -> Self {
        Self {
            name: name.into(),
            uuid: uuid.into(),
            store,
            http: http::client(),
        }
    }
}

/// 账户需要重新走交互式登录：没有持久化凭据，或者 refresh token 已失效。
#[derive(Debug)]
struct ReauthorizationRequired;

impl std::fmt::Display for ReauthorizationRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("需要重新登录")
    }
}

impl std::error::Error for ReauthorizationRequired {}

/// 判断刷新错误是否表示账户需要重新交互登录，调用方可以据此直接弹出登录流程。
pub fn requires_login(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.downcast_ref::<ReauthorizationRequired>().is_some())
}

impl MicrosoftAccountSource {
    async fn refresh_inner(&self, use_cache: bool) -> Result<Account> {
        let mut credential = self.store.load().await?;
        let credential = match &mut credential {
            Some(credential) if same_profile(&credential.uuid, &self.uuid) => credential,
            _ => {
                return Err(anyhow::Error::new(ReauthorizationRequired)
                    .context(format!("账户「{}」尚未登录", self.name)));
            }
        };

        if use_cache
            && let Some(cached) = credential
                .cached_session
                .as_ref()
                .filter(|session| session.is_usable_at(unix_now()))
        {
            match fetch_profile(&self.http, &cached.access_token).await {
                Ok(profile) => {
                    return Ok(Account {
                        username: profile.name,
                        uuid: profile.id,
                        access_token: cached.access_token.clone(),
                        user_type: "msa".to_string(),
                        xuid: cached.xuid.clone(),
                    });
                }
                // 缓存 token 被提前吊销或时钟偏差导致过期：继续走完整刷新。
                Err(ProfileError::Unauthorized) => {}
                Err(error) => return Err(error.into_anyhow()),
            }
        }

        let token = match exchange_refresh_token(&self.http, &credential.refresh_token).await {
            Ok(token) => token,
            Err(SessionError::InvalidGrant) => {
                return Err(anyhow::Error::new(ReauthorizationRequired)
                    .context(format!("账户「{}」的登录已过期", self.name)));
            }
            Err(SessionError::Other(err)) => return Err(err),
        };

        // Microsoft 会轮换 refresh token，旧的可能随即失效；先写回新凭据再继续
        // 换 Xbox / Minecraft 会话，避免后续步骤失败时丢掉新 token。会话缓存此时
        // 已失效，写回时一并清掉。
        let TokenResponse {
            access_token,
            refresh_token,
        } = token;
        if let Some(rotated) = refresh_token
            && rotated != credential.refresh_token
        {
            credential.refresh_token = rotated;
            credential.cached_session = None;
            self.store.save(credential).await?;
        }

        let session = authenticate_minecraft(&self.http, &access_token).await?;
        credential.cached_session = Some(CachedMinecraftSession {
            access_token: session.account.access_token.clone(),
            xuid: session.account.xuid.clone(),
            expires_at: session.expires_at,
        });
        // 缓存只是加速：写入失败不影响本次启动，下次重新完整刷新即可。
        let _ = self.store.save(credential).await;
        Ok(session.account)
    }
}

#[async_trait::async_trait]
impl AccountSource for MicrosoftAccountSource {
    fn name(&self) -> &str {
        &self.name
    }

    async fn login(&self) -> Result<Account> {
        self.refresh().await
    }

    async fn refresh(&self) -> Result<Account> {
        self.refresh_inner(true).await
    }

    async fn force_refresh(&self) -> Result<Account> {
        self.refresh_inner(false).await
    }
}

/// 判断两个 uuid 是否指向同一个档案：忽略大小写与连字符。
///
/// 配置里手写的 uuid 可能带连字符，而 Minecraft 档案接口返回的是 32 位无连字符形式。
fn same_profile(a: &str, b: &str) -> bool {
    fn normalize(uuid: &str) -> String {
        uuid.chars()
            .filter(|ch| *ch != '-')
            .flat_map(char::to_lowercase)
            .collect()
    }
    normalize(a) == normalize(b)
}

/// 走设备代码流完成一次微软登录。
///
/// 成功后返回账户快照与待持久化凭据。**保存凭据、写入配置由调用方负责**：
/// 账户键可能在拿到玩家名之后才能确定。
pub async fn device_code_login(presenter: &dyn DeviceCodePresenter) -> Result<DeviceCodeLogin> {
    let client_id = client_id()?;
    let client = http::client();

    let code = request_device_code(&client, client_id).await?;
    presenter.present(&DeviceCodePrompt {
        user_code: code.user_code.clone(),
        verification_uri: code.verification_uri.clone(),
        expires_in: code.expires_in,
    });

    let token = poll_device_code(&client, client_id, &code).await?;
    presenter.authorized();
    let refresh_token = token
        .refresh_token
        .ok_or_else(|| anyhow!("Microsoft 登录响应缺少 refresh token，无法保持登录状态"))?;
    let session = authenticate_minecraft(&client, &token.access_token).await?;
    let credential = StoredCredential {
        uuid: session.account.uuid.clone(),
        refresh_token,
        cached_session: Some(CachedMinecraftSession {
            access_token: session.account.access_token.clone(),
            xuid: session.account.xuid.clone(),
            expires_at: session.expires_at,
        }),
    };
    Ok(DeviceCodeLogin {
        account: session.account,
        credential,
    })
}

fn client_id() -> Result<&'static str> {
    CLIENT_ID.ok_or_else(|| {
        anyhow!(
            "当前构建没有内置 Microsoft 应用 ID。请在构建时设置 DMCL_MICROSOFT_CLIENT_ID 后重新编译，例如：\n  DMCL_MICROSOFT_CLIENT_ID=<client-id> cargo build --release"
        )
    })
}

// ---------------------------------------------------------------------------
// Microsoft 登录服务（OAuth 2.0 设备代码流）
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct DeviceCodeResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    #[serde(default = "default_poll_interval")]
    interval: u64,
}

fn default_poll_interval() -> u64 {
    5
}

#[derive(Debug, Deserialize)]
struct TokenResponse {
    access_token: String,
    #[serde(default)]
    refresh_token: Option<String>,
}

#[derive(Debug, Deserialize)]
struct OAuthError {
    error: String,
    #[serde(default)]
    error_description: Option<String>,
}

/// 令牌端点返回的 OAuth 错误；轮询时 `authorization_pending` / `slow_down` 是正常状态。
#[derive(Debug)]
struct OAuthFailure {
    code: String,
    description: Option<String>,
}

impl OAuthFailure {
    fn network(err: reqwest::Error) -> Self {
        Self {
            code: "network".to_string(),
            description: Some(err.to_string()),
        }
    }

    /// 网络错误与 HTTP 429 / 5xx 通常可等下次轮询重试；其余错误需要立即失败。
    fn is_transient(&self) -> bool {
        self.code == "network"
            || self
                .code
                .strip_prefix("http_")
                .and_then(|status| status.parse::<u16>().ok())
                .is_some_and(|status| status == 429 || (500..600).contains(&status))
    }

    fn into_anyhow(self) -> anyhow::Error {
        let detail = self.description.unwrap_or_default();
        match self.code.as_str() {
            "invalid_grant" => anyhow!("登录凭据已失效：{detail}"),
            "invalid_client" => {
                anyhow!("Microsoft 应用 ID 无效或没有启用公共客户端流程：{detail}")
            }
            "network" => anyhow!("无法连接 Microsoft 登录服务：{detail}"),
            "invalid_response" => {
                anyhow!("Microsoft 登录服务返回了无法解析的响应：{detail}")
            }
            other => anyhow!("Microsoft 登录失败（{other}）：{detail}"),
        }
    }
}

fn parse_oauth_error(body: &str) -> Option<OAuthFailure> {
    let error: OAuthError = serde_json::from_str(body).ok()?;
    if error.error.is_empty() {
        return None;
    }
    Some(OAuthFailure {
        code: error.error,
        description: error.error_description,
    })
}

async fn request_device_code(
    client: &reqwest::Client,
    client_id: &str,
) -> Result<DeviceCodeResponse> {
    let response = client
        .post(DEVICE_CODE_URL)
        .form(&[("client_id", client_id), ("scope", SCOPE)])
        .send()
        .await
        .context("无法连接 Microsoft 登录服务")?;
    let status = response.status();
    let body = response
        .text()
        .await
        .context("无法读取 Microsoft 登录服务的响应")?;

    if let Some(error) = parse_oauth_error(&body) {
        return Err(error.into_anyhow());
    }
    if !status.is_success() {
        return Err(anyhow!("Microsoft 登录服务返回 HTTP {status}：{body}"));
    }
    serde_json::from_str(&body).context("无法解析 Microsoft 设备代码响应")
}

async fn request_token(
    client: &reqwest::Client,
    form: &[(&str, &str)],
) -> std::result::Result<TokenResponse, OAuthFailure> {
    let response = client
        .post(TOKEN_URL)
        .form(form)
        .send()
        .await
        .map_err(OAuthFailure::network)?;
    let status = response.status();
    let body = response.text().await.map_err(OAuthFailure::network)?;

    if let Some(error) = parse_oauth_error(&body) {
        return Err(error);
    }
    if !status.is_success() {
        return Err(OAuthFailure {
            code: format!("http_{}", status.as_u16()),
            description: Some(body),
        });
    }
    serde_json::from_str(&body).map_err(|err| OAuthFailure {
        code: "invalid_response".to_string(),
        description: Some(format!("{err}: {body}")),
    })
}

async fn poll_device_code(
    client: &reqwest::Client,
    client_id: &str,
    code: &DeviceCodeResponse,
) -> Result<TokenResponse> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(code.expires_in);
    let mut interval = code.interval.max(1);

    loop {
        tokio::time::sleep(Duration::from_secs(interval)).await;
        if tokio::time::Instant::now() >= deadline {
            return Err(anyhow!("设备代码已过期"));
        }

        let result = request_token(
            client,
            &[
                ("client_id", client_id),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
                ("device_code", &code.device_code),
            ],
        )
        .await;

        match result {
            Ok(token) => return Ok(token),
            Err(error) if error.code == "authorization_pending" => {}
            // 交互式登录可能持续十多分钟，单次网络抖动或服务端临时错误不应让用户
            // 从头再来；在截止时间前按轮询间隔继续重试。
            Err(error) if error.is_transient() => {}
            Err(error) if error.code == "slow_down" => interval += 5,
            Err(error) if error.code == "expired_token" => return Err(anyhow!("设备代码已过期")),
            Err(error) if error.code == "authorization_declined" => {
                return Err(anyhow!("登录请求已被拒绝"));
            }
            Err(error) => return Err(error.into_anyhow()),
        }
    }
}

// ---------------------------------------------------------------------------
// Xbox Live / XSTS / Minecraft
// ---------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct XblRequest {
    properties: XblProperties,
    relying_party: &'static str,
    token_type: &'static str,
}

#[derive(Serialize)]
struct XblProperties {
    #[serde(rename = "AuthMethod")]
    auth_method: &'static str,
    #[serde(rename = "SiteName")]
    site_name: &'static str,
    #[serde(rename = "RpsTicket")]
    rps_ticket: String,
}

#[derive(Deserialize)]
struct XblResponse {
    #[serde(rename = "Token")]
    token: String,
    #[serde(rename = "DisplayClaims")]
    display_claims: XblDisplayClaims,
}

#[derive(Deserialize)]
struct XblDisplayClaims {
    #[serde(rename = "xui")]
    xui: Vec<XblXui>,
}

#[derive(Deserialize)]
struct XblXui {
    #[serde(rename = "uhs")]
    uhs: String,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct XstsRequest {
    properties: XstsProperties,
    relying_party: &'static str,
    token_type: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct XstsProperties {
    sandbox_id: &'static str,
    user_tokens: Vec<String>,
}

#[derive(Deserialize)]
struct XstsResponse {
    #[serde(rename = "Token")]
    token: String,
    #[serde(rename = "DisplayClaims")]
    display_claims: XstsDisplayClaims,
}

#[derive(Deserialize)]
struct XstsDisplayClaims {
    #[serde(rename = "xui")]
    xui: Vec<XstsXui>,
}

#[derive(Deserialize)]
struct XstsXui {
    /// XUID；并非所有 RelyingParty 的响应都带。
    #[serde(rename = "xid")]
    xid: Option<String>,
}

#[derive(Deserialize)]
struct XstsError {
    #[serde(rename = "XErr")]
    xerr: i64,
}

#[derive(Serialize)]
struct MinecraftLoginRequest {
    #[serde(rename = "identityToken")]
    identity_token: String,
}

#[derive(Deserialize)]
struct MinecraftTokenResponse {
    access_token: String,
    #[serde(default = "default_minecraft_token_lifetime")]
    expires_in: u64,
}

fn default_minecraft_token_lifetime() -> u64 {
    DEFAULT_MINECRAFT_TOKEN_LIFETIME_SECS
}

#[derive(Debug, Deserialize)]
struct MinecraftProfile {
    id: String,
    name: String,
}

struct AuthenticatedSession {
    account: Account,
    expires_at: u64,
}

enum SessionError {
    /// refresh token 已失效，需要重新走交互式登录。
    InvalidGrant,
    Other(anyhow::Error),
}

/// 用 refresh token 换一份 Microsoft access token。
async fn exchange_refresh_token(
    client: &reqwest::Client,
    refresh_token: &str,
) -> std::result::Result<TokenResponse, SessionError> {
    let client_id = client_id().map_err(SessionError::Other)?;
    request_token(
        client,
        &[
            ("client_id", client_id),
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token),
            ("scope", SCOPE),
        ],
    )
    .await
    .map_err(|error| {
        if error.code == "invalid_grant" {
            SessionError::InvalidGrant
        } else {
            SessionError::Other(error.into_anyhow())
        }
    })
}

async fn authenticate_minecraft(
    client: &reqwest::Client,
    msa_access_token: &str,
) -> Result<AuthenticatedSession> {
    let (xbl_token, uhs) = authenticate_xbox_live(client, msa_access_token).await?;
    let ((xsts_token, _), (_, xuid)) = tokio::try_join!(
        authorize_xsts(client, &xbl_token, MINECRAFT_XSTS_RELYING_PARTY),
        authorize_xsts(client, &xbl_token, XBOX_LIVE_XSTS_RELYING_PARTY),
    )?;
    let minecraft_token = login_minecraft(client, &uhs, &xsts_token).await?;
    let profile = fetch_profile(client, &minecraft_token.access_token)
        .await
        .map_err(ProfileError::into_anyhow)?;
    let expires_at = unix_now().saturating_add(minecraft_token.expires_in);

    Ok(AuthenticatedSession {
        account: Account {
            username: profile.name,
            uuid: profile.id,
            access_token: minecraft_token.access_token,
            user_type: "msa".to_string(),
            xuid: xuid.unwrap_or_default(),
        },
        expires_at,
    })
}

async fn authenticate_xbox_live(
    client: &reqwest::Client,
    msa_access_token: &str,
) -> Result<(String, String)> {
    let request = XblRequest {
        properties: XblProperties {
            auth_method: "RPS",
            site_name: "user.auth.xboxlive.com",
            rps_ticket: format!("d={msa_access_token}"),
        },
        relying_party: "http://auth.xboxlive.com",
        token_type: "JWT",
    };

    let response = client
        .post(XBOX_LIVE_URL)
        .json(&request)
        .send()
        .await
        .context("无法连接 Xbox Live 认证服务")?;
    let status = response.status();
    let body = response
        .text()
        .await
        .context("无法读取 Xbox Live 认证响应")?;
    if !status.is_success() {
        return Err(anyhow!("Xbox Live 认证失败（HTTP {status}）：{body}"));
    }

    let response: XblResponse =
        serde_json::from_str(&body).context("无法解析 Xbox Live 认证响应")?;
    let uhs = response
        .display_claims
        .xui
        .into_iter()
        .next()
        .map(|xui| xui.uhs)
        .ok_or_else(|| anyhow!("Xbox Live 认证响应缺少用户哈希（uhs）"))?;
    Ok((response.token, uhs))
}

async fn authorize_xsts(
    client: &reqwest::Client,
    xbl_token: &str,
    relying_party: &'static str,
) -> Result<(String, Option<String>)> {
    let request = XstsRequest {
        properties: XstsProperties {
            sandbox_id: "RETAIL",
            user_tokens: vec![xbl_token.to_string()],
        },
        relying_party,
        token_type: "JWT",
    };

    let response = client
        .post(XSTS_URL)
        .json(&request)
        .send()
        .await
        .context("无法连接 Xbox 授权服务")?;
    let status = response.status();
    let body = response.text().await.context("无法读取 Xbox 授权响应")?;
    if !status.is_success() {
        if let Ok(error) = serde_json::from_str::<XstsError>(&body) {
            return Err(xsts_error(error.xerr));
        }
        return Err(anyhow!("Xbox 授权失败（HTTP {status}）：{body}"));
    }

    let response: XstsResponse = serde_json::from_str(&body).context("无法解析 Xbox 授权响应")?;
    let xuid = response
        .display_claims
        .xui
        .into_iter()
        .next()
        .and_then(|xui| xui.xid);
    Ok((response.token, xuid))
}

fn xsts_error(xerr: i64) -> anyhow::Error {
    let hint = match xerr {
        2148916233 => {
            "该 Microsoft 账户还没有 Xbox 档案；请先打开 https://www.xbox.com 登录并创建档案"
        }
        2148916235 => "Xbox Live 在账户所在的国家 / 地区不可用",
        2148916236 | 2148916237 => "该账户需要先在 Xbox 网站完成成人验证",
        2148916238 => "该账户是未成年人账户，需要先加入 Microsoft 家庭组",
        _ => "未知的 Xbox 授权错误",
    };
    anyhow!("Xbox 授权失败（XErr {xerr}）：{hint}")
}

async fn login_minecraft(
    client: &reqwest::Client,
    uhs: &str,
    xsts_token: &str,
) -> Result<MinecraftTokenResponse> {
    let request = MinecraftLoginRequest {
        identity_token: format!("XBL3.0 x={uhs};{xsts_token}"),
    };

    let response = client
        .post(MINECRAFT_LOGIN_URL)
        .json(&request)
        .send()
        .await
        .context("无法连接 Minecraft 登录服务")?;
    let status = response.status();
    let body = response
        .text()
        .await
        .context("无法读取 Minecraft 登录响应")?;
    if !status.is_success() {
        return Err(anyhow!("Minecraft 登录失败（HTTP {status}）：{body}"));
    }

    serde_json::from_str(&body).context("无法解析 Minecraft 登录响应")
}

enum ProfileError {
    /// 缓存的 access token 已失效，需要走完整刷新。
    Unauthorized,
    Other(anyhow::Error),
}

impl ProfileError {
    fn into_anyhow(self) -> anyhow::Error {
        match self {
            Self::Unauthorized => {
                anyhow!("获取 Minecraft 档案失败（HTTP 401）：Minecraft 登录会话已失效")
            }
            Self::Other(err) => err,
        }
    }
}

async fn fetch_profile(
    client: &reqwest::Client,
    access_token: &str,
) -> std::result::Result<MinecraftProfile, ProfileError> {
    let response = client
        .get(MINECRAFT_PROFILE_URL)
        .bearer_auth(access_token)
        .send()
        .await
        .map_err(|err| ProfileError::Other(anyhow!(err).context("无法连接 Minecraft 档案服务")))?;
    let status = response.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(ProfileError::Unauthorized);
    }
    if status == reqwest::StatusCode::NOT_FOUND {
        return Err(ProfileError::Other(anyhow!(
            "该 Microsoft 账户没有购买 Minecraft，或 Minecraft 档案不可用"
        )));
    }
    let body = response
        .text()
        .await
        .map_err(|err| ProfileError::Other(anyhow!(err).context("无法读取 Minecraft 档案响应")))?;
    if !status.is_success() {
        return Err(ProfileError::Other(anyhow!(
            "获取 Minecraft 档案失败（HTTP {status}）：{body}"
        )));
    }
    serde_json::from_str(&body)
        .map_err(|err| ProfileError::Other(anyhow!(err).context("无法解析 Minecraft 档案响应")))
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct NoTokenStore;

    #[async_trait::async_trait]
    impl RefreshTokenStore for NoTokenStore {
        async fn load(&self) -> Result<Option<StoredCredential>> {
            Ok(None)
        }

        async fn save(&self, _credential: &StoredCredential) -> Result<()> {
            Ok(())
        }
    }

    struct FixedStore(StoredCredential);

    #[async_trait::async_trait]
    impl RefreshTokenStore for FixedStore {
        async fn load(&self) -> Result<Option<StoredCredential>> {
            Ok(Some(self.0.clone()))
        }

        async fn save(&self, _credential: &StoredCredential) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn oauth_errors_keep_the_code_and_description() {
        let error =
            parse_oauth_error(r#"{"error":"invalid_grant","error_description":"token expired"}"#)
                .expect("应当解析出错误");
        assert_eq!(error.code, "invalid_grant");
        assert_eq!(error.description.as_deref(), Some("token expired"));

        assert!(parse_oauth_error(r#"{"access_token":"x"}"#).is_none());
        assert!(parse_oauth_error("not json").is_none());
    }

    #[test]
    fn only_network_and_server_errors_are_transient_during_polling() {
        let failure = |code: &str| OAuthFailure {
            code: code.to_string(),
            description: None,
        };
        assert!(failure("network").is_transient());
        assert!(failure("http_429").is_transient());
        assert!(failure("http_503").is_transient());
        assert!(!failure("http_400").is_transient());
        assert!(!failure("authorization_pending").is_transient());
        assert!(!failure("invalid_grant").is_transient());
    }

    #[test]
    fn token_responses_parse_refresh_token() {
        let token: TokenResponse =
            serde_json::from_str(r#"{"access_token":"a","refresh_token":"r","expires_in":3600}"#)
                .unwrap();
        assert_eq!(token.access_token, "a");
        assert_eq!(token.refresh_token.as_deref(), Some("r"));

        let token: TokenResponse = serde_json::from_str(r#"{"access_token":"a"}"#).unwrap();
        assert!(token.refresh_token.is_none());
    }

    #[test]
    fn minecraft_token_response_parses_lifetime_with_conservative_default() {
        let token: MinecraftTokenResponse =
            serde_json::from_str(r#"{"access_token":"t","expires_in":86400}"#).unwrap();
        assert_eq!(token.expires_in, 86400);

        let token: MinecraftTokenResponse =
            serde_json::from_str(r#"{"access_token":"t"}"#).unwrap();
        assert_eq!(token.expires_in, DEFAULT_MINECRAFT_TOKEN_LIFETIME_SECS);
    }

    #[test]
    fn cached_session_is_not_usable_near_expiry() {
        let session = CachedMinecraftSession {
            access_token: "t".to_string(),
            xuid: "1".to_string(),
            expires_at: 1000,
        };
        assert!(session.is_usable_at(699));
        assert!(!session.is_usable_at(700));
        assert!(!session.is_usable_at(2000));
    }

    #[test]
    fn stored_credential_round_trips_the_cached_session() {
        let credential = StoredCredential {
            uuid: "069a79f444e94726a5befca90e38aaf5".to_string(),
            refresh_token: "refresh".to_string(),
            cached_session: Some(CachedMinecraftSession {
                access_token: "minecraft".to_string(),
                xuid: "2535412345678901".to_string(),
                expires_at: 1_800_000_000,
            }),
        };
        let stored = serde_json::to_string(&credential).unwrap();
        assert_eq!(
            serde_json::from_str::<StoredCredential>(&stored).unwrap(),
            credential
        );
    }

    #[test]
    fn device_code_response_defaults_the_poll_interval() {
        let code: DeviceCodeResponse = serde_json::from_str(
            r#"{
                "device_code": "d",
                "user_code": "ABCD",
                "verification_uri": "https://microsoft.com/devicelogin",
                "expires_in": 900
            }"#,
        )
        .unwrap();
        assert_eq!(code.interval, 5);
        assert_eq!(code.expires_in, 900);
    }

    #[test]
    fn xbox_responses_expose_the_user_hash() {
        let response: XblResponse = serde_json::from_str(
            r#"{
                "Token": "t",
                "DisplayClaims": { "xui": [{ "uhs": "u" }] }
            }"#,
        )
        .unwrap();
        assert_eq!(response.token, "t");
        assert_eq!(response.display_claims.xui[0].uhs, "u");
    }

    #[test]
    fn xsts_responses_expose_the_xuid_when_present() {
        let response: XstsResponse = serde_json::from_str(
            r#"{
                "Token": "t",
                "DisplayClaims": { "xui": [{ "xid": "2535412345678901", "uhs": "u" }] }
            }"#,
        )
        .unwrap();
        assert_eq!(
            response.display_claims.xui[0].xid.as_deref(),
            Some("2535412345678901")
        );

        let response: XstsResponse =
            serde_json::from_str(r#"{"Token": "t", "DisplayClaims": {"xui": [{"uhs": "u"}]}}"#)
                .unwrap();
        assert!(response.display_claims.xui[0].xid.is_none());
    }

    #[test]
    fn minecraft_profile_parses_id_and_name() {
        let profile: MinecraftProfile =
            serde_json::from_str(r#"{"id":"069a79f444e94726a5befca90e38aaf5","name":"Steve"}"#)
                .unwrap();
        assert_eq!(profile.id, "069a79f444e94726a5befca90e38aaf5");
        assert_eq!(profile.name, "Steve");
    }

    #[test]
    fn xsts_errors_explain_common_account_problems() {
        assert!(xsts_error(2148916233).to_string().contains("Xbox 档案"));
        assert!(xsts_error(2148916238).to_string().contains("家庭组"));
    }

    #[tokio::test]
    async fn a_missing_credential_means_the_account_is_not_logged_in() {
        let source = MicrosoftAccountSource::new("steve", "uuid", Arc::new(NoTokenStore));
        let error = source.login().await.unwrap_err();
        assert_eq!(error.to_string(), "账户「steve」尚未登录");
        assert!(requires_login(&error));
    }

    #[tokio::test]
    async fn a_credential_from_another_profile_counts_as_not_logged_in() {
        let store = FixedStore(StoredCredential {
            uuid: "069a79f444e94726a5befca90e38aaf5".to_string(),
            refresh_token: "token".to_string(),
            cached_session: None,
        });
        let source = MicrosoftAccountSource::new("steve", "other-uuid", Arc::new(store));
        let error = source.login().await.unwrap_err();
        assert_eq!(error.to_string(), "账户「steve」尚未登录");
        assert!(requires_login(&error));
    }

    #[test]
    fn uuids_match_regardless_of_case_and_hyphens() {
        assert!(same_profile(
            "069A79F4-44E9-4726-A5BE-FCA90E38AAF5",
            "069a79f444e94726a5befca90e38aaf5"
        ));
        assert!(!same_profile(
            "069a79f444e94726a5befca90e38aaf5",
            "5627dd98e6be3c21b8a8e92344183641"
        ));
    }
}
