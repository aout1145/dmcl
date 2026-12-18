//! 账户头像所需的玩家皮肤与离线默认皮肤。
//!
//! 微软账户按 UUID 向 Mojang 的 session server 请求公开档案，取出皮肤地址并下载皮肤
//! PNG；离线账户没有真实档案，按 Minecraft 的规则从九种原版默认皮肤里选一个。

use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::Deserialize;

use crate::http;

const PROFILE_URL: &str = "https://sessionserver.mojang.com/session/minecraft/profile";
/// 单次请求超时；部分网络访问 Mojang 服务时会先卡住再成功，需要及时重试。
const FETCH_TIMEOUT: Duration = Duration::from_secs(6);
const FETCH_ATTEMPTS: u32 = 4;
const RETRY_DELAY: Duration = Duration::from_millis(300);

/// Minecraft 的九种原版默认皮肤。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultSkin {
    Alex,
    Ari,
    Efe,
    Kai,
    Makena,
    Noor,
    Steve,
    Sunny,
    Zuri,
}

impl DefaultSkin {
    /// Minecraft 22w45a 引入的默认皮肤顺序。
    const ALL: [Self; 9] = [
        Self::Alex,
        Self::Ari,
        Self::Efe,
        Self::Kai,
        Self::Makena,
        Self::Noor,
        Self::Steve,
        Self::Sunny,
        Self::Zuri,
    ];

    /// 按玩家 UUID 选择默认皮肤；UUID 不是合法的 128 位十六进制时返回 `None`。
    ///
    /// 规则与 Minecraft 一致：取 `java.util.UUID.hashCode()`，对 18 取非负余数，
    /// 再按九种皮肤循环（余数还决定经典 / 纤细手臂，但头部贴图相同）。
    pub fn for_uuid(uuid: &str) -> Option<Self> {
        let (most, least) = uuid_bits(uuid)?;
        let hilo = most ^ least;
        let hash = ((hilo >> 32) as u32 as i32) ^ (hilo as u32 as i32);
        let index = hash.rem_euclid(18) as usize;
        Some(Self::ALL[index % Self::ALL.len()])
    }
}

/// 按 UUID 从 Mojang 获取玩家当前皮肤的 PNG 字节。
///
/// 只读取公开档案，不需要账户令牌；档案不存在或没有皮肤时返回错误。
pub async fn fetch_skin(uuid: &str) -> Result<Vec<u8>> {
    let id = normalized_uuid(uuid).ok_or_else(|| anyhow!("无效的 Minecraft 账户 UUID：{uuid}"))?;
    let client = http::client();

    let url = format!("{PROFILE_URL}/{id}");
    let response = send_with_retry(&client, &url, "Minecraft 档案服务").await?;
    let status = response.status();
    if status == reqwest::StatusCode::NO_CONTENT || status == reqwest::StatusCode::NOT_FOUND {
        return Err(anyhow!("Minecraft 档案不存在：{id}"));
    }
    let body = response
        .text()
        .await
        .context("无法读取 Minecraft 档案响应")?;
    if !status.is_success() {
        return Err(anyhow!("获取 Minecraft 档案失败（HTTP {status}）：{body}"));
    }

    let skin_url = skin_url_from_profile(&body)?;
    let response = send_with_retry(&client, &skin_url, "Minecraft 皮肤服务").await?;
    let status = response.status();
    if !status.is_success() {
        return Err(anyhow!("获取 Minecraft 皮肤失败（HTTP {status}）"));
    }
    let bytes = response.bytes().await.context("无法读取 Minecraft 皮肤")?;
    Ok(bytes.to_vec())
}

/// 发一次 GET；超时、网络错误、429 或 5xx 时短暂等待后重试。
async fn send_with_retry(
    client: &reqwest::Client,
    url: &str,
    service: &str,
) -> Result<reqwest::Response> {
    let mut last_error = None;
    for attempt in 0..FETCH_ATTEMPTS {
        if attempt > 0 {
            tokio::time::sleep(RETRY_DELAY).await;
        }
        let result = client.get(url).timeout(FETCH_TIMEOUT).send().await;
        match result {
            Ok(response)
                if response.status().is_server_error()
                    || response.status() == reqwest::StatusCode::TOO_MANY_REQUESTS =>
            {
                last_error = Some(anyhow!("{service} 返回 HTTP {}", response.status()));
            }
            Ok(response) => return Ok(response),
            Err(err) => {
                last_error = Some(anyhow!(err).context(format!("无法连接 {service}")));
            }
        }
    }
    Err(last_error.unwrap_or_else(|| anyhow!("无法连接 {service}")))
}

/// 去掉连字符并转成小写；只有 32 位十六进制才算合法 UUID。
fn normalized_uuid(uuid: &str) -> Option<String> {
    let normalized: String = uuid
        .chars()
        .filter(|ch| *ch != '-')
        .flat_map(char::to_lowercase)
        .collect();
    (normalized.len() == 32 && normalized.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then_some(normalized)
}

fn uuid_bits(uuid: &str) -> Option<(u64, u64)> {
    let normalized = normalized_uuid(uuid)?;
    let most = u64::from_str_radix(&normalized[..16], 16).ok()?;
    let least = u64::from_str_radix(&normalized[16..], 16).ok()?;
    Some((most, least))
}

#[derive(Deserialize)]
struct ProfileResponse {
    #[serde(default)]
    properties: Vec<ProfileProperty>,
}

#[derive(Deserialize)]
struct ProfileProperty {
    name: String,
    value: String,
}

#[derive(Deserialize)]
struct TexturePayload {
    textures: TextureMap,
}

#[derive(Deserialize)]
struct TextureMap {
    #[serde(rename = "SKIN")]
    skin: Option<TextureEntry>,
}

#[derive(Deserialize)]
struct TextureEntry {
    url: String,
}

/// 从 session server 的档案响应里取出皮肤地址。
fn skin_url_from_profile(body: &str) -> Result<String> {
    let profile: ProfileResponse =
        serde_json::from_str(body).context("无法解析 Minecraft 档案响应")?;
    let textures = profile
        .properties
        .iter()
        .find(|property| property.name == "textures")
        .ok_or_else(|| anyhow!("Minecraft 档案缺少皮肤信息"))?;
    let decoded = STANDARD
        .decode(textures.value.as_bytes())
        .context("Minecraft 皮肤信息不是有效的 Base64")?;
    let payload: TexturePayload =
        serde_json::from_slice(&decoded).context("无法解析 Minecraft 皮肤信息")?;
    let url = payload
        .textures
        .skin
        .ok_or_else(|| anyhow!("Minecraft 档案没有皮肤"))?
        .url;
    // 官方接口可能返回 http 地址，改成 https 避免明文请求。
    Ok(match url.strip_prefix("http://") {
        Some(rest) => format!("https://{rest}"),
        None => url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile_with_texture(texture: &str) -> String {
        let encoded = STANDARD.encode(texture);
        format!(
            r#"{{"id":"069a79f444e94726a5befca90e38aaf5","name":"Steve","properties":[{{"name":"textures","value":"{encoded}"}}]}}"#
        )
    }

    #[test]
    fn profile_skin_url_comes_from_the_decoded_textures_property() {
        let body = profile_with_texture(
            r#"{"textures":{"SKIN":{"url":"http://textures.minecraft.net/texture/abc"}}}"#,
        );
        assert_eq!(
            skin_url_from_profile(&body).unwrap(),
            "https://textures.minecraft.net/texture/abc"
        );
    }

    #[test]
    fn profile_without_skin_is_an_error() {
        let body = profile_with_texture(r#"{"textures":{}}"#);
        assert!(skin_url_from_profile(&body).is_err());

        let body = r#"{"id":"x","name":"Steve","properties":[]}"#;
        assert!(skin_url_from_profile(body).is_err());
    }

    #[test]
    fn uuid_normalization_accepts_hyphens_and_uppercase_only() {
        assert_eq!(
            normalized_uuid("069A79F4-44E9-4726-A5BE-FCA90E38AAF5").as_deref(),
            Some("069a79f444e94726a5befca90e38aaf5")
        );
        assert!(normalized_uuid("not-a-uuid").is_none());
        assert!(normalized_uuid("069a79f444e94726a5befca90e38aafg").is_none());
    }

    #[tokio::test]
    #[ignore = "需要访问 Mojang 服务"]
    async fn fetches_a_known_players_skin() {
        let skin = fetch_skin("069a79f444e94726a5befca90e38aaf5")
            .await
            .unwrap();
        assert!(skin.starts_with(b"\x89PNG"));
    }

    #[test]
    fn default_skin_matches_java_uuid_hash_code() {
        // 期望值由 Java 的 Math.floorMod(UUID.fromString(id).hashCode(), 18) 算出。
        assert_eq!(
            DefaultSkin::for_uuid("00000000-0000-0000-0000-000000000000"),
            Some(DefaultSkin::Alex)
        );
        assert_eq!(
            DefaultSkin::for_uuid("b1033201-7292-3cac-9bf0-2059ac139adc"),
            Some(DefaultSkin::Sunny)
        );
        assert_eq!(
            DefaultSkin::for_uuid("5627dd98-e6be-3c21-b8a8-e92344183641"),
            Some(DefaultSkin::Efe)
        );
        assert_eq!(
            DefaultSkin::for_uuid("fc5bc365-aedf-30a8-8b89-04e462e29bde"),
            Some(DefaultSkin::Steve)
        );
        assert_eq!(
            DefaultSkin::for_uuid("069A79F444E94726A5BEFCA90E38AAF5"),
            Some(DefaultSkin::Alex)
        );
        assert_eq!(DefaultSkin::for_uuid("invalid"), None);
    }
}
