//! 加载器对 Minecraft 版本的支持范围与自动安装能力。
//!
//! 只按版本发布时间判断，不去解析版本号：调用方把版本清单里的 `releaseTime` 传进来，
//! 预发布版、快照就和正式版落在同一条时间轴上。

use dmcl_mcpatch::parse_release_date;
use time::Date;
use time::macros::date;

use crate::LoaderKind;

/// 加载器对一个具体 Minecraft 版本的可用性。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoaderAvailability {
    /// 加载器本身不支持该版本。
    Unsupported,
    /// 加载器支持该版本，但当前安装流程不能自动安装。
    ManualOnly,
    /// 可以自动安装。
    Auto,
}

/// 1.6 之前的 Forge / OptiFine 是旧式文件覆盖安装，没有可自动执行的安装器。
const AUTO_INSTALL_SINCE: Date = date!(2013 - 06 - 25);
/// Forge 从 1.1 开始。
pub(crate) const FORGE_SINCE: Date = date!(2012 - 01 - 12);
/// Fabric 从 1.14 开始；18w43b 是它支持的第一个 1.14 快照。
pub(crate) const FABRIC_SINCE: Date = date!(2018 - 10 - 24);
/// NeoForge 从 1.20.1 开始。
pub(crate) const NEOFORGE_SINCE: Date = date!(2023 - 06 - 12);
/// OptiFine 从 1.2.5 开始。
pub(crate) const OPTIFINE_SINCE: Date = date!(2012 - 04 - 04);

/// 把日期格式化成依赖 JSON 使用的 `YYYY-MM-DD`。
pub(crate) fn format_date(date: Date) -> String {
    format!(
        "{:04}-{:02}-{:02}",
        date.year(),
        u8::from(date.month()),
        date.day()
    )
}

impl LoaderKind {
    /// 该加载器最早支持的发布日期。
    pub(crate) fn supported_since(self) -> Date {
        match self {
            LoaderKind::Forge => FORGE_SINCE,
            LoaderKind::Fabric => FABRIC_SINCE,
            LoaderKind::NeoForge => NEOFORGE_SINCE,
            LoaderKind::OptiFine => OPTIFINE_SINCE,
        }
    }

    /// 加载器在发布时间为 `release_time` 的 Minecraft 版本上的可用性。
    ///
    /// 接受 RFC 3339 时间戳（版本清单原样）或 `YYYY-MM-DD` 日期；解析失败时按不支持
    /// 处理。
    pub fn availability(self, release_time: &str) -> LoaderAvailability {
        let Some(release_date) = parse_release_date(release_time) else {
            return LoaderAvailability::Unsupported;
        };
        if release_date < self.supported_since() {
            return LoaderAvailability::Unsupported;
        }
        if release_date < AUTO_INSTALL_SINCE {
            LoaderAvailability::ManualOnly
        } else {
            LoaderAvailability::Auto
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forge_hides_before_1_1_and_needs_1_6_for_auto_install() {
        assert_eq!(
            LoaderKind::Forge.availability("2012-01-11"),
            LoaderAvailability::Unsupported
        );
        assert_eq!(
            LoaderKind::Forge.availability("2012-01-12"),
            LoaderAvailability::ManualOnly
        );
        assert_eq!(
            LoaderKind::Forge.availability("2013-06-24"),
            LoaderAvailability::ManualOnly
        );
        assert_eq!(
            LoaderKind::Forge.availability("2013-06-25"),
            LoaderAvailability::Auto
        );
    }

    #[test]
    fn fabric_starts_at_the_first_supported_1_14_snapshot() {
        assert_eq!(
            LoaderKind::Fabric.availability("2018-10-23"),
            LoaderAvailability::Unsupported
        );
        assert_eq!(
            LoaderKind::Fabric.availability("2018-10-24"),
            LoaderAvailability::Auto
        );
        // 1.14-pre1 在 1.14 正式版之前，但已经落在 Fabric 的支持范围内。
        assert_eq!(
            LoaderKind::Fabric.availability("2019-04-11"),
            LoaderAvailability::Auto
        );
    }

    #[test]
    fn neoforge_starts_at_1_20_1() {
        assert_eq!(
            LoaderKind::NeoForge.availability("2023-06-11"),
            LoaderAvailability::Unsupported
        );
        assert_eq!(
            LoaderKind::NeoForge.availability("2023-06-12"),
            LoaderAvailability::Auto
        );
    }

    #[test]
    fn optifine_supports_1_2_5_but_old_versions_need_manual_install() {
        assert_eq!(
            LoaderKind::OptiFine.availability("2012-04-03"),
            LoaderAvailability::Unsupported
        );
        assert_eq!(
            LoaderKind::OptiFine.availability("2012-04-04"),
            LoaderAvailability::ManualOnly
        );
        assert_eq!(
            LoaderKind::OptiFine.availability("2013-06-24"),
            LoaderAvailability::ManualOnly
        );
        assert_eq!(
            LoaderKind::OptiFine.availability("2013-06-25"),
            LoaderAvailability::Auto
        );
    }
}
