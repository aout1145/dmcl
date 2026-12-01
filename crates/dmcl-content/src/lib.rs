//! 扫描并解析 Minecraft 游戏目录里的内容。
//!
//! 目前只实现模组：扫描 `<game_dir>/mods/`，从每个 jar 里读取 Fabric / Quilt /
//! Forge / NeoForge 的元数据，旧版 Forge 的 `mcmod.info` 会合并进同一份 Forge 元数据。
//!
//! `ModMeta::kind` 表示元数据声明的加载器格式，不代表完整的兼容性集合：1.20.1 的 Forge
//! 与 NeoForge 共用 `META-INF/mods.toml` 和 `forge` 加载器 id，单看 jar 无法区分二者。
//!
//! 这个 crate 不读配置文件，游戏目录由调用方传入；它只读内容，不写盘。

pub mod mods;

pub use mods::{scan, Environment, ModConflict, ModDependency, ModKind, ModMeta, ScannedMod};
