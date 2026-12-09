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
    pub groups: Vec<UrlGroup>,
}

impl MirrorSet {
    pub fn new(groups: Vec<UrlGroup>) -> Self {
        Self { groups }
    }

    /// 找到 `url` 所属的组与匹配前缀之后的后缀。
    ///
    /// `include_mirrors` 为 `false` 时只匹配官方 base：运行时地址（尤其是 bmclapi 独有的
    /// 接口路径）不能因为落在镜像站点根下就被误判成官方地址。
    fn split_with<'a>(
        &'a self,
        url: &'a str,
        include_mirrors: bool,
    ) -> Option<(&'a UrlGroup, &'a str)> {
        let mut best: Option<(usize, &UrlGroup)> = None;
        for group in &self.groups {
            let mirrors = if include_mirrors {
                group.mirrors.as_slice()
            } else {
                &[]
            };
            for base in group.official.iter().chain(mirrors.iter()) {
                if !matches_base(url, base) {
                    continue;
                }
                let better = best.is_none_or(|(len, _)| base.len() > len);
                if better {
                    best = Some((base.len(), group));
                }
            }
        }
        best.map(|(len, group)| (group, &url[len..]))
    }

    /// 按策略展开成候选地址（保序去重）。
    ///
    /// 只按**官方** base 识别 `url`；镜像地址应先由调用方还原成官方地址（例如文档解析
    /// 后调用 [`MirrorSet::resolve_official_urls`]）。认不出时原样返回。镜像之间的顺序
    /// 就是 [`UrlGroup::mirrors`] 的顺序，官方源的位置由 `policy` 决定。
    pub fn candidates(&self, policy: MirrorPolicy, url: &str) -> Vec<String> {
        let Some((group, suffix)) = self.split_with(url, false) else {
            return vec![url.to_string()];
        };

        let official = group.official.first().map(String::as_str);
        let mirrors: Vec<&str> = group.mirrors.iter().map(String::as_str).collect();

        let mut out = Vec::new();
        match policy {
            MirrorPolicy::OfficialOnly => {
                push_candidate(&mut out, official, suffix);
            }
            MirrorPolicy::OfficialFirst => {
                push_candidate(&mut out, official, suffix);
                for mirror in &mirrors {
                    push_candidate(&mut out, Some(mirror), suffix);
                }
            }
            MirrorPolicy::MirrorFirst => {
                for mirror in &mirrors {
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

    /// 把属于某个组的地址还原成官方地址；认不出时原样返回。
    ///
    /// 多个组可能共享同一个镜像 base（例如 bmclapi 的 `/maven` 同时对应 Mojang、
    /// Forge 与 Fabric 的仓库），此时按 [`MirrorSet::groups`] 的顺序取第一个匹配的组。
    pub fn official_url(&self, url: &str) -> String {
        match self.split_with(url, true) {
            Some((group, suffix)) => match group.official.first() {
                Some(official) => format!("{official}{suffix}"),
                None => url.to_string(),
            },
            None => url.to_string(),
        }
    }

    /// 把文档里所有属于已知组的地址还原成官方地址，返回改写的个数。
    pub fn resolve_official_urls(&self, value: &mut impl UrlFields) -> usize {
        let mut changed = 0;
        value.for_each_url_mut(&mut |url| {
            let resolved = self.official_url(url);
            if resolved != *url {
                *url = resolved;
                changed += 1;
            }
        });
        changed
    }
}

/// 一个文档结构体里所有"下载地址"字段的遍历。
///
/// 有了它，[`MirrorSet::resolve_official_urls`] 就能对所有文档类型通用；新增字段时只需要
/// 在 `for_each_url_mut` 里补一行。
pub trait UrlFields {
    fn for_each_url_mut(&mut self, f: &mut dyn FnMut(&mut String));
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
        // 镜像地址不在 candidates 阶段改写，避免把镜像站点上不属于官方根的路径误判；
        // 文档里的镜像地址应先经 `official_url` / `resolve_official_urls` 还原。
        let mirror_url = "https://mirror.example/maven/a.jar";
        assert_eq!(
            set.candidates(MirrorPolicy::MirrorFirst, mirror_url),
            vec![mirror_url.to_string()]
        );
        assert_eq!(set.official_url(mirror_url), "https://maven.example/a.jar");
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
        assert_eq!(set.official_url(url), url);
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
        assert_eq!(set.official_url(sibling), sibling);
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

    #[test]
    fn mirror_urls_are_reduced_to_official_urls() {
        let set = set();
        assert_eq!(
            set.official_url("https://mirror.example/maven/a.jar"),
            "https://maven.example/a.jar"
        );
        assert_eq!(
            set.official_url("https://mirror.example/mc/game.json"),
            "https://meta.example/mc/game.json"
        );
    }

    struct Doc(Vec<String>);

    impl UrlFields for Doc {
        fn for_each_url_mut(&mut self, f: &mut dyn FnMut(&mut String)) {
            for url in &mut self.0 {
                f(url);
            }
        }
    }

    #[test]
    fn document_fields_are_resolved_in_place() {
        let set = set();
        let mut doc = Doc(vec![
            "https://mirror.example/maven/a.jar".to_string(),
            "https://example.com/b.jar".to_string(),
        ]);

        assert_eq!(set.resolve_official_urls(&mut doc), 1);
        assert_eq!(doc.0[0], "https://maven.example/a.jar");
        assert_eq!(doc.0[1], "https://example.com/b.jar");
    }
}
