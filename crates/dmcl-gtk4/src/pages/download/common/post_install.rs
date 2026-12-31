//! 安装成功后的收尾工作：写实例分类、自定义图标与清理临时归档。
//!
//! 新建实例页与整合包导入对话框在提交安装后立即关闭，收尾工作必须脱离页面生命周期继续
//! 执行。这里用一个独立组件承载 `CommandOutput`：启动后把 `ComponentStream` 交给主上下文
//! 的本地任务，收尾组件输出完成信号后随输出流一起销毁，不依赖页面或手写 channel。

use std::path::PathBuf;
use std::rc::Rc;

use relm4::gtk;
use relm4::prelude::*;

use dmcl_game::{InstanceLock, VersionRef};
use dmcl_install::InstallOutcome;
use dmcl_mcmeta::layout::version_dir;

use crate::app::Shell;
use crate::app::shell::TaskHandle;
use crate::widgets::instance_icon::save_png;

pub(crate) struct PostInstallInit {
    pub(crate) handle: TaskHandle<InstallOutcome>,
    pub(crate) shell: Rc<Shell>,
    pub(crate) root_path: PathBuf,
    pub(crate) name: String,
    pub(crate) category: String,
    pub(crate) icon: Option<PathBuf>,
    /// 在线下载的临时整合包目录；安装任务结束后清理。
    pub(crate) cleanup_dir: Option<PathBuf>,
}

#[derive(Debug)]
pub(super) enum PostInstallMsg {
    Start,
}

#[derive(Debug)]
pub(super) enum PostInstallOut {
    Done,
}

#[derive(Debug)]
enum PostInstallCmd {
    Aborted,
    Finished { category_error: Option<String> },
    IconSaved(Result<(), String>),
}

struct PostInstall {
    shell: Rc<Shell>,
    root_path: PathBuf,
    name: String,
    category: String,
    icon: Option<PathBuf>,
    cleanup_dir: Option<PathBuf>,
    handle: Option<TaskHandle<InstallOutcome>>,
}

#[relm4::component(pub(super))]
impl Component for PostInstall {
    type Init = PostInstallInit;
    type Input = PostInstallMsg;
    type Output = PostInstallOut;
    type CommandOutput = PostInstallCmd;

    view! {
        gtk::Box {}
    }

    fn init(
        init: Self::Init,
        _root: Self::Root,
        _sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let PostInstallInit {
            handle,
            shell,
            root_path,
            name,
            category,
            icon,
            cleanup_dir,
        } = init;
        let model = PostInstall {
            shell,
            root_path,
            name,
            category,
            icon,
            cleanup_dir,
            handle: Some(handle),
        };
        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, _message: Self::Input, sender: ComponentSender<Self>, _root: &Self::Root) {
        let Some(handle) = self.handle.take() else {
            return;
        };
        let root_path = self.root_path.clone();
        let name = self.name.clone();
        let category = self.category.clone();
        let cleanup_dir = self.cleanup_dir.take();
        sender.oneshot_command(async move {
            let result = handle.finished().await;
            if let Some(dir) = cleanup_dir {
                let _ = tokio::fs::remove_dir_all(dir).await;
            }
            // 安装是版本级原子的：失败 / 取消会回滚整个版本目录，分类和图标也不留下。
            if result.is_err() {
                return PostInstallCmd::Aborted;
            }
            let category_error = if category.is_empty() {
                None
            } else {
                let lock =
                    InstanceLock::acquire(&VersionRef::new(root_path.clone(), name.clone())).await;
                dmcl_config::write_instance_category(&root_path, &name, &category, &lock)
                    .await
                    .err()
                    .map(|err| format!("写入实例分类失败：{err:#}"))
            };
            PostInstallCmd::Finished { category_error }
        });
    }

    fn update_cmd(
        &mut self,
        message: Self::CommandOutput,
        sender: ComponentSender<Self>,
        _root: &Self::Root,
    ) {
        match message {
            PostInstallCmd::Aborted => {}
            PostInstallCmd::Finished { category_error } => {
                if let Some(err) = category_error {
                    self.shell.global_toast(&err);
                }
                if let Some(source) = self.icon.take() {
                    let destination = version_dir(&self.root_path, &self.name).join("logo.png");
                    sender.spawn_oneshot_command(move || {
                        PostInstallCmd::IconSaved(
                            save_png(&source, &destination)
                                .map_err(|err| format!("写入实例图标失败：{err}")),
                        )
                    });
                    return;
                }
            }
            PostInstallCmd::IconSaved(result) => {
                if let Err(err) = result {
                    self.shell.global_toast(&err);
                }
            }
        }
        let _ = sender.output(PostInstallOut::Done);
    }
}

/// 启动一个脱离安装页生命周期的收尾组件；输出流收到完成信号后自动结束其运行时。
pub(crate) fn spawn(init: PostInstallInit) {
    let connector = PostInstall::builder().launch(init);
    let sender = connector.sender().clone();
    let stream = connector.into_stream();
    let _ = sender.send(PostInstallMsg::Start);
    let _handle = gtk::glib::spawn_future_local(async move {
        let _ = stream.recv_one().await;
    });
}
