//! `minecraft.*` 段：具名 Minecraft 根目录与默认目录。
//!
//! 配置里保存的是原始路径，可以是相对路径；取用根目录时才绝对化。因此读写配置不会把
//! 路径改写成绝对路径。

use std::path::PathBuf;

use anyhow::{Result, anyhow};
use dmcl_mcmeta::layout::absolute;
use serde::{Deserialize, Serialize};

use crate::config::warning::{ConfigWarning, WarningAction};

/// 内置根目录「官方启动器」的名字。
pub(super) const OFFICIAL_ROOT_NAME: &str = "官方启动器";

/// 一个具名根目录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MinecraftRoot {
    /// 用户可见的目录名称；在列表中唯一。
    pub name: String,
    /// 根目录路径；可以是相对路径，取用时再绝对化。
    pub path: PathBuf,
    /// 是否为默认打开的根目录；整个列表恰好一个为 `true`。
    pub default: bool,
}

/// `minecraft.*` 段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct MinecraftConfig {
    /// 根目录列表，顺序即界面顺序。
    pub roots: Vec<MinecraftRoot>,
}

impl Default for MinecraftConfig {
    fn default() -> Self {
        Self {
            roots: default_roots(),
        }
    }
}

/// 默认根目录列表。
pub(super) fn default_roots() -> Vec<MinecraftRoot> {
    vec![MinecraftRoot {
        name: OFFICIAL_ROOT_NAME.to_string(),
        path: official_launcher_root(),
        default: true,
    }]
}

/// 官方启动器存放 Minecraft 的目录。
fn official_launcher_root() -> PathBuf {
    #[cfg(target_os = "windows")]
    let dir = dirs::data_dir().map(|base| base.join(".minecraft"));
    #[cfg(target_os = "macos")]
    let dir = dirs::data_dir().map(|base| base.join("minecraft"));
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    let dir = dirs::home_dir().map(|home| home.join(".minecraft"));
    dir.unwrap_or_else(|| PathBuf::from(".minecraft"))
}

impl MinecraftConfig {
    /// 所有具名根目录：名字 → 绝对化后的路径，保持配置里的顺序。
    pub fn roots(&self) -> Vec<(String, PathBuf)> {
        self.roots
            .iter()
            .map(|root| (root.name.clone(), absolute(&root.path)))
            .collect()
    }

    /// 按名字取绝对化后的根目录路径。
    pub fn root_path(&self, name: &str) -> Result<PathBuf> {
        self.roots
            .iter()
            .find(|root| root.name == name)
            .map(|root| absolute(&root.path))
            .ok_or_else(|| anyhow!("根目录不存在：{name}"))
    }

    /// 默认根目录的名字。
    pub fn default_root_name(&self) -> Result<&str> {
        self.roots
            .iter()
            .find(|root| root.default)
            .map(|root| root.name.as_str())
            .ok_or_else(|| anyhow!("配置里没有默认根目录"))
    }

    /// 默认根目录的绝对化路径。
    pub fn default_root_path(&self) -> Result<PathBuf> {
        self.roots
            .iter()
            .find(|root| root.default)
            .map(|root| absolute(&root.path))
            .ok_or_else(|| anyhow!("配置里没有默认根目录"))
    }

    /// 修改默认根目录；名字必须已经存在。
    pub fn select_default(&mut self, name: &str) -> Result<()> {
        if !self.roots.iter().any(|root| root.name == name) {
            return Err(anyhow!("根目录不存在：{name}"));
        }
        for root in &mut self.roots {
            root.default = root.name == name;
        }
        Ok(())
    }

    /// 新增根目录；名字要非空且不能与已有项重名。
    pub fn add_root(&mut self, name: &str, path: PathBuf) -> Result<()> {
        let name = name.trim();
        if name.is_empty() {
            return Err(anyhow!("目录名称不能为空"));
        }
        if self.roots.iter().any(|root| root.name == name) {
            return Err(anyhow!("已存在同名目录：{name}"));
        }
        if path.as_os_str().is_empty() {
            return Err(anyhow!("目录路径不能为空"));
        }
        self.roots.push(MinecraftRoot {
            name: name.to_string(),
            path,
            default: false,
        });
        Ok(())
    }

    /// 修改根目录的显示名，保持顺序与默认标记；重名时拒绝。
    pub fn rename_root(&mut self, from: &str, to: &str) -> Result<()> {
        let from = from.trim();
        let to = to.trim();
        let Some(index) = self.roots.iter().position(|root| root.name == from) else {
            return Err(anyhow!("根目录不存在：{from}"));
        };
        if from == to {
            return Ok(());
        }
        if to.is_empty() {
            return Err(anyhow!("目录名称不能为空"));
        }
        if self.roots.iter().any(|root| root.name == to) {
            return Err(anyhow!("已存在同名目录：{to}"));
        }
        self.roots[index].name = to.to_string();
        Ok(())
    }

    /// 修改根目录的路径；名字必须已经存在。
    pub fn set_root_path(&mut self, name: &str, path: PathBuf) -> Result<()> {
        let Some(root) = self.roots.iter_mut().find(|root| root.name == name) else {
            return Err(anyhow!("根目录不存在：{name}"));
        };
        if path.as_os_str().is_empty() {
            return Err(anyhow!("目录路径不能为空"));
        }
        root.path = path;
        Ok(())
    }

    /// 把根目录移动到 `to`（移动后的下标）；默认标记随条目移动。
    pub fn move_root(&mut self, name: &str, to: usize) -> Result<()> {
        let from = self
            .roots
            .iter()
            .position(|root| root.name == name)
            .ok_or_else(|| anyhow!("根目录不存在：{name}"))?;
        if to >= self.roots.len() {
            return Err(anyhow!("目标位置超出范围：{to}"));
        }
        if from == to {
            return Ok(());
        }
        let root = self.roots.remove(from);
        self.roots.insert(to, root);
        Ok(())
    }

    /// 删除根目录；至少保留一个，删掉默认项时改用列表里的第一个。
    pub fn remove_root(&mut self, name: &str) -> Result<()> {
        let Some(index) = self.roots.iter().position(|root| root.name == name) else {
            return Err(anyhow!("根目录不存在：{name}"));
        };
        if self.roots.len() <= 1 {
            return Err(anyhow!("至少保留一个 Minecraft 目录"));
        }
        let removed = self.roots.remove(index);
        if removed.default
            && let Some(first) = self.roots.first_mut()
        {
            first.default = true;
        }
        Ok(())
    }

    /// 校验根目录列表：名字不能为空或重复，恰好一个默认目录。
    pub(super) fn validate(&mut self) -> Vec<ConfigWarning> {
        let mut warnings = Vec::new();
        let mut checked: Vec<(usize, MinecraftRoot)> = Vec::with_capacity(self.roots.len());
        for (index, mut root) in std::mem::take(&mut self.roots).into_iter().enumerate() {
            let name = root.name.trim().to_string();
            if name.is_empty() {
                warnings.push(ConfigWarning {
                    path: Some(format!("minecraft.roots[{index}]")),
                    action: WarningAction::Ignored,
                    reason: "目录名称不能为空".to_string(),
                });
                continue;
            }
            if root.path.as_os_str().is_empty() {
                warnings.push(ConfigWarning {
                    path: Some(format!("minecraft.roots[{index}]")),
                    action: WarningAction::Ignored,
                    reason: "目录路径不能为空".to_string(),
                });
                continue;
            }
            if checked.iter().any(|(_, existing)| existing.name == name) {
                warnings.push(ConfigWarning {
                    path: Some(format!("minecraft.roots[{index}]")),
                    action: WarningAction::Ignored,
                    reason: format!("目录名称重复：{name}"),
                });
                continue;
            }
            root.name = name;
            checked.push((index, root));
        }

        if checked.is_empty() {
            checked = default_roots().into_iter().enumerate().collect();
            warnings.push(ConfigWarning {
                path: Some("minecraft.roots".to_string()),
                action: WarningAction::Repaired,
                reason: "没有有效的根目录，已加入默认根目录".to_string(),
            });
        }

        let mut default_seen = false;
        let had_default = checked.iter().any(|(_, root)| root.default);
        for (index, root) in checked.iter_mut() {
            if !root.default {
                continue;
            }
            if default_seen {
                root.default = false;
                warnings.push(ConfigWarning {
                    path: Some(format!("minecraft.roots[{index}].default")),
                    action: WarningAction::Repaired,
                    reason: "只能有一个默认根目录，已取消该默认标记".to_string(),
                });
            } else {
                default_seen = true;
            }
        }
        if !had_default && let Some((index, first)) = checked.first_mut() {
            first.default = true;
            warnings.push(ConfigWarning {
                path: Some(format!("minecraft.roots[{index}].default")),
                action: WarningAction::Repaired,
                reason: "没有默认根目录，已使用第一个目录".to_string(),
            });
        }

        self.roots = checked.into_iter().map(|(_, root)| root).collect();
        warnings
    }
}
