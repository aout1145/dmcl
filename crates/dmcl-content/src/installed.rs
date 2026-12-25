//! 已装内容：磁盘文件及其在线识别结果。

use crate::local::LocalContent;
use crate::model::IdentifiedVersion;

/// 磁盘上的一个内容文件及其在线识别结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InstalledContent {
    pub content: LocalContent,
    /// 在线识别到的版本，按 `Providers` 的注册顺序排列；同一个文件可能属于多个平台。
    pub identified: Vec<IdentifiedVersion>,
}

impl InstalledContent {
    /// 展示用：注册顺序里的第一个命中。
    pub fn primary(&self) -> Option<&IdentifiedVersion> {
        self.identified.first()
    }
}
