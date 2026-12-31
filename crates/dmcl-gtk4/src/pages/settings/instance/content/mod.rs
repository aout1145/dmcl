//! 实例设置页的通用内容管理分类：列出游戏目录里某一类内容。
//!
//! 模组、资源包、光影共用这一个页面，由 [`ContentType`] 决定目录、文件后缀和文案。
//! 本地内容库负责扫描与状态；文件操作、详情与升级各自持有状态，页面负责布局、命令调度与
//! 操作互斥协调。加载器检测与访问权限留在页面。

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use dmcl_content::{ContentType, Providers, UpgradeCheck};
use dmcl_game::{DetectedLoaderKind, VersionRef, detect_version};
use dmcl_mcmeta::layout::version_dir;
use dmcl_mirror::Source;
use relm4::gtk;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use crate::app::{ConfigRef, PageToast, Shell};
use crate::pages::download::content::content_icon_name;
use crate::widgets::content_list::{ContentList, ContentListMsg, ContentListOut};
use crate::widgets::online_icon::icon_cache;
use dmcl_config::Config;

mod detail;
mod files;
mod header;
mod page;
mod scan;
mod upgrade;

use detail::{ContentDetailInit, DetailMsg, DetailOutcome, DetailSession};
use files::{FileActions, FilesMsg, FilesOutcome};
use header::{ContentHeader, ContentHeaderMsg, ContentHeaderOut, HeaderView};
use scan::{ContentLibrary, Rows};
use upgrade::{UpgradeFlow, UpgradeMsg};

pub(crate) struct ContentInit {
    pub root_path: PathBuf,
    pub name: String,
    pub spec: ContentSpec,
    pub shell: Rc<Shell>,
    pub page_toast: PageToast,
}

/// 一类内容的展示文案，由调用方传入；文件过滤规则由 `kind` 决定。
#[derive(Debug, Clone, Copy)]
pub(crate) struct ContentSpec {
    pub kind: ContentType,
    /// 分组标题。
    pub title: &'static str,
    /// 分组标题下的说明文字。
    pub description: &'static str,
    pub empty_title: &'static str,
}

/// 内容管理当前允许的操作。
///
/// 关闭版本隔离时所有类型禁用检查更新与升级，模组页还禁用安装；模组页未检测到
/// Fabric / Forge / NeoForge 时禁用安装与检查更新 / 升级。资源包与光影包不依赖加载器。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ContentAccess {
    kind: ContentType,
    isolated: bool,
    /// 模组页为 `None` 表示正在检测，非模组页恒为 `Some(true)`。
    has_loader: Option<bool>,
    /// 整合包实例不支持一键更新内容。
    is_modpack: bool,
}

impl ContentAccess {
    fn loader_ready(self) -> bool {
        self.kind != ContentType::Mod || self.has_loader == Some(true)
    }

    fn can_install(self) -> bool {
        self.kind != ContentType::Mod || self.isolated && self.has_loader == Some(true)
    }

    fn can_upgrade(self) -> bool {
        !self.is_modpack && self.isolated && self.loader_ready()
    }

    fn install_blocked_text(self) -> &'static str {
        if !self.isolated {
            "版本隔离未开启，无法安装模组"
        } else if self.has_loader.is_none() {
            "正在检测模组加载器，请稍候"
        } else {
            "未安装模组加载器，无法安装模组"
        }
    }

    fn upgrade_blocked_text(self) -> &'static str {
        if self.is_modpack {
            "整合包实例不支持一键更新内容"
        } else if !self.isolated {
            "版本隔离未开启，无法检查更新"
        } else if self.kind == ContentType::Mod && self.has_loader.is_none() {
            "正在检测模组加载器，请稍候"
        } else {
            "未安装模组加载器，无法检查更新"
        }
    }
}

/// 内容管理页发给实例设置页的动作。
#[derive(Debug)]
pub(crate) enum ContentOut {
    /// 打开该类内容的下载页。
    Download { kind: ContentType },
}

/// 「内容管理」分类收到的页面级消息。
#[derive(Debug)]
pub(crate) enum ContentMsg {
    /// 页面变为可见：重新计算游戏目录并扫描。
    Shown,
    /// 页面隐藏；期间不扫描。
    Hidden,
    /// 实例改名了，游戏目录可能跟着变。
    Renamed(String),
    /// 共享配置变了：按需重新扫描。
    Reload,
    /// 列表行的功能按钮。
    ListOut(ContentListOut),
    /// 文件操作的结果。
    Files(FilesMsg),
    /// 升级流程的结果与请求。
    Upgrade(UpgradeMsg),
    /// 详情窗口的结果。
    Detail(DetailMsg),
    /// 标题右侧操作区。
    Header(ContentHeaderOut),
}

/// 内容管理页的后台命令结果。
#[derive(Debug)]
pub(crate) enum ContentPageCmd {
    /// 内容目录发生变化。
    Watched,
    /// 后台扫描完成；`generation` 用于丢弃旧请求的结果。
    ScanLoaded {
        generation: u64,
        result: Result<Rows, String>,
    },
    /// 模组页的加载器检测完成。
    LoaderDetected { generation: u64, has_loader: bool },
    /// 文件操作完成。
    Files(FilesOutcome),
    /// 某次检查更新完成；`id` 用来丢弃已被升级流程作废的旧结果。
    UpgradeChecked {
        id: u64,
        result: Result<UpgradeCheck, String>,
    },
    /// 升级任务完成。
    UpgradeDone {
        count: usize,
        cleanup_error: Option<String>,
    },
    /// 升级任务失败或取消。
    UpgradeFailed { error: String },
}

pub(crate) struct ContentPage {
    config: ConfigRef,
    shell: Rc<Shell>,
    page_toast: PageToast,
    root_path: PathBuf,
    name: String,
    spec: ContentSpec,
    /// 当前生效的游戏目录：版本隔离开启时是实例目录，否则是 root。
    game_dir: PathBuf,
    access: ContentAccess,
    source: Source,
    providers: Arc<Providers>,
    list: Controller<ContentList>,
    header: Controller<ContentHeader>,
    library: ContentLibrary,
    detail: DetailSession,
    files: FileActions,
    upgrade: UpgradeFlow,
    /// 加载器检测代次；只接受最新一次检测的结果。
    loader_generation: u64,
    /// 内容目录监听目标；目录变化时更新，watcher 自行重建。
    watch_tx: tokio::sync::watch::Sender<PathBuf>,
    watch_started: bool,
}

impl ContentPage {
    fn loading(&self) -> bool {
        self.library.loading()
    }

    fn has_items(&self) -> bool {
        self.library.has_items()
    }

    fn content_dir(&self) -> PathBuf {
        self.game_dir.join(self.spec.kind.dir())
    }

    fn download(&self, sender: &ComponentSender<Self>) {
        if !self.access.can_install() {
            self.shell
                .page_toast(&self.page_toast, self.access.install_blocked_text());
            return;
        }
        let _ = sender.output(ContentOut::Download {
            kind: self.spec.kind,
        });
    }

    fn start_watch_if_needed(&mut self, sender: &ComponentSender<Self>) {
        if self.watch_started {
            return;
        }
        self.watch_started = true;
        let initial_dir = self.content_dir();
        let kind = self.spec.kind;
        let dirs = self.watch_tx.subscribe();
        sender.command(move |tx, shutdown| async move {
            scan::watch_content(initial_dir, kind, dirs, shutdown, move || {
                let _ = tx.send(ContentPageCmd::Watched);
            })
            .await;
        });
    }

    /// 重算游戏目录并扫描；目录变了就换监听目标。
    fn reload_if_idle(&mut self, sender: &ComponentSender<Self>) {
        if !self.library.wants_reload(self.upgrade_flow_active()) {
            return;
        }
        let (game_dir, isolated) = {
            let config = self.config.read();
            effective_game_dir(&config, &self.root_path, &self.name)
        };
        self.access.isolated = isolated;
        if game_dir != self.game_dir {
            self.game_dir = game_dir;
            let dir = self.content_dir();
            self.library.set_content_dir(dir.clone());
            self.watch_tx.send_replace(dir);
        }
        let Some(request) = self.library.begin_reload(Arc::clone(&self.providers)) else {
            return;
        };
        sender.oneshot_command(async move {
            let (generation, result) = request.run().await;
            ContentPageCmd::ScanLoaded { generation, result }
        });
    }

    fn upgrade_flow_active(&self) -> bool {
        self.files.is_busy() || self.upgrade.flow_active()
    }

    /// 模组页在显示或改名时重新检测加载器；资源包 / 光影包不依赖加载器。
    fn refresh_loader(&mut self, sender: &ComponentSender<Self>) {
        if self.spec.kind != ContentType::Mod {
            return;
        }
        self.loader_generation += 1;
        let generation = self.loader_generation;
        self.access.has_loader = None;
        let reference = VersionRef::new(self.root_path.clone(), self.name.clone());
        sender.oneshot_command(async move {
            let has_loader = detect_version(&reference).await.is_ok_and(|detected| {
                detected.loaders.iter().any(|loader| {
                    matches!(
                        loader.kind,
                        DetectedLoaderKind::Fabric
                            | DetectedLoaderKind::Forge
                            | DetectedLoaderKind::NeoForge
                    )
                })
            });
            ContentPageCmd::LoaderDetected {
                generation,
                has_loader,
            }
        });
    }

    /// 用系统文件管理器打开内容目录；目录不存在时退到游戏目录。
    fn open_folder(&self) {
        let (game_dir, _) = {
            let config = self.config.read();
            effective_game_dir(&config, &self.root_path, &self.name)
        };
        let content_dir = game_dir.join(self.spec.kind.dir());
        let target = if content_dir.is_dir() {
            content_dir
        } else {
            game_dir
        };
        let launcher = gtk::FileLauncher::new(Some(&gtk::gio::File::for_path(target)));
        launcher.launch(
            relm4::main_adw_application().active_window().as_ref(),
            None::<&gtk::gio::Cancellable>,
            |_| {},
        );
    }

    fn empty_icon(&self) -> &'static str {
        if self.library.error().is_some() {
            "dialog-warning-symbolic"
        } else {
            content_icon_name(self.spec.kind)
        }
    }

    fn empty_title(&self) -> &'static str {
        if self.library.error().is_some() {
            "无法读取内容目录"
        } else {
            self.spec.empty_title
        }
    }

    fn empty_description(&self) -> Option<&str> {
        self.library.error()
    }

    fn open_detail(&mut self, index: usize, sender: &ComponentSender<Self>) {
        if self.detail.is_open() {
            return;
        }
        let Some(row) = self.library.row(index).cloned() else {
            return;
        };
        let Some(window) = relm4::main_adw_application().active_window() else {
            return;
        };
        let upgrade_enabled =
            self.upgrade
                .row_enabled(&row, self.access.can_upgrade(), self.global_blocked());
        let delete_enabled = self.file_operation_enabled();
        let filename = row
            .path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let request = ContentDetailInit {
            window,
            path: row.path,
            filename,
            title: row.title,
            version: row.version,
            description: row.description,
            disabled: row.disabled,
            icon: row.icon,
            icon_url: row.icon_url,
            icon_name: content_icon_name(self.spec.kind),
            links: row.links,
            upgrade_enabled,
            delete_enabled,
            kind: self.spec.kind,
            reference: VersionRef::new(self.root_path.clone(), self.name.clone()),
            source: self.source.clone(),
            icons: icon_cache(),
            providers: Arc::clone(&self.providers),
            identified: row.identified.first().cloned(),
            can_upgrade: self.access.can_upgrade(),
        };
        self.detail.open(request, sender.input_sender());
    }

    fn handle_detail(&mut self, message: DetailMsg, sender: &ComponentSender<Self>) {
        let Some(outcome) = self.detail.handle(message) else {
            return;
        };
        match outcome {
            DetailOutcome::Upgrade {
                path,
                cached_update,
            } => {
                if self.library.row_by_path(&path).is_none() {
                    self.shell
                        .page_toast(&self.page_toast, "内容已变化，请重新打开");
                } else {
                    self.handle_upgrade(
                        UpgradeMsg::Row {
                            path,
                            cached_update,
                        },
                        sender,
                    );
                }
            }
            DetailOutcome::Delete { path } => self.request_delete(path, sender),
        }
    }

    fn sync_controls(&self) {
        let view = HeaderView::new(
            self.access,
            self.library.loading(),
            self.library.has_items(),
            self.upgrade.has_checks(),
            self.global_blocked(),
        );
        let _ = self.header.sender().send(ContentHeaderMsg::Sync(view));
        let file_operation_enabled = self.file_operation_enabled();
        let _ = self
            .list
            .sender()
            .send(ContentListMsg::SetToggleEnabled(file_operation_enabled));
        if let Some(path) = self.detail.path() {
            let enabled = self
                .library
                .row_index_by_path(path)
                .and_then(|index| self.library.row(index))
                .is_some_and(|row| {
                    self.upgrade
                        .row_enabled(row, self.access.can_upgrade(), self.global_blocked())
                });
            self.detail.sync_upgrade_enabled(enabled);
        }
        self.detail.sync_delete_enabled(file_operation_enabled);
    }

    fn file_operation_enabled(&self) -> bool {
        !self.global_blocked() && !self.upgrade.has_checks()
    }

    fn global_blocked(&self) -> bool {
        self.library.loading()
            || self.files.is_busy()
            || self.upgrade.is_running()
            || self.upgrade.has_dialog_or_pending()
    }
}

/// 实例生效的游戏目录，和启动流程使用同一套版本隔离规则。
pub(crate) fn effective_game_dir(config: &Config, root: &Path, name: &str) -> (PathBuf, bool) {
    let isolated = config
        .load_instance_sync(root, name)
        .launch
        .version_isolation;
    let dir = if isolated {
        version_dir(root, name)
    } else {
        root.to_path_buf()
    };
    (dir, isolated)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access(kind: ContentType, isolated: bool, has_loader: Option<bool>) -> ContentAccess {
        ContentAccess {
            kind,
            isolated,
            has_loader,
            is_modpack: false,
        }
    }

    #[test]
    fn mod_install_and_upgrade_require_isolation_and_loader() {
        let ready = access(ContentType::Mod, true, Some(true));
        assert!(ready.can_install());
        assert!(ready.can_upgrade());

        let no_loader = access(ContentType::Mod, true, Some(false));
        assert!(!no_loader.can_install());
        assert!(!no_loader.can_upgrade());

        let checking = access(ContentType::Mod, true, None);
        assert!(!checking.can_install());
        assert!(!checking.can_upgrade());
    }

    #[test]
    fn mod_without_isolation_cannot_install_even_with_loader() {
        let not_isolated = access(ContentType::Mod, false, Some(true));
        assert!(!not_isolated.can_install());
        assert!(!not_isolated.can_upgrade());
    }

    #[test]
    fn packs_keep_install_without_isolation_but_cannot_upgrade() {
        for kind in [ContentType::ResourcePack, ContentType::ShaderPack] {
            let not_isolated = access(kind, false, Some(true));
            assert!(not_isolated.can_install());
            assert!(!not_isolated.can_upgrade());

            let isolated = access(kind, true, Some(true));
            assert!(isolated.can_install());
            assert!(isolated.can_upgrade());
        }
    }

    #[test]
    fn packs_do_not_depend_on_mod_loader() {
        for kind in [ContentType::ResourcePack, ContentType::ShaderPack] {
            let no_loader = access(kind, true, Some(false));
            assert!(no_loader.can_install());
            assert!(no_loader.can_upgrade());
        }
    }

    #[test]
    fn modpack_cannot_upgrade_content() {
        let modpack = ContentAccess {
            kind: ContentType::Mod,
            isolated: true,
            has_loader: Some(true),
            is_modpack: true,
        };
        assert!(modpack.can_install());
        assert!(!modpack.can_upgrade());
        assert!(modpack.upgrade_blocked_text().contains("整合包"));
    }
}
