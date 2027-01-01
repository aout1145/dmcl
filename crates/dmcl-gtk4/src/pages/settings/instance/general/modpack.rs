//! 整合包实例的「整合包」分组：来源链接、在线检查更新与本地 / 在线升级流程。

use std::path::PathBuf;
use std::sync::Arc;

use dmcl_content::{ProviderId, Providers, VersionSummary, effective_api_key};
use dmcl_modpack::{
    Modpack, ModpackFormat, ModpackMetadata, ModpackOrigin, ensure_compatible, read_metadata,
    update_modpack_task,
};
use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk::glib;
use relm4::prelude::*;

use super::{Busy, GeneralCmd, GeneralMsg, GeneralPage, ModpackGraph};
use crate::app::update::open_uri;
use crate::pages::download::modpack::{
    choose_modpack_file, parse_modpack_task, prepare_modpack_upgrade,
};

/// 等待用户确认的升级来源。
pub(super) enum PendingModpackUpgrade {
    Online(VersionSummary),
    Local(Arc<Modpack>),
}

/// 升级行的展示状态；在线整合包自动检查更新，本地导入只能选择文件升级。
#[derive(Debug, Clone)]
pub(super) enum ModpackUpdateState {
    Local,
    Checking,
    UpToDate,
    Failed,
    Available(VersionSummary),
}

fn provider_id(format: ModpackFormat) -> ProviderId {
    match format {
        ModpackFormat::Modrinth => ProviderId::Modrinth,
        ModpackFormat::CurseForge => ProviderId::CurseForge,
    }
}

fn upgrade_body(metadata: &ModpackMetadata, target: &str) -> String {
    let current = metadata
        .version
        .as_deref()
        .filter(|version| !version.trim().is_empty())
        .unwrap_or("未知版本");
    format!(
        "将把整合包「{}」从 {} 升级到 {}。\n用户添加或修改的文件将被保留。",
        metadata.name, current, target
    )
}

fn local_upgrade_body(pack: &Modpack) -> String {
    let version = pack
        .version
        .as_deref()
        .filter(|version| !version.trim().is_empty())
        .map(|version| format!("（版本 {version}）"))
        .unwrap_or_default();
    format!(
        "将使用本地整合包「{}」{}升级当前实例。\n用户添加或修改的文件将被保留。",
        pack.name, version
    )
}

impl GeneralPage {
    pub(super) fn modpack_group_visible(&self) -> bool {
        self.modpack.is_some()
    }

    pub(super) fn modpack_link_visible(&self) -> bool {
        self.modpack
            .as_ref()
            .and_then(|metadata| metadata.origin.as_ref())
            .and_then(|origin| origin.page_url.as_deref())
            .is_some_and(|url| !url.trim().is_empty())
    }

    pub(super) fn modpack_title_markup(&self) -> String {
        let Some(metadata) = &self.modpack else {
            return String::new();
        };
        let name = glib::markup_escape_text(&metadata.name).to_string();
        let source = if metadata.origin.is_some() {
            metadata.source.display_name()
        } else {
            "本地导入"
        };
        let source = glib::markup_escape_text(source).to_string();
        format!("{name} <span size=\"small\" alpha=\"60%\">{source}</span>")
    }

    pub(super) fn modpack_version_subtitle(&self) -> String {
        let Some(metadata) = &self.modpack else {
            return String::new();
        };
        match metadata
            .version
            .as_deref()
            .filter(|version| !version.trim().is_empty())
        {
            Some(version) => format!("版本 {version}"),
            None => "未知版本".to_string(),
        }
    }

    pub(super) fn modpack_update_title(&self) -> &'static str {
        if self.busy == Some(Busy::ModpackUpgrade) {
            return "正在升级整合包…";
        }
        match &self.modpack_update {
            ModpackUpdateState::Local => "升级整合包",
            ModpackUpdateState::Checking => "正在检查更新…",
            ModpackUpdateState::UpToDate => "已是最新版本",
            ModpackUpdateState::Failed => "检查更新失败",
            ModpackUpdateState::Available(_) => "可以升级",
        }
    }

    pub(super) fn modpack_update_subtitle(&self) -> String {
        if self.busy == Some(Busy::ModpackUpgrade) {
            return String::new();
        }
        match &self.modpack_update {
            ModpackUpdateState::Local => "选择本地整合包文件进行升级".to_string(),
            ModpackUpdateState::Available(version) => {
                let current = self
                    .modpack
                    .as_ref()
                    .and_then(|metadata| metadata.version.as_deref())
                    .filter(|version| !version.trim().is_empty())
                    .unwrap_or("未知版本");
                let file_name = version
                    .primary_file()
                    .map(|file| file.filename.as_str())
                    .unwrap_or("");
                format!("{current} → {}", version.label(file_name))
            }
            ModpackUpdateState::Checking
            | ModpackUpdateState::UpToDate
            | ModpackUpdateState::Failed => String::new(),
        }
    }

    pub(super) fn modpack_update_checking(&self) -> bool {
        self.busy == Some(Busy::ModpackUpgrade)
            || matches!(self.modpack_update, ModpackUpdateState::Checking)
    }

    pub(super) fn modpack_update_available(&self) -> bool {
        self.busy != Some(Busy::ModpackUpgrade)
            && matches!(self.modpack_update, ModpackUpdateState::Available(_))
    }

    pub(super) fn modpack_update_failed(&self) -> bool {
        self.busy != Some(Busy::ModpackUpgrade)
            && matches!(self.modpack_update, ModpackUpdateState::Failed)
    }

    pub(super) fn modpack_update_local_action(&self) -> bool {
        self.busy != Some(Busy::ModpackUpgrade)
            && matches!(self.modpack_update, ModpackUpdateState::Local)
    }

    pub(super) fn modpack_texture(&self) -> Option<&relm4::gtk::gdk::Texture> {
        self.modpack_icon.as_ref().or(self.texture.as_ref())
    }

    pub(super) fn load_modpack_icon(&mut self, sender: &ComponentSender<Self>) {
        let Some(metadata) = self.modpack.clone() else {
            return;
        };
        let Some(origin) = metadata.origin.clone() else {
            return;
        };
        let source = self.config.read().download_source();
        let providers = self.modpack_providers();
        sender.oneshot_command(async move {
            let icon_url = match origin
                .icon_url
                .as_deref()
                .filter(|url| !url.trim().is_empty())
            {
                Some(url) => Some(url.to_string()),
                None => {
                    let project = dmcl_content::ProjectRef::new(
                        provider_id(metadata.source),
                        origin.project_id,
                    );
                    providers
                        .projects(std::slice::from_ref(&project))
                        .await
                        .ok()
                        .and_then(|mut projects| projects.remove(&project))
                        .and_then(|summary| summary.icon_url)
                }
            };
            let texture = match icon_url {
                Some(url) => {
                    let cache = crate::widgets::online_icon::icon_cache();
                    crate::widgets::online_icon::load_icon(&source, &cache, &url).await
                }
                None => None,
            };
            GeneralCmd::ModpackIcon(texture)
        });
    }

    pub(super) fn open_modpack_page(&self) {
        let Some(url) = self
            .modpack
            .as_ref()
            .and_then(|metadata| metadata.origin.as_ref())
            .and_then(|origin| origin.page_url.as_deref())
            .filter(|url| !url.trim().is_empty())
        else {
            return;
        };
        if let Some(window) = relm4::main_adw_application().active_window() {
            open_uri(&window, url);
        }
    }

    fn next_modpack_generation(&mut self) -> u64 {
        self.modpack_generation = self.modpack_generation.wrapping_add(1);
        self.modpack_generation
    }

    fn modpack_providers(&self) -> Providers {
        let (source, api_key) = {
            let config = self.config.read();
            let source = config.download_source();
            let api_key =
                effective_api_key(config.download.curseforge_api_key()).map(str::to_owned);
            (source, api_key)
        };
        Providers::new(source, api_key.as_deref())
    }

    pub(super) fn request_modpack_upgrade(&mut self, sender: &ComponentSender<Self>) {
        if self.is_busy() {
            return;
        }
        let Some(metadata) = self.modpack.clone() else {
            return;
        };
        if metadata.origin.is_none() {
            let input = sender.input_sender().clone();
            choose_modpack_file(move |path| {
                let _ = input.send(GeneralMsg::ModpackFilePicked(path));
            });
            return;
        }
        match &self.modpack_update {
            ModpackUpdateState::Available(version) => {
                let version = version.clone();
                let file_name = version
                    .primary_file()
                    .map(|file| file.filename.as_str())
                    .unwrap_or("");
                let label = version.label(file_name);
                let body = upgrade_body(&metadata, &label);
                self.pending_modpack = Some(PendingModpackUpgrade::Online(version));
                if !self.show_confirm(body, sender) {
                    self.pending_modpack = None;
                }
            }
            ModpackUpdateState::Failed => self.start_modpack_update_check(sender),
            ModpackUpdateState::Checking
            | ModpackUpdateState::UpToDate
            | ModpackUpdateState::Local => {}
        }
    }

    pub(super) fn start_modpack_update_check(&mut self, sender: &ComponentSender<Self>) {
        let Some(metadata) = self.modpack.clone() else {
            return;
        };
        let Some(origin) = metadata.origin.clone() else {
            return;
        };
        let generation = self.next_modpack_generation();
        self.modpack_update = ModpackUpdateState::Checking;
        let providers = self.modpack_providers();
        let project =
            dmcl_content::ProjectRef::new(provider_id(metadata.source), origin.project_id);
        let loader = metadata.loaders.first().map(|loader| loader.kind.clone());
        let minecraft = metadata.minecraft;
        sender.oneshot_command(async move {
            let result = providers
                .latest_version(&project, Some(&minecraft), loader.as_deref())
                .await
                .map_err(|err| format!("{err:#}"));
            GeneralCmd::ModpackChecked { generation, result }
        });
    }

    pub(super) fn pick_modpack_file_for_upgrade(
        &mut self,
        path: PathBuf,
        sender: &ComponentSender<Self>,
    ) {
        if self.is_busy() || self.modpack.is_none() {
            return;
        }
        let generation = self.next_modpack_generation();
        let providers = self.modpack_providers();
        let task_name = format!("准备升级 {}", self.name);
        let graph = match parse_modpack_task(path, providers, task_name.clone()) {
            Ok(graph) => graph,
            Err(err) => {
                self.shell
                    .page_toast(&self.page_toast, &format!("无法解析整合包：{err:#}"));
                return;
            }
        };
        self.busy = Some(Busy::ModpackUpgrade);
        let handle = self.shell.run_in_dialog(task_name, graph);
        sender.command(move |out, _| async move {
            let result = handle
                .finished()
                .await
                .map(|pack| Box::new((*pack).clone()));
            let _ = out.send(GeneralCmd::ModpackLocalResolved { generation, result });
        });
    }

    fn show_confirm(&self, body: String, sender: &ComponentSender<Self>) -> bool {
        let Some(window) = relm4::main_adw_application().active_window() else {
            return false;
        };
        let dialog = adw::AlertDialog::builder()
            .heading("升级整合包？")
            .heading_use_markup(false)
            .body_use_markup(false)
            .body(body)
            .build();
        dialog.add_response("cancel", "取消");
        dialog.add_response("upgrade", "升级");
        dialog.set_response_appearance("upgrade", adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some("cancel"));
        dialog.set_close_response("cancel");
        let input = sender.input_sender().clone();
        dialog.connect_response(None, move |dialog, response| {
            let message = if response == "upgrade" {
                GeneralMsg::ModpackUpgradeConfirmed
            } else {
                GeneralMsg::ModpackUpgradeCancelled
            };
            let _ = input.send(message);
            dialog.close();
        });
        dialog.present(Some(&window));
        true
    }

    pub(super) fn on_modpack_checked(
        &mut self,
        generation: u64,
        result: Result<Option<VersionSummary>, String>,
    ) {
        if generation != self.modpack_generation {
            return;
        }
        let Some(metadata) = self.modpack.clone() else {
            return;
        };
        match result {
            Err(_) => self.modpack_update = ModpackUpdateState::Failed,
            Ok(None) => self.modpack_update = ModpackUpdateState::UpToDate,
            Ok(Some(latest)) => {
                if metadata
                    .origin
                    .as_ref()
                    .is_some_and(|origin| origin.version_id == latest.id)
                {
                    self.modpack_update = ModpackUpdateState::UpToDate;
                } else {
                    self.modpack_update = ModpackUpdateState::Available(latest);
                }
            }
        }
    }

    pub(super) fn on_modpack_local_resolved(
        &mut self,
        generation: u64,
        result: Result<Box<Modpack>, String>,
        sender: &ComponentSender<Self>,
    ) {
        if generation != self.modpack_generation {
            return;
        }
        self.busy = None;
        let Some(metadata) = self.modpack.clone() else {
            return;
        };
        match result {
            Err(err) => {
                self.shell.page_toast(&self.page_toast, &err);
            }
            Ok(pack) => {
                if let Err(err) = ensure_compatible(&metadata, &pack) {
                    self.shell.page_toast(&self.page_toast, &format!("{err:#}"));
                    return;
                }
                let body = local_upgrade_body(&pack);
                self.pending_modpack = Some(PendingModpackUpgrade::Local(Arc::new(*pack)));
                if !self.show_confirm(body, sender) {
                    self.pending_modpack = None;
                }
            }
        }
    }

    pub(super) fn on_modpack_upgrade_cancelled(&mut self) {
        self.pending_modpack = None;
    }

    pub(super) fn on_modpack_upgrade_confirmed(&mut self, sender: &ComponentSender<Self>) {
        let Some(pending) = self.pending_modpack.take() else {
            return;
        };
        if self.is_busy() {
            return;
        }
        let Some(metadata) = self.modpack.clone() else {
            return;
        };
        match pending {
            PendingModpackUpgrade::Online(version) => {
                self.start_online_upgrade(metadata, version, sender);
            }
            PendingModpackUpgrade::Local(pack) => {
                self.start_update_task(metadata, pack, None, sender);
            }
        }
    }

    fn start_online_upgrade(
        &mut self,
        metadata: ModpackMetadata,
        version: VersionSummary,
        sender: &ComponentSender<Self>,
    ) {
        let providers = self.modpack_providers();
        let prepared =
            match prepare_modpack_upgrade(&self.config, &metadata.name, &version, providers) {
                Ok(prepared) => prepared,
                Err(err) => {
                    self.shell
                        .page_toast(&self.page_toast, &format!("无法升级整合包：{err:#}"));
                    return;
                }
            };
        let generation = self.next_modpack_generation();
        self.busy = Some(Busy::ModpackUpgrade);
        let dir = prepared.dir;
        let handle = self.shell.run_in_dialog(prepared.task_name, prepared.graph);
        sender.command(move |out, _| async move {
            let cleanup_dir = dir.clone();
            let message = match handle.finished().await {
                Ok(pack) => GeneralCmd::ModpackPrepared {
                    generation,
                    version,
                    dir,
                    pack: Box::new((*pack).clone()),
                },
                Err(err) => {
                    let _ = tokio::fs::remove_dir_all(&dir).await;
                    GeneralCmd::ModpackPrepareFailed {
                        generation,
                        error: err,
                    }
                }
            };
            if out.send(message).is_err() {
                let _ = tokio::fs::remove_dir_all(cleanup_dir).await;
            }
        });
    }

    pub(super) fn on_modpack_prepare_failed(&mut self, generation: u64, error: String) {
        if generation != self.modpack_generation {
            return;
        }
        self.busy = None;
        self.shell.page_toast(&self.page_toast, &error);
    }

    pub(super) fn on_modpack_prepared(
        &mut self,
        generation: u64,
        version: VersionSummary,
        dir: PathBuf,
        pack: Box<Modpack>,
        sender: &ComponentSender<Self>,
    ) {
        if generation != self.modpack_generation {
            let _ = std::fs::remove_dir_all(dir);
            return;
        }
        let Some(metadata) = self.modpack.clone() else {
            let _ = std::fs::remove_dir_all(dir);
            self.busy = None;
            return;
        };
        if let Err(err) = ensure_compatible(&metadata, &pack) {
            let _ = std::fs::remove_dir_all(dir);
            self.busy = None;
            self.shell.page_toast(&self.page_toast, &format!("{err:#}"));
            return;
        }
        let Some(old_origin) = metadata.origin.clone() else {
            let _ = std::fs::remove_dir_all(dir);
            self.busy = None;
            return;
        };
        let mut pack = *pack;
        pack.origin = Some(ModpackOrigin {
            project_id: old_origin.project_id,
            version_id: version.id,
            page_url: old_origin.page_url,
            icon_url: old_origin.icon_url,
        });
        self.start_update_task(metadata, Arc::new(pack), Some(dir), sender);
    }

    fn start_update_task(
        &mut self,
        metadata: ModpackMetadata,
        pack: Arc<Modpack>,
        dir: Option<PathBuf>,
        sender: &ComponentSender<Self>,
    ) {
        let options = {
            let config = self.config.read();
            config.install_options(config.download_source(), &self.root_path)
        };
        let options = match options {
            Ok(options) => Arc::new(options),
            Err(err) => {
                if let Some(dir) = dir {
                    let _ = std::fs::remove_dir_all(dir);
                }
                self.busy = None;
                self.shell
                    .page_toast(&self.page_toast, &format!("无法升级整合包：{err:#}"));
                return;
            }
        };
        let generation = self.next_modpack_generation();
        self.busy = Some(Busy::ModpackUpgrade);
        let name = self.name.clone();
        sender.command(move |out, _| async move {
            let cleanup_dir = dir.clone();
            let result = update_modpack_task(options, name, pack, metadata)
                .await
                .map(ModpackGraph)
                .map_err(|err| format!("{err:#}"));
            let message = GeneralCmd::ModpackTaskBuilt {
                generation,
                dir,
                result,
            };
            if out.send(message).is_err()
                && let Some(dir) = cleanup_dir
            {
                let _ = tokio::fs::remove_dir_all(dir).await;
            }
        });
    }

    pub(super) fn on_modpack_task_built(
        &mut self,
        generation: u64,
        dir: Option<PathBuf>,
        result: Result<ModpackGraph, String>,
        sender: &ComponentSender<Self>,
    ) {
        if generation != self.modpack_generation {
            if let Some(dir) = dir {
                let _ = std::fs::remove_dir_all(dir);
            }
            return;
        }
        match result {
            Ok(graph) => {
                let task_name = format!("升级 {}", self.name);
                let handle = self.shell.run_in_dialog(task_name, graph.0);
                sender.command(move |out, _| async move {
                    let result = match handle.finished().await {
                        Ok(_) => Ok(()),
                        Err(err) => Err(format!("升级整合包失败：{err}")),
                    };
                    if let Some(dir) = dir {
                        let _ = tokio::fs::remove_dir_all(dir).await;
                    }
                    let _ = out.send(GeneralCmd::ModpackUpdated { generation, result });
                });
            }
            Err(err) => {
                if let Some(dir) = dir {
                    let _ = std::fs::remove_dir_all(dir);
                }
                self.busy = None;
                self.shell
                    .page_toast(&self.page_toast, &format!("无法升级整合包：{err}"));
            }
        }
    }

    pub(super) fn on_modpack_updated(
        &mut self,
        generation: u64,
        result: Result<(), String>,
        sender: &ComponentSender<Self>,
    ) {
        if generation != self.modpack_generation {
            return;
        }
        self.busy = None;
        match result {
            Ok(()) => {
                match read_metadata(&self.root_path, &self.name) {
                    Ok(metadata) => self.modpack = metadata,
                    Err(err) => {
                        self.shell
                            .page_toast(&self.page_toast, &format!("读取整合包信息失败：{err:#}"));
                    }
                }
                self.reload_icon_from_disk(sender);
                let is_online = self
                    .modpack
                    .as_ref()
                    .is_some_and(|metadata| metadata.origin.is_some());
                self.modpack_update = if is_online {
                    ModpackUpdateState::UpToDate
                } else {
                    ModpackUpdateState::Local
                };
                self.shell.page_toast(&self.page_toast, "已升级整合包");
            }
            Err(err) => {
                self.shell.page_toast(&self.page_toast, &err);
            }
        }
    }
}
