//! `list` —— 列出已安装的版本，或某一来源的可用版本。
//!
//! 不写子命令时列出已安装的版本；其余子命令各占一个文件，互不依赖。

pub(crate) mod fabric;
pub(crate) mod forge;
pub(crate) mod installed;
pub(crate) mod neoforge;
pub(crate) mod optifine;
pub(crate) mod vanilla;
