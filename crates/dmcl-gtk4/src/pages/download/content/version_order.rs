//! 版本推荐与 Minecraft 版本排序。

use dmcl_content::{Channel, VersionSummary};

/// 支持的 Minecraft 版本排序：当前游戏版本置顶，其余按版本号自然倒序。
pub(crate) fn sort_game_versions(
    mut versions: Vec<String>,
    preferred: Option<&str>,
) -> Vec<String> {
    versions.sort_by(|left, right| compare_mc_versions(right, left).then_with(|| left.cmp(right)));
    if let Some(preferred) = preferred
        && let Some(index) = versions.iter().position(|version| version == preferred)
    {
        let version = versions.remove(index);
        versions.insert(0, version);
    }
    versions
}

fn compare_mc_versions(left: &str, right: &str) -> std::cmp::Ordering {
    let mut left = left;
    let mut right = right;
    while !left.is_empty() || !right.is_empty() {
        let (left_is_num, left_chunk) = next_mc_chunk(left);
        let (right_is_num, right_chunk) = next_mc_chunk(right);
        let ordering = if left_chunk.is_empty() {
            if right_chunk.is_empty() {
                std::cmp::Ordering::Equal
            } else {
                std::cmp::Ordering::Less
            }
        } else if right_chunk.is_empty() {
            std::cmp::Ordering::Greater
        } else if left_is_num && right_is_num {
            let left_digits = left_chunk.trim_start_matches('0');
            let right_digits = right_chunk.trim_start_matches('0');
            left_digits
                .len()
                .cmp(&right_digits.len())
                .then_with(|| left_digits.cmp(right_digits))
        } else if left_is_num != right_is_num {
            left_is_num.cmp(&right_is_num)
        } else {
            left_chunk.cmp(right_chunk)
        };
        if ordering != std::cmp::Ordering::Equal {
            return ordering;
        }
        left = &left[left_chunk.len()..];
        right = &right[right_chunk.len()..];
    }
    std::cmp::Ordering::Equal
}

fn next_mc_chunk(value: &str) -> (bool, &str) {
    let Some(first) = value.chars().next() else {
        return (true, "");
    };
    let is_num = first.is_ascii_digit();
    let end = value
        .char_indices()
        .find(|(_, ch)| ch.is_ascii_digit() != is_num)
        .map(|(index, _)| index)
        .unwrap_or(value.len());
    (is_num, &value[..end])
}

/// 推荐下载项：从稳定到不稳定逐级看最新版，只有确实比上一档更新才插到前面，
/// 因此结果天然按发布时间从新到旧排列，不按渠道稳定性排。
pub(crate) fn recommend<'a>(
    versions: &'a [VersionSummary],
    game_version: Option<&str>,
    loader: Option<&str>,
) -> Vec<&'a VersionSummary> {
    let compatible: Vec<&VersionSummary> = versions
        .iter()
        .filter(|version| version.is_compatible(game_version, loader))
        .collect();
    let latest = |channel: Channel| {
        compatible
            .iter()
            .copied()
            .filter(|version| version.channel == channel)
            .max_by_key(|version| version.published)
    };
    let mut out = Vec::new();
    let mut last_published = None;
    for channel in [Channel::Release, Channel::Beta, Channel::Alpha] {
        let Some(version) = latest(channel) else {
            continue;
        };
        if last_published.is_none_or(|previous| version.published > previous) {
            out.insert(0, version);
            last_published = Some(version.published);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_content::{LoaderTag, ProjectRef, ProviderId};
    use time::OffsetDateTime;

    fn version(
        id: &str,
        channel: Channel,
        published: OffsetDateTime,
        game_versions: &[&str],
        loaders: &[&str],
    ) -> VersionSummary {
        VersionSummary {
            project: ProjectRef::new(ProviderId::Modrinth, "project"),
            id: id.to_string(),
            version: Some(id.to_string()),
            display_name: format!("Version {id}"),
            channel,
            published,
            game_versions: game_versions.iter().map(|v| v.to_string()).collect(),
            loaders: loaders
                .iter()
                .map(|loader| LoaderTag::new(*loader, *loader))
                .collect(),
            files: Vec::new(),
        }
    }

    #[test]
    fn recommendations_follow_channel_stability_and_newer_prereleases() {
        let t = |day: i64| OffsetDateTime::from_unix_timestamp(day * 86_400).unwrap();
        let versions = vec![
            version("release", Channel::Release, t(10), &["1.21.1"], &["fabric"]),
            version("beta", Channel::Beta, t(11), &["1.21.1"], &["fabric"]),
            version("old-beta", Channel::Beta, t(9), &["1.21.1"], &["fabric"]),
            version("alpha", Channel::Alpha, t(12), &["1.21.1"], &["fabric"]),
            version(
                "old-release",
                Channel::Release,
                t(8),
                &["1.21.1"],
                &["fabric"],
            ),
            version(
                "wrong-version",
                Channel::Release,
                t(20),
                &["1.20.1"],
                &["fabric"],
            ),
        ];

        let picked = recommend(&versions, Some("1.21.1"), Some("fabric"));
        let ids: Vec<_> = picked.iter().map(|version| version.id.as_str()).collect();
        assert_eq!(ids, ["alpha", "beta", "release"]);

        let versions = vec![
            version("release", Channel::Release, t(10), &["1.21.1"], &["fabric"]),
            version("beta", Channel::Beta, t(12), &["1.21.1"], &["fabric"]),
            version("alpha", Channel::Alpha, t(11), &["1.21.1"], &["fabric"]),
        ];
        let picked = recommend(&versions, Some("1.21.1"), Some("fabric"));
        let ids: Vec<_> = picked.iter().map(|version| version.id.as_str()).collect();
        assert_eq!(ids, ["beta", "release"]);
        assert!(recommend(&versions, Some("1.12.2"), Some("fabric")).is_empty());
    }

    #[test]
    fn game_versions_put_current_first_then_newest_naturally() {
        let versions = ["1.9", "1.12.2", "1.21.1", "1.20.1", "26.4.1"]
            .into_iter()
            .map(str::to_string)
            .collect();
        let ordered = sort_game_versions(versions, Some("1.12.2"));
        assert_eq!(ordered, ["1.12.2", "26.4.1", "1.21.1", "1.20.1", "1.9"]);
    }
}
