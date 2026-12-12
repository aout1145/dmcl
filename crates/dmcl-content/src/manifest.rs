//! dmcl 作为依赖安装的文件的归属清单。
//!
//! 只记录内容哈希，不记文件名、包名、版本、平台或路径；加载和保存由调用方负责。

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

/// 依赖清单。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// 作为依赖安装的文件 SHA1（小写十六进制）。
    #[serde(default)]
    pub dependencies: BTreeSet<String>,
}

impl Manifest {
    /// 这个内容哈希是不是 dmcl 作为依赖装的。
    pub fn is_managed(&self, sha1: &str) -> bool {
        self.dependencies.contains(sha1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_field_is_an_empty_manifest() {
        let manifest: Manifest = serde_json::from_str("{}").unwrap();
        assert!(manifest.dependencies.is_empty());
    }

    #[test]
    fn round_trip_keeps_hashes() {
        let mut manifest = Manifest::default();
        manifest.dependencies.insert("abc".to_string());
        manifest.dependencies.insert("def".to_string());

        let text = serde_json::to_string(&manifest).unwrap();
        let parsed: Manifest = serde_json::from_str(&text).unwrap();

        assert_eq!(parsed, manifest);
        assert!(parsed.is_managed("abc"));
        assert!(!parsed.is_managed("ghi"));
    }
}
