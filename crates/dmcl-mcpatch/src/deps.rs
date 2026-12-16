//! 补丁依赖：声明式地描述对 Minecraft、libraries 与其他补丁的要求。
//!
//! 依赖统一对照 `dmcl-patches[0]` 的原版快照判断：Minecraft 版本与 libraries 版本使用
//! 统一的 `version` 约束（精确版本、版本列表或 `min`/`max` 范围），也可以给 Minecraft
//! 指定发布时间范围 `released`。Minecraft 的 `version` 范围虽然允许，但快照、预发布版
//! 和远古版本的版本号不一定能按版本号比较，跨较大范围时建议使用 `released` 发布时间。
//!
//! 其他补丁用补丁 id 和可选的 `version` 约束声明；补丁间的依赖还要求依赖项排在依赖者
//! 之前。

use std::collections::{BTreeMap, BTreeSet};

use anyhow::{bail, Context, Result};
use dmcl_mcmeta::maven::lib_name_get_version;
use dmcl_mcmeta::vanilla::{Library, VersionJson as VanillaJson};
use serde::{Deserialize, Serialize};
use time::format_description::well_known::{Iso8601, Rfc3339};
use time::{Date, OffsetDateTime, UtcOffset};
use version_compare::Cmp;

use crate::patch::VersionJsonPatch;
use crate::version_json::VersionJson;

/// 补丁依赖里的版本范围：`min <= version < max`。
///
/// 与 Mojang 版本 JSON 规则里的区间各自独立定义；这里只接受 `min` / `max`，不保留
/// 未知字段，也不与 MC 元数据的规则模型耦合。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionRange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<String>,
}

impl VersionRange {
    /// `min <= version < max`；无法比较的版本一律视为不命中。
    pub fn matches(&self, version: &str) -> bool {
        if let Some(min) = &self.min {
            match version_compare::compare(version, min) {
                Ok(Cmp::Lt) | Err(()) => return false,
                Ok(_) => {}
            }
        }
        if let Some(max) = &self.max {
            match version_compare::compare(version, max) {
                Ok(Cmp::Lt) => {}
                Ok(_) | Err(()) => return false,
            }
        }
        true
    }
}

/// 统一的版本约束：JSON 中直接写字符串（精确版本）、数组（允许列表）或
/// `{ "min": "...", "max": "..." }`（范围，`min` 含、`max` 不含）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum VersionConstraint {
    Exact(String),
    OneOf(Vec<String>),
    Range(VersionRange),
}

impl VersionConstraint {
    pub fn exact(version: impl Into<String>) -> Self {
        Self::Exact(version.into())
    }

    pub fn one_of(versions: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self::OneOf(versions.into_iter().map(Into::into).collect())
    }

    pub fn range(min: Option<impl Into<String>>, max: Option<impl Into<String>>) -> Self {
        Self::Range(VersionRange {
            min: min.map(Into::into),
            max: max.map(Into::into),
        })
    }

    pub fn matches(&self, actual: &str) -> bool {
        match self {
            Self::Exact(expected) => actual == expected,
            Self::OneOf(versions) => versions.iter().any(|version| version == actual),
            Self::Range(range) => range.matches(actual),
        }
    }

    fn validate(&self) -> Result<()> {
        match self {
            Self::Exact(version) => {
                if version.trim().is_empty() {
                    bail!("版本不能为空");
                }
            }
            Self::OneOf(versions) => {
                if versions.is_empty() {
                    bail!("版本列表不能为空");
                }
                if versions.iter().any(|version| version.trim().is_empty()) {
                    bail!("版本列表不能包含空版本");
                }
            }
            Self::Range(range) => {
                if range.min.is_none() && range.max.is_none() {
                    bail!("版本范围至少要指定 min 或 max");
                }
                if range
                    .min
                    .as_deref()
                    .is_some_and(|value| value.trim().is_empty())
                    || range
                        .max
                        .as_deref()
                        .is_some_and(|value| value.trim().is_empty())
                {
                    bail!("版本范围不能包含空边界");
                }
            }
        }
        Ok(())
    }

    fn describe(&self) -> String {
        match self {
            Self::Exact(version) => version.clone(),
            Self::OneOf(versions) => versions.join(" / "),
            Self::Range(range) => match (&range.min, &range.max) {
                (Some(min), Some(max)) => format!("{min} 至 {max}（不含 {max}）"),
                (Some(min), None) => format!("{min} 及以后"),
                (None, Some(max)) => format!("{max} 以前"),
                (None, None) => "任意版本".to_string(),
            },
        }
    }
}

/// 对 Minecraft 版本的要求。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct MinecraftRequirement {
    /// 版本约束；跨较大范围时建议改用 `released`，避免快照 / 预发布版无法比较。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<VersionConstraint>,
    /// 版本发布时间范围；两端都是闭区间。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub released: Option<ReleaseRange>,
}

/// Minecraft 版本发布时间范围（闭区间）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ReleaseRange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until: Option<String>,
}

impl ReleaseRange {
    /// 按发布时间判断是否落在闭区间内；发布时间或边界无法解析时返回 `None`。
    pub fn matches(&self, release_time: &str) -> Option<bool> {
        let actual = parse_release_date(release_time)?;
        if let Some(since) = self.since.as_deref() {
            let since = parse_release_date(since)?;
            if actual < since {
                return Some(false);
            }
        }
        if let Some(until) = self.until.as_deref() {
            let until = parse_release_date(until)?;
            if actual > until {
                return Some(false);
            }
        }
        Some(true)
    }
}

/// 对原版 libraries 中某个库的依赖。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LibraryRequirement {
    /// Maven 坐标的 `group:artifact`，不含版本与 classifier。
    pub name: String,
    /// 版本约束；省略表示任意版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<VersionConstraint>,
}

/// 对另一个补丁的依赖。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PatchReference {
    pub id: String,
    /// 版本约束；省略表示任意版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<VersionConstraint>,
}

/// 一条补丁依赖 / 冲突声明；JSON 中用 `kind` 区分目标类型。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PatchRequirement {
    Minecraft(MinecraftRequirement),
    Library(LibraryRequirement),
    Patch(PatchReference),
}

impl PatchRequirement {
    pub fn minecraft_version(version: VersionConstraint) -> Self {
        Self::Minecraft(MinecraftRequirement {
            version: Some(version),
            released: None,
        })
    }

    pub fn minecraft_equals(version: impl Into<String>) -> Self {
        Self::minecraft_version(VersionConstraint::exact(version))
    }

    pub fn minecraft_versions(versions: impl IntoIterator<Item = impl Into<String>>) -> Self {
        Self::minecraft_version(VersionConstraint::one_of(versions))
    }

    pub fn minecraft_release(
        since: Option<impl Into<String>>,
        until: Option<impl Into<String>>,
    ) -> Self {
        Self::Minecraft(MinecraftRequirement {
            version: None,
            released: Some(ReleaseRange {
                since: since.map(Into::into),
                until: until.map(Into::into),
            }),
        })
    }

    pub fn library(name: impl Into<String>, version: Option<VersionConstraint>) -> Self {
        Self::Library(LibraryRequirement {
            name: name.into(),
            version,
        })
    }

    pub fn patch(id: impl Into<String>, version: Option<VersionConstraint>) -> Self {
        Self::Patch(PatchReference {
            id: id.into(),
            version,
        })
    }

    /// 这条声明引用的补丁 id；仅 `kind = "patch"` 时有值。
    pub fn patch_id(&self) -> Option<&str> {
        match self {
            Self::Patch(reference) => Some(&reference.id),
            Self::Minecraft(_) | Self::Library(_) => None,
        }
    }

    /// 检查声明本身是否合法（字段不为空、坐标格式正确等），不检查是否满足。
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Minecraft(requirement) => {
                if requirement.version.is_none() && requirement.released.is_none() {
                    bail!("Minecraft 依赖至少要指定 version 或 released");
                }
                if let Some(version) = &requirement.version {
                    version.validate().context("Minecraft")?;
                }
                if let Some(release) = &requirement.released {
                    if release.since.is_none() && release.until.is_none() {
                        bail!("Minecraft 发布时间范围至少要指定 since 或 until");
                    }
                    for (name, value) in [
                        ("since", release.since.as_deref()),
                        ("until", release.until.as_deref()),
                    ] {
                        if let Some(value) = value {
                            if parse_release_date(value).is_none() {
                                bail!("Minecraft 发布时间范围的 {name} 无法解析：{value}");
                            }
                        }
                    }
                }
            }
            Self::Library(requirement) => {
                let Some((group, artifact)) = coordinate_parts(&requirement.name) else {
                    bail!(
                        "库依赖的 name 必须是 group:artifact 格式：{}",
                        requirement.name
                    );
                };
                if requirement.name != format!("{group}:{artifact}") {
                    bail!(
                        "库依赖的 name 只能包含 group:artifact：{}",
                        requirement.name
                    );
                }
                if let Some(version) = &requirement.version {
                    version.validate().context("库依赖")?;
                }
            }
            Self::Patch(reference) => {
                if reference.id.trim().is_empty() {
                    bail!("补丁依赖缺少 id");
                }
                if let Some(version) = &reference.version {
                    version.validate().context("补丁依赖")?;
                }
            }
        }
        Ok(())
    }
}

/// 依赖列表里是否声明了对指定补丁 id（大小写不敏感）的依赖。
pub fn requires_patch(requirements: &[PatchRequirement], id: &str) -> bool {
    requirements.iter().any(|requirement| {
        requirement
            .patch_id()
            .is_some_and(|patch_id| patch_id.eq_ignore_ascii_case(id))
    })
}

/// 当前原版快照提供的信息，以及已经应用的补丁。
#[derive(Debug, Clone, Copy)]
pub struct DependencyContext<'a> {
    pub minecraft_id: Option<&'a str>,
    pub release_time: Option<&'a str>,
    pub libraries: &'a [Library],
    pub patches: &'a [PatchVersion<'a>],
}

impl<'a> DependencyContext<'a> {
    pub fn from_base(base: &'a VanillaJson, patches: &'a [PatchVersion<'a>]) -> Self {
        Self {
            minecraft_id: base.id.as_deref().filter(|id| !id.is_empty()),
            release_time: base.release_time.as_deref(),
            libraries: &base.libraries,
            patches,
        }
    }
}

/// 依赖检查时看到的已选补丁。
#[derive(Debug, Clone, Copy)]
pub struct PatchVersion<'a> {
    pub id: &'a str,
    pub version: &'a str,
}

/// 一个补丁的依赖声明视图，供统一校验与排序使用。
#[derive(Debug, Clone, Copy)]
pub struct PatchDependencyView<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub version: &'a str,
    pub requires: &'a [PatchRequirement],
    pub conflicts: &'a [PatchRequirement],
}

impl<'a> From<&'a VersionJsonPatch> for PatchDependencyView<'a> {
    fn from(patch: &'a VersionJsonPatch) -> Self {
        Self {
            id: &patch.id,
            name: &patch.name,
            version: &patch.version,
            requires: &patch.requires,
            conflicts: &patch.conflicts,
        }
    }
}

/// 检查一个补丁的依赖与冲突，返回所有不满足项的中文说明。
pub fn check_patch(
    requires: &[PatchRequirement],
    conflicts: &[PatchRequirement],
    ctx: &DependencyContext<'_>,
) -> Vec<String> {
    let mut issues = Vec::new();
    for requirement in requires {
        if let Err(err) = requirement.validate() {
            issues.push(format!("依赖声明无效：{err:#}"));
            continue;
        }
        if let Some(issue) = check_requirement(requirement, ctx) {
            issues.push(issue);
        }
    }
    for conflict in conflicts {
        if let Err(err) = conflict.validate() {
            issues.push(format!("冲突声明无效：{err:#}"));
            continue;
        }
        if check_requirement(conflict, ctx).is_none() {
            issues.push(format!("与 {} 冲突", describe_requirement(conflict)));
        }
    }
    issues
}

/// 校验补丁集合的依赖与冲突，并返回按稳定拓扑顺序排好的下标。
///
/// 依赖必须排在依赖者之前；同一批可用的补丁尽量保持调用方给出的原子在顺序。
pub fn check_and_order_patches(
    base: &VanillaJson,
    patches: &[PatchDependencyView<'_>],
) -> Result<Vec<usize>, Vec<String>> {
    let mut issues = Vec::new();

    let mut ids = BTreeMap::new();
    for (index, patch) in patches.iter().enumerate() {
        let key = patch.id.to_ascii_lowercase();
        if key.trim().is_empty() {
            issues.push(format!("第 {} 个补丁缺少 id", index + 1));
            continue;
        }
        if let Some(previous) = ids.insert(key, index) {
            issues.push(format!(
                "补丁 id「{}」重复（第 {} 个与第 {} 个）",
                patch.id,
                previous + 1,
                index + 1
            ));
        }
    }

    let versions: Vec<PatchVersion<'_>> = patches
        .iter()
        .map(|patch| PatchVersion {
            id: patch.id,
            version: patch.version,
        })
        .collect();
    let ctx = DependencyContext::from_base(base, &versions);
    for patch in patches {
        let display = display_name(patch.name, patch.id);
        for issue in check_patch(patch.requires, patch.conflicts, &ctx) {
            issues.push(format!("补丁「{display}」{issue}"));
        }
    }

    let mut edges: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); patches.len()];
    for (index, patch) in patches.iter().enumerate() {
        for requirement in patch.requires {
            if let PatchRequirement::Patch(reference) = requirement {
                let key = reference.id.to_ascii_lowercase();
                if let Some(&target) = ids.get(&key) {
                    if target == index {
                        issues.push(format!(
                            "补丁「{}」不能依赖自身",
                            display_name(patch.name, patch.id)
                        ));
                    } else {
                        edges[target].insert(index);
                    }
                }
            }
        }
    }

    if !issues.is_empty() {
        return Err(issues);
    }

    let mut indegree = vec![0usize; patches.len()];
    for targets in &edges {
        for &target in targets {
            indegree[target] += 1;
        }
    }
    let mut ready: BTreeSet<usize> = indegree
        .iter()
        .enumerate()
        .filter_map(|(index, &degree)| (degree == 0).then_some(index))
        .collect();
    let mut order = Vec::with_capacity(patches.len());
    while let Some(index) = ready.pop_first() {
        order.push(index);
        for &target in &edges[index] {
            indegree[target] -= 1;
            if indegree[target] == 0 {
                ready.insert(target);
            }
        }
    }
    if order.len() != patches.len() {
        let remaining: Vec<&str> = patches
            .iter()
            .enumerate()
            .filter(|(index, _)| !order.contains(index))
            .map(|(_, patch)| patch.id)
            .collect();
        issues.push(format!("补丁依赖出现循环：{}", remaining.join("、")));
        return Err(issues);
    }
    Ok(order)
}

/// 检查一份 `dmcl-patches` 文档的依赖、冲突与依赖顺序。
///
/// 不是 Dacite 创建的版本（没有 patch 历史）返回空列表。
pub fn check_document_patches(document: &VersionJson) -> Vec<String> {
    if document.patches.is_empty() {
        return Vec::new();
    }
    let base = match document.base() {
        Ok(base) => base,
        Err(err) => return vec![format!("无法解析原版快照：{err:#}")],
    };
    let patches = match document.applied_patches() {
        Ok(patches) => patches,
        Err(err) => return vec![format!("无法解析补丁历史：{err:#}")],
    };
    let views: Vec<PatchDependencyView<'_>> =
        patches.iter().map(PatchDependencyView::from).collect();
    let order = match check_and_order_patches(&base, &views) {
        Ok(order) => order,
        Err(issues) => return issues,
    };
    if order
        .iter()
        .enumerate()
        .all(|(index, &ordered)| index == ordered)
    {
        return Vec::new();
    }

    let mut issues = Vec::new();
    for (index, patch) in patches.iter().enumerate() {
        for requirement in &patch.requires {
            let PatchRequirement::Patch(reference) = requirement else {
                continue;
            };
            let Some(target) = patches
                .iter()
                .position(|other| other.id.eq_ignore_ascii_case(&reference.id))
            else {
                continue;
            };
            if target > index {
                let patch_name = display_name(&patch.name, &patch.id);
                let target_name = display_name(&patches[target].name, &patches[target].id);
                issues.push(format!(
                    "补丁「{patch_name}」依赖「{target_name}」，但「{target_name}」排在后面"
                ));
            }
        }
    }
    issues
}

/// 解析版本清单的 `releaseTime`（RFC 3339）或 `YYYY-MM-DD`。
pub fn parse_release_date(value: &str) -> Option<Date> {
    if let Ok(datetime) = OffsetDateTime::parse(value, &Rfc3339) {
        return Some(datetime.to_offset(UtcOffset::UTC).date());
    }
    Date::parse(value, &Iso8601::DATE).ok()
}

fn display_name<'a>(name: &'a str, id: &'a str) -> &'a str {
    if name.trim().is_empty() {
        id
    } else {
        name
    }
}

fn check_requirement(
    requirement: &PatchRequirement,
    ctx: &DependencyContext<'_>,
) -> Option<String> {
    match requirement {
        PatchRequirement::Minecraft(requirement) => {
            if let Some(version) = &requirement.version {
                match ctx.minecraft_id {
                    Some(actual) if version.matches(actual) => {}
                    Some(actual) => {
                        return Some(format!(
                            "需要 Minecraft 版本 {}，当前为 {actual}",
                            version.describe()
                        ));
                    }
                    None => {
                        return Some(format!(
                            "需要 Minecraft 版本 {}，当前无法确定 Minecraft 版本",
                            version.describe()
                        ));
                    }
                }
            }
            if let Some(release) = &requirement.released {
                let range = describe_release(release);
                let Some(actual) = ctx.release_time else {
                    return Some(format!(
                        "需要 Minecraft 发布时间在 {range}，但无法确定当前版本的发布时间"
                    ));
                };
                match release.matches(actual) {
                    Some(true) => {}
                    Some(false) => {
                        return Some(format!(
                            "需要 Minecraft 发布时间在 {range}，当前为 {actual}"
                        ));
                    }
                    None => {
                        return Some(format!(
                            "需要 Minecraft 发布时间在 {range}，但无法确定当前版本的发布时间"
                        ));
                    }
                }
            }
            None
        }
        PatchRequirement::Library(requirement) => check_library(requirement, ctx),
        PatchRequirement::Patch(reference) => {
            let Some(actual) = ctx
                .patches
                .iter()
                .find(|patch| patch.id.eq_ignore_ascii_case(&reference.id))
            else {
                return Some(match &reference.version {
                    Some(version) => format!(
                        "需要补丁「{}」版本 {}，但补丁不存在",
                        reference.id,
                        version.describe()
                    ),
                    None => format!("需要补丁「{}」，但补丁不存在", reference.id),
                });
            };
            if let Some(version) = &reference.version {
                if !version.matches(actual.version) {
                    return Some(format!(
                        "需要补丁「{}」版本 {}，当前为 {}",
                        reference.id,
                        version.describe(),
                        actual.version
                    ));
                }
            }
            None
        }
    }
}

fn check_library(requirement: &LibraryRequirement, ctx: &DependencyContext<'_>) -> Option<String> {
    let matching: Vec<&Library> = ctx
        .libraries
        .iter()
        .filter(|library| library_coordinate_matches(&library.name, &requirement.name))
        .collect();
    if matching.is_empty() {
        return Some(format!(
            "需要库 {}，但原版版本里没有这个库",
            describe_library(requirement)
        ));
    }
    if requirement.version.as_ref().is_none_or(|version| {
        matching
            .iter()
            .any(|library| version.matches(&lib_name_get_version(&library.name)))
    }) {
        return None;
    }
    let mut versions: Vec<String> = matching
        .iter()
        .map(|library| lib_name_get_version(&library.name))
        .collect();
    versions.sort();
    versions.dedup();
    Some(format!(
        "需要库 {}，当前版本为 {}",
        describe_library(requirement),
        versions.join(" / ")
    ))
}

fn library_coordinate_matches(library: &str, required: &str) -> bool {
    let Some((group, artifact)) = coordinate_parts(library) else {
        return false;
    };
    required
        .split_once(':')
        .is_some_and(|(req_group, req_artifact)| req_group == group && req_artifact == artifact)
}

fn coordinate_parts(name: &str) -> Option<(&str, &str)> {
    let coordinate = name.split('@').next().unwrap_or(name);
    let mut parts = coordinate.split(':');
    let group = parts.next()?;
    let artifact = parts.next()?;
    (!group.is_empty() && !artifact.is_empty()).then_some((group, artifact))
}

fn describe_release(release: &ReleaseRange) -> String {
    match (&release.since, &release.until) {
        (Some(since), Some(until)) => format!("{since} 至 {until}"),
        (Some(since), None) => format!("{since} 及以后"),
        (None, Some(until)) => format!("{until} 及以前"),
        (None, None) => "任意时间".to_string(),
    }
}

fn describe_library(requirement: &LibraryRequirement) -> String {
    let mut text = requirement.name.clone();
    if let Some(version) = &requirement.version {
        text.push_str(&format!(" 版本 {}", version.describe()));
    }
    text
}

fn describe_requirement(requirement: &PatchRequirement) -> String {
    match requirement {
        PatchRequirement::Minecraft(requirement) => {
            if let Some(version) = &requirement.version {
                format!("Minecraft 版本 {}", version.describe())
            } else if let Some(release) = &requirement.released {
                format!("Minecraft 发布时间 {}", describe_release(release))
            } else {
                "Minecraft".to_string()
            }
        }
        PatchRequirement::Library(requirement) => format!("库 {}", describe_library(requirement)),
        PatchRequirement::Patch(reference) => match &reference.version {
            Some(version) => format!("补丁「{}」版本 {}", reference.id, version.describe()),
            None => format!("补丁「{}」", reference.id),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use dmcl_mcmeta::vanilla::Library;
    use serde_json::json;

    fn base(id: &str, release_time: &str, libraries: &[&str]) -> VanillaJson {
        VanillaJson {
            id: Some(id.to_string()),
            release_time: Some(release_time.to_string()),
            libraries: libraries
                .iter()
                .map(|name| Library {
                    name: name.to_string(),
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }
    }

    #[test]
    fn requirement_json_uses_a_single_version_field() {
        let requirement: PatchRequirement = serde_json::from_str(
            r#"{"kind":"library","name":"org.lwjgl.lwjgl:lwjgl","version":["2.9.1","2.9.4-nightly-20150209"]}"#,
        )
        .unwrap();
        assert_eq!(
            requirement,
            PatchRequirement::library(
                "org.lwjgl.lwjgl:lwjgl",
                Some(VersionConstraint::one_of([
                    "2.9.1",
                    "2.9.4-nightly-20150209"
                ]))
            )
        );

        let released: PatchRequirement = serde_json::from_str(
            r#"{"kind":"minecraft","released":{"since":"2014-02-26","until":"2017-09-18"}}"#,
        )
        .unwrap();
        assert_eq!(
            released,
            PatchRequirement::minecraft_release(Some("2014-02-26"), Some("2017-09-18"))
        );

        let range: PatchRequirement =
            serde_json::from_str(r#"{"kind":"minecraft","version":{"min":"1.7.5","max":"1.13"}}"#)
                .unwrap();
        assert_eq!(
            range,
            PatchRequirement::minecraft_version(VersionConstraint::range(
                Some("1.7.5"),
                Some("1.13")
            ))
        );
    }

    #[test]
    fn minecraft_requirements_use_version_constraints_and_release_ranges() {
        let base = base("1.12.2", "2017-09-18T11:20:00+00:00", &[]);
        let ctx = DependencyContext::from_base(&base, &[]);

        for requirement in [
            PatchRequirement::minecraft_equals("1.12.2"),
            PatchRequirement::minecraft_versions(["1.12.1", "1.12.2"]),
            PatchRequirement::minecraft_release(Some("2014-02-26"), Some("2017-09-18")),
        ] {
            assert!(
                check_patch(std::slice::from_ref(&requirement), &[], &ctx).is_empty(),
                "{requirement:?}"
            );
        }

        let bad = check_patch(
            &[
                PatchRequirement::minecraft_equals("1.20.1"),
                PatchRequirement::minecraft_release(Some("2018-01-01"), None::<&str>),
            ],
            &[],
            &ctx,
        );
        assert_eq!(bad.len(), 2, "{bad:?}");
        assert!(bad[0].contains("1.20.1"), "{bad:?}");
        assert!(bad[1].contains("2018-01-01"), "{bad:?}");
    }

    #[test]
    fn library_requirements_match_coordinate_and_version() {
        let base = base(
            "1.8.9",
            "2015-12-09T10:00:00+00:00",
            &[
                "org.lwjgl.lwjgl:lwjgl:2.9.4-nightly-20150209",
                "org.lwjgl.lwjgl:lwjgl-platform:2.9.4-nightly-20150209:natives-linux",
            ],
        );
        let ctx = DependencyContext::from_base(&base, &[]);

        assert!(check_patch(
            &[PatchRequirement::library(
                "org.lwjgl.lwjgl:lwjgl",
                Some(VersionConstraint::one_of(["2.9.4-nightly-20150209"])),
            )],
            &[],
            &ctx,
        )
        .is_empty());

        let issues = check_patch(
            &[
                PatchRequirement::library(
                    "org.lwjgl.lwjgl:lwjgl",
                    Some(VersionConstraint::exact("2.9.1")),
                ),
                PatchRequirement::library("org.lwjgl.lwjgl:missing", None),
            ],
            &[],
            &ctx,
        );
        assert_eq!(issues.len(), 2, "{issues:?}");
        assert!(issues[0].contains("2.9.1"), "{issues:?}");
        assert!(issues[1].contains("没有这个库"), "{issues:?}");
    }

    #[test]
    fn patch_dependencies_check_versions_and_order_stably() {
        let base = base("1.12.2", "2017-09-18T11:20:00+00:00", &[]);
        let forge_req = [PatchRequirement::patch("forge", None)];
        let patches = [
            PatchDependencyView {
                id: "optifine",
                name: "OptiFine",
                version: "1.12.2_HD_U_G5",
                requires: &forge_req,
                conflicts: &[],
            },
            PatchDependencyView {
                id: "forge",
                name: "Forge",
                version: "1.12.2-14.23.5.2859",
                requires: &[],
                conflicts: &[],
            },
        ];

        let order = check_and_order_patches(&base, &patches).unwrap();
        assert_eq!(order, [1, 0]);

        let missing = check_and_order_patches(
            &base,
            &[PatchDependencyView {
                id: "optifine",
                name: "OptiFine",
                version: "1",
                requires: &forge_req,
                conflicts: &[],
            }],
        )
        .unwrap_err();
        assert!(missing[0].contains("forge"), "{missing:?}");
    }

    #[test]
    fn conflicts_are_reported_from_either_side() {
        let base = base("1.20.1", "2023-06-12T13:00:00+00:00", &[]);
        let conflicts = [PatchRequirement::patch("fabric", None)];
        let patches = [
            PatchDependencyView {
                id: "forge",
                name: "Forge",
                version: "1",
                requires: &[],
                conflicts: &conflicts,
            },
            PatchDependencyView {
                id: "fabric",
                name: "Fabric",
                version: "1",
                requires: &[],
                conflicts: &[],
            },
        ];
        let issues = check_and_order_patches(&base, &patches).unwrap_err();
        assert!(
            issues.iter().any(|issue| issue.contains("fabric")),
            "{issues:?}"
        );
    }

    #[test]
    fn document_dependency_problems_are_reported() {
        let base = json!({
            "id": "1.12.2",
            "releaseTime": "2017-09-18T11:20:00+00:00",
            "libraries": []
        });
        let document = VersionJson {
            version: Default::default(),
            patches: vec![
                base,
                json!({
                    "id": "custom",
                    "name": "Custom",
                    "version": "1",
                    "requires": [{"kind": "minecraft", "version": "1.20.1"}]
                }),
            ],
        };
        let issues = check_document_patches(&document);
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert!(issues[0].contains("1.20.1"), "{issues:?}");
    }

    #[test]
    fn version_range_matches_bounds_and_rejects_unknown_fields() {
        let range = VersionConstraint::range(Some("1.20"), Some("1.21"));
        assert!(range.matches("1.20"));
        assert!(range.matches("1.20.6"));
        assert!(!range.matches("1.19.4"));
        assert!(!range.matches("1.21"));

        assert!(serde_json::from_str::<PatchRequirement>(
            r#"{"kind":"minecraft","version":{"min":"1.20","maximum":"1.21"}}"#
        )
        .is_err());
    }

    #[test]
    fn document_dependency_order_and_cycles_are_reported() {
        let base = json!({
            "id": "1.12.2",
            "releaseTime": "2017-09-18T11:20:00+00:00",
            "libraries": []
        });
        let out_of_order = VersionJson {
            version: Default::default(),
            patches: vec![
                base.clone(),
                json!({
                    "id": "dependent",
                    "name": "Dependent",
                    "version": "1",
                    "requires": [{"kind": "patch", "id": "base-patch"}]
                }),
                json!({"id": "base-patch", "name": "Base Patch", "version": "1"}),
            ],
        };
        let issues = check_document_patches(&out_of_order);
        assert!(
            issues.iter().any(|issue| issue.contains("排在后面")),
            "{issues:?}"
        );

        let cyclic = VersionJson {
            version: Default::default(),
            patches: vec![
                base,
                json!({
                    "id": "one",
                    "name": "One",
                    "version": "1",
                    "requires": [{"kind": "patch", "id": "two"}]
                }),
                json!({
                    "id": "two",
                    "name": "Two",
                    "version": "1",
                    "requires": [{"kind": "patch", "id": "one"}]
                }),
            ],
        };
        let issues = check_document_patches(&cyclic);
        assert!(
            issues.iter().any(|issue| issue.contains("循环")),
            "{issues:?}"
        );
    }

    #[test]
    fn invalid_requirement_shapes_are_rejected() {
        assert!(PatchRequirement::library("org.example:demo:1.0", None)
            .validate()
            .is_err());
        assert!(PatchRequirement::patch("", None).validate().is_err());
        assert!(
            PatchRequirement::minecraft_release(Some("not-a-date"), None::<&str>)
                .validate()
                .is_err()
        );
        assert!(
            PatchRequirement::minecraft_version(VersionConstraint::Range(VersionRange::default()))
                .validate()
                .is_err()
        );
    }
}
