//! lwjgl2-ime-fix 的 `out/manifest.json`：每条记录一个构建产物。

use serde::Deserialize;

/// manifest 里的一项。
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Entry {
    /// 对应的 LWJGL 版本线。
    pub target: String,
    /// 产物文件名。
    pub artifact: String,
    /// natives 产物的平台（`linux`）；类补丁没有这个字段。
    #[serde(default)]
    pub platform: Option<String>,
    pub size: u64,
    pub sha1: String,
    /// 类补丁覆盖的 class 条目。
    #[serde(default)]
    pub classes: Vec<String>,
}

impl Entry {
    /// 是否是类补丁 jar（natives 产物带 `platform`）。
    pub fn is_class_patch(&self) -> bool {
        self.platform.is_none()
    }
}

/// 解析 manifest 文本。
pub fn parse(text: &str) -> serde_json::Result<Vec<Entry>> {
    serde_json::from_str(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_platform_field_marks_a_natives_artifact() {
        let text = r#"[
            {"target": "2.9.1", "artifact": "a.jar", "size": 1, "sha1": "x", "classes": ["A.class"]},
            {"target": "2.9.1", "artifact": "b.jar", "platform": "linux", "size": 2, "sha1": "y"}
        ]"#;
        let entries = parse(text).unwrap();
        assert!(entries[0].is_class_patch());
        assert_eq!(entries[0].classes, ["A.class"]);
        assert!(!entries[1].is_class_patch());
        assert_eq!(entries[1].platform.as_deref(), Some("linux"));
        assert!(entries[1].classes.is_empty());
    }
}
