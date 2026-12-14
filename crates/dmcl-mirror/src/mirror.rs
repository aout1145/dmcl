//! 镜像策略与 base 分组。
//!
//! 文档和调用方始终使用真实 URL；一个 [`UrlGroup`] 把一个官方 base（以及它的等价域名）
//! 与若干镜像 base 归成一组，[`MirrorSet::candidates`] 通过前缀匹配生成候选地址。
//! 这里不认识任何具体平台，根表由调用方构造。

/// 镜像使用策略。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MirrorPolicy {
    /// 仅使用官方源。
    OfficialOnly,
    /// 官方源优先，失败再试镜像源。
    OfficialFirst,
    /// 镜像源优先，失败再回官方源。
    MirrorFirst,
}

/// 一组等价的下载根。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlGroup {
    /// 官方 base；第一个是规范地址，其余是等价域名。
    pub official: Vec<String>,
    /// 按优先级排列的镜像 base；每个镜像一个。
    ///
    /// 不覆盖这个根的镜像直接不出现，因此部分镜像不会把不相关的官方地址提前。
    pub mirrors: Vec<String>,
}

impl UrlGroup {
    pub fn new(
        official: impl IntoIterator<Item = String>,
        mirrors: impl IntoIterator<Item = String>,
    ) -> Self {
        Self {
            official: official.into_iter().collect(),
            mirrors: mirrors.into_iter().collect(),
        }
    }
}

/// 官方源与若干镜像的分组表。
///
/// 组的顺序有意义：地址同时匹配多个组时取最长的 base，长度相同则取靠前的组。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MirrorSet {
    groups: Vec<UrlGroup>,
}

impl MirrorSet {
    pub fn new(groups: Vec<UrlGroup>) -> Self {
        Self { groups }
    }

    /// 按策略展开成候选地址（保序去重）。
    ///
    /// 只按**官方** base 识别 `url`：运行时地址（尤其是 bmclapi 独有的接口路径）不能
    /// 因为落在镜像站点根下就被误判成官方地址。认不出时原样返回。镜像之间的顺序就是
    /// [`UrlGroup::mirrors`] 的顺序，官方源的位置由 `policy` 决定。
    pub fn candidates(&self, policy: MirrorPolicy, url: &str) -> Vec<String> {
        // 取最长的匹配官方 base，同时拿到它后面的后缀。
        let mut best: Option<(usize, &UrlGroup)> = None;
        for group in &self.groups {
            for base in &group.official {
                if !matches_base(url, base) {
                    continue;
                }
                if best.is_none_or(|(len, _)| base.len() > len) {
                    best = Some((base.len(), group));
                }
            }
        }
        let Some((len, group)) = best else {
            return vec![url.to_string()];
        };
        let suffix = &url[len..];

        let official = group.official.first().map(String::as_str);

        let mut out = Vec::new();
        match policy {
            MirrorPolicy::OfficialOnly => {
                push_candidate(&mut out, official, suffix);
            }
            MirrorPolicy::OfficialFirst => {
                push_candidate(&mut out, official, suffix);
                for mirror in &group.mirrors {
                    push_candidate(&mut out, Some(mirror), suffix);
                }
            }
            MirrorPolicy::MirrorFirst => {
                for mirror in &group.mirrors {
                    push_candidate(&mut out, Some(mirror), suffix);
                }
                push_candidate(&mut out, official, suffix);
            }
        }
        if out.is_empty() {
            out.push(url.to_string());
        }
        out
    }
}

/// `url` 是否以 `base` 开头，且 base 之后是路径分隔符或已到结尾。
///
/// 只做 `starts_with` 会让 `https://maven.example.evil` 被当成 `https://maven.example`。
fn matches_base(url: &str, base: &str) -> bool {
    url.strip_prefix(base)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

fn push_candidate(out: &mut Vec<String>, base: Option<&str>, suffix: &str) {
    let Some(base) = base else {
        return;
    };
    let url = format!("{base}{suffix}");
    if !out.contains(&url) {
        out.push(url);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(official: &[&str], mirrors: &[&str]) -> UrlGroup {
        UrlGroup::new(
            official.iter().map(|base| (*base).to_string()),
            mirrors.iter().map(|base| (*base).to_string()),
        )
    }

    fn set() -> MirrorSet {
        MirrorSet::new(vec![
            group(
                &["https://maven.example", "https://maven2.example"],
                &["https://mirror.example/maven"],
            ),
            group(&["https://meta.example"], &["https://mirror.example"]),
            group(&["https://data.example"], &[]),
            group(&["https://neo.example"], &["https://neo-mirror.example"]),
        ])
    }

    #[test]
    fn policy_order_puts_the_official_source_where_the_policy_says() {
        let set = set();
        let url = "https://maven.example/a.jar";
        assert_eq!(
            set.candidates(MirrorPolicy::OfficialOnly, url),
            vec![url.to_string()]
        );
        assert_eq!(
            set.candidates(MirrorPolicy::OfficialFirst, url),
            vec![
                "https://maven.example/a.jar".to_string(),
                "https://mirror.example/maven/a.jar".to_string(),
            ]
        );
        assert_eq!(
            set.candidates(MirrorPolicy::MirrorFirst, url),
            vec![
                "https://mirror.example/maven/a.jar".to_string(),
                "https://maven.example/a.jar".to_string(),
            ]
        );
    }

    #[test]
    fn runtime_urls_only_match_official_bases() {
        let set = set();
        // 等价官方域名归一到规范地址。
        assert_eq!(
            set.candidates(MirrorPolicy::OfficialOnly, "https://maven2.example/a.jar"),
            vec!["https://maven.example/a.jar".to_string()]
        );
        // 镜像地址不在 candidates 阶段改写，避免把镜像站点上不属于官方根的路径误判。
        let mirror_url = "https://mirror.example/maven/a.jar";
        assert_eq!(
            set.candidates(MirrorPolicy::MirrorFirst, mirror_url),
            vec![mirror_url.to_string()]
        );
    }

    #[test]
    fn groups_without_mirrors_fall_back_to_the_official_url() {
        let set = set();
        assert_eq!(
            set.candidates(MirrorPolicy::MirrorFirst, "https://data.example/x"),
            vec!["https://data.example/x".to_string()]
        );
    }

    #[test]
    fn unknown_hosts_are_left_alone() {
        let set = set();
        let url = "https://example.com/a.jar";
        assert_eq!(
            set.candidates(MirrorPolicy::MirrorFirst, url),
            vec![url.to_string()]
        );
    }

    #[test]
    fn base_prefixes_require_a_path_boundary() {
        let set = set();
        // 只是同一个字符串前缀、并不是同一个站点的地址不能被识别成已知 base。
        let sibling = "https://maven.example.evil/a.jar";
        assert_eq!(
            set.candidates(MirrorPolicy::MirrorFirst, sibling),
            vec![sibling.to_string()]
        );
    }

    #[test]
    fn identical_candidates_are_removed() {
        let set = MirrorSet::new(vec![group(
            &["https://maven.example"],
            &["https://maven.example"],
        )]);
        assert_eq!(
            set.candidates(MirrorPolicy::OfficialFirst, "https://maven.example/a.jar"),
            vec!["https://maven.example/a.jar".to_string()]
        );
    }
}
