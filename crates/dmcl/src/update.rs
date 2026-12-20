//! 启动器自身的更新检查。
//!
//! 只查询 GitHub Release 并给出发布页面地址，不下载或替换安装文件。两个渠道都把远端版本
//! 拼成完整版本号，与当前构建的显示版本按预发布语义比较。

use anyhow::{Context, Result, anyhow};
use dmcl_mirror::{FetchOptions, Fetcher, RequestOptions};
use serde::Deserialize;
use version_compare::{Cmp, compare_to};

use crate::config::UpdateChannel;

/// 仓库的 GitHub API 根地址。
const REPO_API: &str = "https://api.github.com/repos/aout1145/dmcl";
/// 仓库的发布页面；找不到具体 Release 时作为兜底。
pub const RELEASES_URL: &str = "https://github.com/aout1145/dmcl/releases";
/// nightly 预发布使用的 tag。
const NIGHTLY_TAG: &str = "nightly";

/// 一次检查的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheck {
    /// 当前已经是最新版本。
    UpToDate,
    /// 有可用的新版本。
    Available(UpdateInfo),
}

/// 发现的新版本。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    /// 所属渠道。
    pub channel: UpdateChannel,
    /// 新版本的显示名称：稳定版是版本号，nightly 是 `<version>-nightly+<提交时间>`。
    pub version: String,
    /// 对应的 GitHub Release 页面。
    pub url: String,
}

/// 查询指定渠道的最新发布。
pub async fn check_update(channel: UpdateChannel) -> Result<UpdateCheck> {
    let url = match channel {
        UpdateChannel::Stable => format!("{REPO_API}/releases/latest"),
        UpdateChannel::Nightly => format!("{REPO_API}/releases/tags/{NIGHTLY_TAG}"),
    };
    let fetcher = Fetcher::new(FetchOptions {
        user_agent: format!(
            "Dacite/{} (+https://github.com/aout1145/dmcl)",
            env!("CARGO_PKG_VERSION")
        ),
        max_retries: 2,
        ..FetchOptions::default()
    });
    let request = RequestOptions::default()
        .with_header("Accept", "application/vnd.github+json")?
        .with_header("X-GitHub-Api-Version", "2022-11-28")?;
    let fetched = fetcher.fetch_with(&[url], &request).await?;
    parse_release(&fetched.text, channel, env!("DMCL_DISPLAY_VERSION"))
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    body: Option<String>,
}

fn parse_release(text: &str, channel: UpdateChannel, current_version: &str) -> Result<UpdateCheck> {
    let release: Release = serde_json::from_str(text).context("无法解析 GitHub Release 响应")?;
    let url = release
        .html_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .unwrap_or(RELEASES_URL)
        .to_string();
    let remote = match channel {
        UpdateChannel::Stable => {
            let version = release
                .tag_name
                .trim()
                .strip_prefix('v')
                .unwrap_or(release.tag_name.trim())
                .to_string();
            if version.is_empty() {
                return Err(anyhow!("发布 tag 为空"));
            }
            version
        }
        UpdateChannel::Nightly => {
            let remote_time =
                nightly_commit_time(&release).ok_or_else(|| anyhow!("nightly 发布缺少提交时间"))?;
            let base = release_body_field(&release, "版本")
                .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
            format!("{base}-nightly+{remote_time}")
        }
    };
    let is_newer = compare_to(&remote, current_version, Cmp::Gt)
        .map_err(|()| anyhow!("无法比较版本号 {remote} 与 {current_version}"))?;
    if is_newer {
        Ok(UpdateCheck::Available(UpdateInfo {
            channel,
            version: remote,
            url,
        }))
    } else {
        Ok(UpdateCheck::UpToDate)
    }
}

fn nightly_commit_time(release: &Release) -> Option<u64> {
    release_body_field(release, "提交时间")?.parse().ok()
}

/// 从发布说明里取一行 `- 字段：值` 的第一个值。
fn release_body_field(release: &Release, key: &str) -> Option<String> {
    release.body.as_deref()?.lines().find_map(|line| {
        let (_, rest) = line.split_once(key)?;
        rest.trim_start_matches(['：', ':'])
            .split_whitespace()
            .next()
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_release_compares_versions_and_strips_the_tag_prefix() {
        let release = r#"{
            "tag_name": "v0.2.0",
            "html_url": "https://github.com/aout1145/dmcl/releases/tag/v0.2.0"
        }"#;
        let result = parse_release(release, UpdateChannel::Stable, "0.1.0").unwrap();
        assert_eq!(
            result,
            UpdateCheck::Available(UpdateInfo {
                channel: UpdateChannel::Stable,
                version: "0.2.0".to_string(),
                url: "https://github.com/aout1145/dmcl/releases/tag/v0.2.0".to_string(),
            })
        );

        let same = parse_release(release, UpdateChannel::Stable, "0.2.0").unwrap();
        assert_eq!(same, UpdateCheck::UpToDate);
        let newer = parse_release(release, UpdateChannel::Stable, "0.3.0").unwrap();
        assert_eq!(newer, UpdateCheck::UpToDate);
    }

    #[test]
    fn stable_release_replaces_the_same_version_nightly() {
        let release = r#"{"tag_name": "v0.0.1"}"#;
        for current in ["0.0.1-nightly+1797769359", "0.0.1-nightly"] {
            let result = parse_release(release, UpdateChannel::Stable, current).unwrap();
            assert!(matches!(
                result,
                UpdateCheck::Available(UpdateInfo { version, .. }) if version == "0.0.1"
            ));
        }

        // nightly 的仓库版本更高时，不会提示降级到旧的稳定版。
        let newer_nightly =
            parse_release(release, UpdateChannel::Stable, "0.0.2-nightly+123").unwrap();
        assert_eq!(newer_nightly, UpdateCheck::UpToDate);
    }

    #[test]
    fn stable_release_falls_back_to_the_releases_page() {
        let release = r#"{"tag_name": "0.2.0"}"#;
        let UpdateCheck::Available(info) =
            parse_release(release, UpdateChannel::Stable, "0.1.0").unwrap()
        else {
            panic!("应当发现新版本");
        };
        assert_eq!(info.url, RELEASES_URL);
        assert_eq!(info.version, "0.2.0");
    }

    #[test]
    fn nightly_compares_full_versions_including_timestamp() {
        let release = r#"{
            "tag_name": "nightly",
            "body": "- 版本：0.1.0\n- 提交时间：2000\n",
            "html_url": "https://github.com/aout1145/dmcl/releases/tag/nightly"
        }"#;
        let UpdateCheck::Available(info) =
            parse_release(release, UpdateChannel::Nightly, "0.1.0-nightly+1000").unwrap()
        else {
            panic!("应当发现新的 nightly 构建");
        };
        assert_eq!(info.version, "0.1.0-nightly+2000");

        let same = parse_release(release, UpdateChannel::Nightly, "0.1.0-nightly+2000").unwrap();
        assert_eq!(same, UpdateCheck::UpToDate);

        let local_newer =
            parse_release(release, UpdateChannel::Nightly, "0.1.0-nightly+3000").unwrap();
        assert_eq!(local_newer, UpdateCheck::UpToDate);

        // 同版本正式版大于 nightly 预发布，不会反向提示更新到 nightly。
        let stable = parse_release(release, UpdateChannel::Nightly, "0.1.0").unwrap();
        assert_eq!(stable, UpdateCheck::UpToDate);
    }

    #[test]
    fn nightly_requires_remote_commit_time() {
        let release = r#"{"tag_name": "nightly", "body": "- 提交：abcdef1\n"}"#;
        assert!(parse_release(release, UpdateChannel::Nightly, "0.0.1").is_err());
    }

    #[test]
    fn invalid_release_json_is_an_error() {
        assert!(parse_release("not json", UpdateChannel::Stable, "0.0.1").is_err());
    }
}
