//! 启动器自身的更新检查。
//!
//! 只查询 GitHub Release 并给出发布页面地址，不下载或替换安装文件。正式版按版本号比较；
//! nightly 构建在发布说明里记录提交时间，按提交时间比较是否有新构建。

use anyhow::{Context, Result, anyhow};
use dmcl_mirror::{FetchOptions, Fetcher, RequestOptions};
use serde::Deserialize;
use version_compare::{Cmp, compare_to};

use crate::config::UpdateChannel;

/// 当前构建的提交时间（Unix 秒）；未注入 `DMCL_BUILD_COMMIT_TIME` 时为 `None`。
fn build_commit_time() -> Option<u64> {
    option_env!("DMCL_BUILD_COMMIT_TIME").and_then(|time| time.trim().parse().ok())
}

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
    parse_release(
        &fetched.text,
        channel,
        env!("CARGO_PKG_VERSION"),
        build_commit_time(),
    )
}

#[derive(Debug, Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    html_url: Option<String>,
    #[serde(default)]
    body: Option<String>,
}

fn parse_release(
    text: &str,
    channel: UpdateChannel,
    current_version: &str,
    current_time: Option<u64>,
) -> Result<UpdateCheck> {
    let release: Release = serde_json::from_str(text).context("无法解析 GitHub Release 响应")?;
    let url = release
        .html_url
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .unwrap_or(RELEASES_URL)
        .to_string();
    match channel {
        UpdateChannel::Stable => parse_stable(release, url, current_version),
        UpdateChannel::Nightly => parse_nightly(release, url, current_time),
    }
}

fn parse_stable(release: Release, url: String, current_version: &str) -> Result<UpdateCheck> {
    let remote = release
        .tag_name
        .trim()
        .strip_prefix('v')
        .unwrap_or(release.tag_name.trim())
        .to_string();
    if remote.is_empty() {
        return Err(anyhow!("发布 tag 为空"));
    }
    let is_newer = compare_to(&remote, current_version, Cmp::Gt)
        .map_err(|()| anyhow!("无法比较版本号 {remote} 与 {current_version}"))?;
    if is_newer {
        Ok(UpdateCheck::Available(UpdateInfo {
            channel: UpdateChannel::Stable,
            version: remote,
            url,
        }))
    } else {
        Ok(UpdateCheck::UpToDate)
    }
}

fn parse_nightly(release: Release, url: String, current_time: Option<u64>) -> Result<UpdateCheck> {
    let remote_time =
        nightly_commit_time(&release).ok_or_else(|| anyhow!("nightly 发布缺少提交时间"))?;
    let current_time =
        current_time.ok_or_else(|| anyhow!("当前构建缺少提交时间，无法检查 nightly 更新"))?;
    if remote_time > current_time {
        let base = release_body_field(&release, "版本")
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
        Ok(UpdateCheck::Available(UpdateInfo {
            channel: UpdateChannel::Nightly,
            version: format!("{base}-nightly+{remote_time}"),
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
        let result = parse_release(release, UpdateChannel::Stable, "0.1.0", None).unwrap();
        assert_eq!(
            result,
            UpdateCheck::Available(UpdateInfo {
                channel: UpdateChannel::Stable,
                version: "0.2.0".to_string(),
                url: "https://github.com/aout1145/dmcl/releases/tag/v0.2.0".to_string(),
            })
        );

        let same = parse_release(release, UpdateChannel::Stable, "0.2.0", None).unwrap();
        assert_eq!(same, UpdateCheck::UpToDate);
        let newer = parse_release(release, UpdateChannel::Stable, "0.3.0", None).unwrap();
        assert_eq!(newer, UpdateCheck::UpToDate);
    }

    #[test]
    fn stable_release_falls_back_to_the_releases_page() {
        let release = r#"{"tag_name": "0.2.0"}"#;
        let UpdateCheck::Available(info) =
            parse_release(release, UpdateChannel::Stable, "0.1.0", None).unwrap()
        else {
            panic!("应当发现新版本");
        };
        assert_eq!(info.url, RELEASES_URL);
        assert_eq!(info.version, "0.2.0");
    }

    #[test]
    fn nightly_compares_the_commit_time() {
        let release = r#"{
            "tag_name": "nightly",
            "body": "- 版本：0.1.0\n- 提交时间：2000\n",
            "html_url": "https://github.com/aout1145/dmcl/releases/tag/nightly"
        }"#;
        let UpdateCheck::Available(info) =
            parse_release(release, UpdateChannel::Nightly, "0.0.1", Some(1000)).unwrap()
        else {
            panic!("应当发现新的 nightly 构建");
        };
        assert_eq!(info.version, "0.1.0-nightly+2000");

        let same = parse_release(release, UpdateChannel::Nightly, "0.0.1", Some(2000)).unwrap();
        assert_eq!(same, UpdateCheck::UpToDate);

        let local_newer =
            parse_release(release, UpdateChannel::Nightly, "0.0.1", Some(3000)).unwrap();
        assert_eq!(local_newer, UpdateCheck::UpToDate);
    }

    #[test]
    fn nightly_requires_commit_times_on_both_sides() {
        let release = r#"{"tag_name": "nightly", "body": "- 提交：abcdef1\n"}"#;
        assert!(parse_release(release, UpdateChannel::Nightly, "0.0.1", Some(1000)).is_err());

        let release = r#"{"tag_name": "nightly", "body": "- 提交时间：2000\n"}"#;
        assert!(parse_release(release, UpdateChannel::Nightly, "0.0.1", None).is_err());
    }

    #[test]
    fn invalid_release_json_is_an_error() {
        assert!(parse_release("not json", UpdateChannel::Stable, "0.0.1", None).is_err());
    }
}
