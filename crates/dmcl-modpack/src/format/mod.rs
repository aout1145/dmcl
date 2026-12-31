//! 各整合包格式的清单解析器：只把原始结构映射成统一的 [`crate::model::ModpackManifest`]。

mod curseforge;
mod modrinth;

pub(crate) use curseforge::parse as parse_curseforge;
pub(crate) use modrinth::parse as parse_modrinth;
