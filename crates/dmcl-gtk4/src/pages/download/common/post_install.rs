//! 安装成功后的收尾工作：写实例分类、图标与清理临时归档。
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
use crate::widgets::instance_icon::{IconChoice, save_png};

pub(crate) struct PostInstallInit {
    pub(crate) handle: TaskHandle<InstallOutcome>,
    pub(crate) shell: Rc<Shell>,
    pub(crate) root_path: PathBuf,
    pub(crate) name: String,
    pub(crate) category: String,
    pub(crate) icon: IconChoice,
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
    Finished(Option<String>),
}

struct PostInstall {
    shell: Rc<Shell>,
    root_path: PathBuf,
    name: String,
    category: String,
    icon: IconChoice,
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
        let icon = self.icon.clone();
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

            let mut errors = Vec::new();
            match &icon {
                IconChoice::Auto => {}
                IconChoice::Custom(source) => {
                    let source = source.clone();
                    let destination = version_dir(&root_path, &name).join("logo.png");
                    let saved =
                        tokio::task::spawn_blocking(move || save_png(&source, &destination))
                            .await
                            .unwrap_or_else(|err| Err(format!("图标保存任务失败：{err}")));
                    if let Err(err) = saved {
                        errors.push(format!("写入实例图标失败：{err}"));
                    }
                }
                IconChoice::Builtin(_) => {
                    // 整合包安装可能已经写了平台图标；显式选择内置图标时以元数据为准。
                    let logo = version_dir(&root_path, &name).join("logo.png");
                    match tokio::fs::remove_file(&logo).await {
                        Ok(()) => {}
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                        Err(err) => errors.push(format!("无法删除自定义图标：{err}")),
                    }
                }
            }

            let logo_exists = tokio::fs::metadata(version_dir(&root_path, &name).join("logo.png"))
                .await
                .is_ok_and(|metadata| metadata.is_file());
            let reference = VersionRef::new(root_path.clone(), name.clone());
            let lock = InstanceLock::acquire(&reference).await;
            let metadata =
                dmcl_config::update_instance_metadata(&root_path, &name, &lock, move |metadata| {
                    metadata.category = Some(category);
                    metadata.icon = match icon {
                        IconChoice::Builtin(icon) => Some(icon),
                        IconChoice::Custom(_) => Some(dmcl_config::InstanceIcon::Custom),
                        // 整合包安装可能自带平台 logo.png；自动模式下继续显示它。
                        IconChoice::Auto if logo_exists => Some(dmcl_config::InstanceIcon::Custom),
                        IconChoice::Auto => None,
                    };
                })
                .await;
            if let Err(err) = metadata {
                errors.push(format!("写入实例元数据失败：{err:#}"));
            }

            PostInstallCmd::Finished((!errors.is_empty()).then(|| errors.join("\n")))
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
            PostInstallCmd::Finished(error) => {
                if let Some(err) = error {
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
