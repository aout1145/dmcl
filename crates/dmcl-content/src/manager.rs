//! 门面：搜索、扫描、求解、计划。

use std::path::Path;

use anyhow::Result;

use crate::installed::{self, InstalledContent};
use crate::local::LocalContent;
use crate::manifest::Manifest;
use crate::model::{ContentType, ProjectRef, ProviderId};
use crate::plan::{self, Plan};
use crate::provider::{Providers, SearchPage, SearchQuery, VersionFilter};
use crate::resolve::{self, Resolution};

/// 把本地扫描、在线提供方和求解串起来。
pub struct ContentManager {
    providers: Providers,
}

impl ContentManager {
    pub fn new(providers: Providers) -> Self {
        Self { providers }
    }

    pub fn providers(&self) -> &Providers {
        &self.providers
    }

    /// 每个提供方单独返回；单个源失败不影响其它源。
    pub async fn search(&self, query: &SearchQuery) -> Vec<(ProviderId, Result<SearchPage>)> {
        let mut out = Vec::new();
        for (id, provider) in self.providers.iter_with_id() {
            out.push((id, provider.search(query).await));
        }
        out
    }

    pub async fn installed(
        &self,
        game_dir: &Path,
        manifest: &Manifest,
    ) -> Result<Vec<InstalledContent>> {
        installed::scan(game_dir, manifest, &self.providers).await
    }

    /// 对已经扫描好的内容做归属分类和在线识别。
    pub async fn identify(
        &self,
        contents: Vec<LocalContent>,
        manifest: &Manifest,
    ) -> Vec<InstalledContent> {
        installed::classify(contents, manifest, &self.providers).await
    }

    /// 在一个提供方内求解；已识别的已装用户项目会自动成为根。
    pub async fn resolve(
        &self,
        provider: ProviderId,
        kind: ContentType,
        roots: &[ProjectRef],
        filter: &VersionFilter,
        installed: &[InstalledContent],
    ) -> Resolution {
        let mut roots = roots.to_vec();
        for item in installed {
            if item.managed || item.content.kind != kind {
                continue;
            }
            let Some(version) = &item.identified else {
                continue;
            };
            if version.project.provider == provider && !roots.contains(&version.project) {
                roots.push(version.project.clone());
            }
        }
        resolve::resolve(&self.providers, provider, kind, &roots, filter, installed).await
    }

    pub fn plan(
        &self,
        game_dir: &Path,
        installed: &[InstalledContent],
        resolution: &Resolution,
        manifest: &Manifest,
    ) -> Plan {
        plan::plan(game_dir, installed, resolution, manifest)
    }
}
