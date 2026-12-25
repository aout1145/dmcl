//! `java.*` 段、`launch.java` / `java.installer` 选择，以及与 `dmcl-java` 的转换。
//!
//! Java 以规范化后的绝对路径为自然标识；配置里不再有单独的名称或键。

use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Result, anyhow};
use dmcl_java::{
    JavaDetails, JavaOption, JavaResolver, auto_select_java, default_java_roots, find_java,
};
use dmcl_mcmeta::layout::absolute;
use dmcl_mcmeta::os::Arch;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::config::Config;
use crate::config::model::launch::LaunchConfig;
use crate::config::warning::{ConfigWarning, WarningAction};

/// 表示「自动选择」的哨兵字符串。
pub const JAVA_AUTOSELECT: &str = "autoselect";

/// 把 Java 路径（可执行文件或所在目录）规范化为配置里保存的目录绝对路径。
///
/// 路径存在时解析符号链接并规范路径，否则做字面清理；Windows 的 `canonicalize` 会带
/// `\\?\` 前缀，写回配置前去掉以保持路径可读。
pub fn normalize_java_path(path: &Path) -> PathBuf {
    if path.as_os_str().is_empty() {
        return PathBuf::new();
    }
    let path = dmcl_java::java_dir(path);
    match path.canonicalize() {
        Ok(canonical) => strip_verbatim(canonical),
        Err(_) => absolute(path),
    }
}

/// 去掉 Windows `canonicalize` 的 verbatim 前缀；其它平台原样返回。
#[cfg(windows)]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        return PathBuf::from(format!(r"\\{rest}"));
    }
    match text.strip_prefix(r"\\?\") {
        Some(rest) => PathBuf::from(rest),
        None => path,
    }
}

#[cfg(not(windows))]
fn strip_verbatim(path: PathBuf) -> PathBuf {
    path
}

/// `java.installations` 里的一项：规范化后的 Java 目录与探测结果缓存。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JavaInstallation {
    /// java / javaw 可执行文件所在的目录（绝对路径）。
    pub path: PathBuf,
    /// 大版本号（`1.8` ⇒ 8，`17.0.2` ⇒ 17）。
    pub major: u32,
    /// JVM 架构（`os.arch`）。
    pub arch: Arch,
}

impl JavaInstallation {
    /// 转成 `dmcl-launch` 只认识的运行时信息。
    pub(crate) fn option(&self) -> JavaOption {
        JavaOption {
            path: dmcl_java::executable(&self.path),
            major: self.major,
            arch: self.arch,
        }
    }
}

/// Java 安装列表，数组顺序就是界面顺序。
pub type JavaInstallations = Vec<JavaInstallation>;

/// `launch.java` / `java.installer` —— 要么自动选择，要么是某个 Java 的规范化绝对路径。
///
/// 序列化成普通字符串（`"autoselect"` 或路径），配置文件里直接写即可。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum JavaChoice {
    /// 写成 `"autoselect"`。
    #[default]
    Auto,
    /// [`JavaInstallations`] 里某一项的路径。
    Selected(PathBuf),
}

impl JavaChoice {
    pub fn selected(path: impl Into<PathBuf>) -> Self {
        Self::Selected(path.into())
    }

    /// 选中的 Java 路径；自动选择时为 `None`。
    pub fn path(&self) -> Option<&Path> {
        match self {
            Self::Auto => None,
            Self::Selected(path) => Some(path),
        }
    }

    /// 是否自动选择。
    pub fn is_auto(&self) -> bool {
        matches!(self, Self::Auto)
    }
}

impl From<&str> for JavaChoice {
    fn from(raw: &str) -> Self {
        if raw == JAVA_AUTOSELECT {
            JavaChoice::Auto
        } else {
            JavaChoice::Selected(PathBuf::from(raw))
        }
    }
}

impl From<PathBuf> for JavaChoice {
    fn from(path: PathBuf) -> Self {
        JavaChoice::Selected(path)
    }
}

impl fmt::Display for JavaChoice {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JavaChoice::Auto => f.write_str(JAVA_AUTOSELECT),
            JavaChoice::Selected(path) => write!(f, "{}", path.display()),
        }
    }
}

impl Serialize for JavaChoice {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            JavaChoice::Auto => serializer.serialize_str(JAVA_AUTOSELECT),
            JavaChoice::Selected(path) => serializer.serialize_str(
                path.to_str()
                    .ok_or_else(|| serde::ser::Error::custom("Java 路径不是有效的 UTF-8"))?,
            ),
        }
    }
}

impl<'de> Deserialize<'de> for JavaChoice {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Ok(JavaChoice::from(
            String::deserialize(deserializer)?.as_str(),
        ))
    }
}

/// `java.*` 段。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct JavaConfig {
    /// 已配置的 Java 列表。
    pub installations: JavaInstallations,
    /// 安装器 processor 用哪个 Java，或自动选择。
    pub installer: JavaChoice,
}

impl Default for JavaConfig {
    fn default() -> Self {
        Self {
            installations: Vec::new(),
            installer: JavaChoice::Auto,
        }
    }
}

impl JavaConfig {
    /// 按规范化路径查找下标；兼容传入未规范化的路径。
    pub fn find_index(&self, path: &Path) -> Option<usize> {
        if let Some(index) = self.installations.iter().position(|java| java.path == path) {
            return Some(index);
        }
        let normalized = normalize_java_path(path);
        if let Some(index) = self
            .installations
            .iter()
            .position(|java| java.path == normalized)
        {
            return Some(index);
        }
        self.installations
            .iter()
            .position(|java| same_java_path(&java.path, path))
    }

    pub fn find(&self, path: &Path) -> Option<&JavaInstallation> {
        self.find_index(path)
            .map(|index| &self.installations[index])
    }

    /// 新增 Java；路径不能为空且不能与已有条目重复。
    pub fn add_installation(&mut self, mut java: JavaInstallation) -> Result<()> {
        if java.path.as_os_str().is_empty() {
            return Err(anyhow!("Java 路径不能为空"));
        }
        java.path = normalize_java_path(&java.path);
        if let Some(existing) = self.find(&java.path) {
            return Err(anyhow!(
                "该路径已经配置为 Java：{}",
                existing.path.display()
            ));
        }
        self.installations.push(java);
        Ok(())
    }

    /// 替换某个 Java 的路径与缓存的版本 / 架构；返回（旧路径, 新路径）。
    pub fn set_installation(
        &mut self,
        original: &Path,
        mut java: JavaInstallation,
    ) -> Result<(PathBuf, PathBuf)> {
        let index = self
            .find_index(original)
            .ok_or_else(|| anyhow!("Java 不存在：{}", original.display()))?;
        if java.path.as_os_str().is_empty() {
            return Err(anyhow!("Java 路径不能为空"));
        }
        java.path = normalize_java_path(&java.path);
        if self
            .installations
            .iter()
            .enumerate()
            .any(|(other, existing)| {
                other != index
                    && (existing.path == java.path || same_java_path(&existing.path, &java.path))
            })
        {
            return Err(anyhow!("该路径已经配置为 Java：{}", java.path.display()));
        }
        let old = std::mem::replace(&mut self.installations[index], java);
        Ok((old.path, self.installations[index].path.clone()))
    }

    /// 把 Java 移动到 `to`（移动后的下标）。
    pub fn move_installation(&mut self, path: &Path, to: usize) -> Result<()> {
        let from = self
            .find_index(path)
            .ok_or_else(|| anyhow!("Java 不存在：{}", path.display()))?;
        if to >= self.installations.len() {
            return Err(anyhow!("目标位置超出范围：{to}"));
        }
        if from == to {
            return Ok(());
        }
        let java = self.installations.remove(from);
        self.installations.insert(to, java);
        Ok(())
    }

    /// 规范化路径、丢弃坏条目和重复路径，并校验 `java.installer`。
    pub(super) fn validate(&mut self) -> Vec<ConfigWarning> {
        let mut warnings = Vec::new();
        let mut checked: JavaInstallations = Vec::with_capacity(self.installations.len());
        for (index, mut java) in std::mem::take(&mut self.installations)
            .into_iter()
            .enumerate()
        {
            if java.path.as_os_str().is_empty() {
                warnings.push(ConfigWarning {
                    path: Some(format!("java.installations[{index}]")),
                    action: WarningAction::Ignored,
                    reason: "Java 路径不能为空".to_string(),
                });
                continue;
            }
            java.path = normalize_java_path(&java.path);
            if checked.iter().any(|existing| {
                existing.path == java.path || same_java_path(&existing.path, &java.path)
            }) {
                warnings.push(ConfigWarning {
                    path: Some(format!("java.installations[{index}]")),
                    action: WarningAction::Ignored,
                    reason: format!("路径重复：{}", java.path.display()),
                });
                continue;
            }
            checked.push(java);
        }
        self.installations = checked;

        if let Some(warning) =
            validate_choice("java.installer", &mut self.installer, &self.installations)
        {
            warnings.push(warning);
        }
        warnings
    }
}

/// 选择一个 Java 的路径失效时回退为自动选择；成功时把路径规范化成表里的值。
fn validate_choice(
    field: &str,
    choice: &mut JavaChoice,
    installations: &JavaInstallations,
) -> Option<ConfigWarning> {
    let JavaChoice::Selected(path) = choice else {
        return None;
    };
    let normalized = normalize_java_path(path);
    let found = installations
        .iter()
        .find(|java| java.path == normalized || same_java_path(&java.path, &normalized));
    match found {
        Some(java) => {
            *path = java.path.clone();
            None
        }
        None => {
            let missing = path.display().to_string();
            *choice = JavaChoice::Auto;
            Some(ConfigWarning {
                path: Some(field.to_string()),
                action: WarningAction::Repaired,
                reason: format!("指向的 Java 不存在：{missing}，已改为自动选择"),
            })
        }
    }
}

/// `launch.java` 指向不存在的 Java 时回退为自动选择。
pub(super) fn validate_launch_selection(
    launch: &mut LaunchConfig,
    installations: &JavaInstallations,
) -> Vec<ConfigWarning> {
    validate_choice("launch.java", &mut launch.java, installations)
        .into_iter()
        .collect()
}

/// 手动指定 Java 时，目录里的可执行文件必须仍然存在。
pub(crate) fn ensure_java_path(java: &JavaInstallation) -> Result<()> {
    let executable = dmcl_java::executable(&java.path);
    if executable.is_file() {
        Ok(())
    } else {
        Err(anyhow!(
            "Java 可执行文件不存在：{}，请重新搜索 Java",
            executable.display()
        ))
    }
}

/// 把扫描结果转成配置列表；同一规范化路径只保留第一次出现。
pub fn configs_from_details(details: Vec<JavaDetails>) -> JavaInstallations {
    let mut installations: JavaInstallations = Vec::new();
    for details in details {
        let path = normalize_java_path(&dmcl_java::java_dir(&details.option.path));
        let java = JavaInstallation {
            path: path.clone(),
            major: details.option.major,
            arch: details.option.arch,
        };
        if let Some(existing) = installations
            .iter_mut()
            .find(|item| item.path == path || same_java_path(&item.path, &path))
        {
            existing.major = java.major;
            existing.arch = java.arch;
        } else {
            installations.push(java);
        }
    }
    installations
}

/// 把扫描结果合并进配置列表：同一路径更新缓存，新路径追加，返回新增个数。
pub fn merge_javas(javas: &mut JavaInstallations, found: &JavaInstallations) -> usize {
    let mut added = 0;
    for java in found {
        let path = if java.path.as_os_str().is_empty() {
            continue;
        } else {
            normalize_java_path(&java.path)
        };
        if let Some(existing) = javas
            .iter_mut()
            .find(|existing| existing.path == path || same_java_path(&existing.path, &path))
        {
            existing.major = java.major;
            existing.arch = java.arch;
        } else {
            javas.push(JavaInstallation {
                path,
                major: java.major,
                arch: java.arch,
            });
            added += 1;
        }
    }
    added
}

pub fn same_java_path(left: &Path, right: &Path) -> bool {
    let left = dmcl_java::java_dir(left);
    let right = dmcl_java::java_dir(right);
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => absolute(left) == absolute(right),
    }
}

/// 探测现有条目，返回无法执行或版本不可用的路径，保持配置顺序。
pub(crate) async fn invalid_java_paths(javas: &JavaInstallations) -> Vec<PathBuf> {
    let mut invalid = Vec::new();
    for java in javas {
        let usable = JavaDetails::probe(&java.path)
            .await
            .is_ok_and(|details| details.is_usable());
        if !usable {
            invalid.push(java.path.clone());
        }
    }
    invalid
}

/// 按配置里的显式路径取 Java；可执行文件必须仍然存在。
fn named_java(path: &Path, installations: &JavaInstallations) -> Result<JavaOption> {
    let java = installations
        .iter()
        .find(|java| java.path == path || same_java_path(&java.path, path))
        .ok_or_else(|| anyhow!("Java 配置项不存在：{}", path.display()))?;
    ensure_java_path(java)?;
    Ok(java.option())
}

/// 从配置列表里自动选择；只读缓存的版本 / 架构，路径必须仍然存在。
pub(crate) fn configured_java(
    required_major: u32,
    installations: &JavaInstallations,
) -> Option<JavaOption> {
    let options: Vec<JavaOption> = installations
        .iter()
        .filter(|java| dmcl_java::executable(&java.path).is_file())
        .map(JavaInstallation::option)
        .collect();
    auto_select_java(required_major, &options)
}

/// 扫描本机，转成可以直接并入配置的条目。
pub(crate) async fn scan_configs() -> JavaInstallations {
    configs_from_details(find_java(&default_java_roots()).await)
}

/// CLI / 安装流程共用的选择逻辑。
///
/// `scan = false` 只认配置；`true` 时配置里没有可用条目才扫描本机（不写回配置）。
pub(crate) async fn resolve_from_config(
    required_major: u32,
    choice: &JavaChoice,
    installations: &JavaInstallations,
    scan: bool,
) -> Result<JavaOption> {
    match choice {
        JavaChoice::Selected(path) => named_java(path, installations),
        JavaChoice::Auto => {
            if let Some(java) = configured_java(required_major, installations) {
                return Ok(java);
            }
            if !scan {
                return Err(anyhow!(
                    "配置中没有可用的 Java，请先执行 dacite java search 扫描本机 Java"
                ));
            }
            let found = scan_configs().await;
            configured_java(required_major, &found)
                .ok_or_else(|| anyhow!("未找到可用的 Java，请先安装 Java 或在配置中添加 Java 路径"))
        }
    }
}

/// 安装流程用的 Java 解析器：按 `java.installer` 选择，自动模式下先读配置、再扫描本机。
///
/// 这里只负责找**现有** Java；找不到时由安装流程用
/// [`dmcl_install::InstallOptions::java_for_or_install`] 下载 JRE，下载进度因此能显示在
/// 安装任务里。与启动时的 `launch.java` 无关，扫描结果也不写回配置。
pub(crate) struct InstallJavaResolver {
    choice: JavaChoice,
    installations: JavaInstallations,
}

impl InstallJavaResolver {
    pub(crate) fn new(choice: JavaChoice, installations: JavaInstallations) -> Self {
        Self {
            choice,
            installations,
        }
    }
}

#[async_trait::async_trait]
impl JavaResolver for InstallJavaResolver {
    async fn resolve(&self, required_major: u32) -> Result<JavaOption> {
        let java =
            resolve_from_config(required_major, &self.choice, &self.installations, true).await?;
        // 显式指定不按版本要求改选；自动选择必须精确匹配要求的 Java 大版本，
        // 否则交给安装流程下载对应的 JRE。
        if self.choice.is_auto() && java.major != required_major {
            return Err(anyhow!(
                "没有找到匹配 Java {required_major} 的可用 Java，请先安装或在配置中添加 Java 路径"
            ));
        }
        Ok(java)
    }
}

fn retarget_choice(choice: &mut JavaChoice, old: &Path, new: &Path) {
    if let JavaChoice::Selected(path) = choice
        && (path == old || same_java_path(path, old))
    {
        *path = new.to_path_buf();
    }
}

fn clear_choice(choice: &mut JavaChoice, removed: &Path) {
    if let JavaChoice::Selected(path) = choice
        && (path == removed || same_java_path(path, removed))
    {
        *choice = JavaChoice::Auto;
    }
}

impl Config {
    /// 替换某个 Java，并把启动 / 安装选择里指向旧路径的引用同步到新路径。
    pub fn set_java(&mut self, original: &Path, java: JavaInstallation) -> Result<()> {
        let (old, new) = self.java.set_installation(original, java)?;
        retarget_choice(&mut self.launch.java, &old, &new);
        retarget_choice(&mut self.java.installer, &old, &new);
        Ok(())
    }

    /// 删除某个 Java；删掉的正好是启动 / 安装选择项时改回自动选择。
    pub fn remove_java(&mut self, path: &Path) -> Result<()> {
        let index = self
            .java
            .find_index(path)
            .ok_or_else(|| anyhow!("Java 不存在：{}", path.display()))?;
        let removed = self.java.installations.remove(index);
        clear_choice(&mut self.launch.java, &removed.path);
        clear_choice(&mut self.java.installer, &removed.path);
        Ok(())
    }

    /// 删除指定路径的 Java，返回实际删掉的个数；已经不存在的路径忽略。
    pub fn remove_java_paths(&mut self, paths: &[PathBuf]) -> usize {
        let mut removed = 0;
        for path in paths {
            if let Some(index) = self.java.find_index(path) {
                let old = self.java.installations.remove(index);
                clear_choice(&mut self.launch.java, &old.path);
                clear_choice(&mut self.java.installer, &old.path);
                removed += 1;
            }
        }
        removed
    }
}
