//! 模组扫描与元数据解析。

pub mod meta;
mod parse;
mod scan;

#[cfg(test)]
mod tests;

pub use meta::{Environment, ModConflict, ModDependency, ModKind, ModMeta};
pub use scan::{scan, ScannedMod};
