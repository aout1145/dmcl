//! 页面路由：主页、实例页与内容下载页的打开及状态同步。

use std::path::PathBuf;

use dmcl_content::ContentType;
use relm4::adw;
use relm4::prelude::*;

use super::header::HeaderMsg;
use super::page_host::PageSlot;
use super::{AppModel, AppMsg, ContentTab, HomeSlot, InstanceTab};
use crate::pages::download::content::{
    ContentDownloadArgs, ContentDownloadPage, ContentMsg as ContentDownloadMsg,
    DownloadMsg as ContentDownloadSubMsg,
};
use crate::pages::download::custom::CustomPage;
use crate::pages::download::modpack::ModpackPage;
use crate::pages::home::{HomeMsg, HomePage};
use crate::pages::settings::{InstanceOut, InstancePage};

impl AppModel {
    /// 向导完成后切到当前默认目录的主页，并关掉启动时的初始主页标签。
    pub(super) fn open_setup_root(&mut self, sender: &ComponentSender<Self>) {
        let (default_root, roots) = {
            let config = self.config.read();
            (
                config
                    .minecraft
                    .default_root_name()
                    .unwrap_or_default()
                    .to_string(),
                config.minecraft.roots(),
            )
        };
        // 向导里可能刚新增了目录；先把主页补建出来，再打开标签。
        self.sync_roots(roots, sender);

        if default_root != self.startup_root
            && let Some(home) = self
                .homes
                .iter()
                .find(|home| home.name == self.startup_root)
            && let Some(tab) = &home.page.tab
        {
            self.page_host.view.close_page(tab);
        }
        self.open_home(&default_root);
    }

    /// 新建实例页绑定到发出请求的主页 root，并带上主页已有分类的拷贝。
    pub(super) fn open_custom(
        &mut self,
        root_name: &str,
        categories: Vec<String>,
        sender: &ComponentSender<Self>,
    ) {
        let root_path = match self.config.read().minecraft.root_path(root_name) {
            Ok(path) => path,
            Err(err) => {
                self.shell
                    .global_toast(&format!("无法确定安装目录：{err:#}"));
                return;
            }
        };
        let (id, tab) = self.alloc_tab(false, sender);
        let shell = self.shell.clone();
        let page = self
            .page_host
            .open_page::<CustomPage>(tab, (shell, root_path, categories));
        self.bind_tab(id, &page);
    }

    /// 安装整合包页绑定到发出请求的主页 root，并带上主页已有分类与已选整合包文件。
    pub(super) fn open_modpack(
        &mut self,
        root_name: &str,
        categories: Vec<String>,
        path: PathBuf,
        sender: &ComponentSender<Self>,
    ) {
        let root_path = match self.config.read().minecraft.root_path(root_name) {
            Ok(path) => path,
            Err(err) => {
                self.shell
                    .global_toast(&format!("无法确定安装目录：{err:#}"));
                return;
            }
        };
        let (id, tab) = self.alloc_tab(false, sender);
        let shell = self.shell.clone();
        let page = self
            .page_host
            .open_page::<ModpackPage>(tab, (shell, root_path, categories, path));
        self.bind_tab(id, &page);
    }

    /// 打开或聚焦某个实例的设置页；同一个 `(root, 实例名)` 只保留一个标签。
    pub(super) fn open_instance(
        &mut self,
        root_name: &str,
        name: String,
        categories: Vec<String>,
        sender: &ComponentSender<Self>,
    ) {
        let key = (root_name.to_string(), name.clone());
        if let Some(entry) = self.instance_tabs.get(&key) {
            self.page_host.view.set_selected_page(&entry.tab);
            return;
        }
        let root_path = match self.config.read().minecraft.root_path(root_name) {
            Ok(path) => path,
            Err(err) => {
                self.shell
                    .global_toast(&format!("无法确定安装目录：{err:#}"));
                return;
            }
        };
        let root = root_name.to_string();
        let (id, tab_title) = self.alloc_tab(false, sender);
        let shell = self.shell.clone();
        let page = self
            .page_host
            .open_page_with_output::<InstancePage, AppMsg>(
                tab_title,
                (shell, root_path, name, categories),
                sender.input_sender(),
                move |out| AppMsg::Instance {
                    root: root.clone(),
                    out,
                },
            );
        self.bind_tab(id, &page);
        self.instance_tabs.insert(
            key,
            InstanceTab {
                tab: page,
                dirty: false,
            },
        );
    }

    /// 处理实例设置页的改名 / 删除，同步标签索引。
    pub(super) fn on_instance_out(
        &mut self,
        root_name: &str,
        out: InstanceOut,
        root: &adw::ApplicationWindow,
        sender: &ComponentSender<Self>,
    ) {
        let reload_home = !matches!(&out, InstanceOut::Dirty { .. });
        match out {
            InstanceOut::Renamed { old, new } => {
                let old_key = (root_name.to_string(), old.clone());
                let new_key = (root_name.to_string(), new.clone());
                let previous = self
                    .instance_tabs
                    .remove(&old_key)
                    .and_then(|entry| self.instance_tabs.insert(new_key, entry));
                if let Some(previous) = previous {
                    self.page_host.view.close_page(&previous.tab);
                }

                let kinds: Vec<ContentType> = self
                    .content_tabs
                    .keys()
                    .filter(|(tab_root, instance, _)| tab_root == root_name && instance == &old)
                    .map(|(_, _, kind)| *kind)
                    .collect();
                for kind in kinds {
                    let old_content_key = (root_name.to_string(), old.clone(), kind);
                    let Some(entry) = self.content_tabs.remove(&old_content_key) else {
                        continue;
                    };
                    self.page_host.send::<ContentDownloadPage>(
                        &entry.tab,
                        ContentDownloadMsg::Download(ContentDownloadSubMsg::SetInstance {
                            name: new.clone(),
                        }),
                    );
                    let new_content_key = (root_name.to_string(), new.clone(), kind);
                    let previous = self.content_tabs.insert(new_content_key, entry);
                    if let Some(previous) = previous {
                        self.page_host.view.close_page(&previous.tab);
                    }
                }
            }
            InstanceOut::Deleted { name } => {
                let key = (root_name.to_string(), name.clone());
                if let Some(entry) = self.instance_tabs.remove(&key) {
                    self.page_host.view.close_page(&entry.tab);
                }
                let kinds: Vec<ContentType> = self
                    .content_tabs
                    .keys()
                    .filter(|(tab_root, instance, _)| tab_root == root_name && instance == &name)
                    .map(|(_, _, kind)| *kind)
                    .collect();
                for kind in kinds {
                    let key = (root_name.to_string(), name.clone(), kind);
                    if let Some(entry) = self.content_tabs.remove(&key) {
                        self.page_host.view.close_page(&entry.tab);
                    }
                }
            }
            InstanceOut::Dirty { name, dirty } => {
                if let Some(entry) = self.instance_tabs.get_mut(&(root_name.to_string(), name)) {
                    entry.dirty = dirty;
                }
            }
            InstanceOut::DownloadContent {
                reference,
                kind,
                game_version,
                loader,
            } => {
                let key = (root_name.to_string(), reference.name.clone(), kind);
                if let Some(tab) = self.content_tabs.get(&key).map(|entry| entry.tab.clone()) {
                    self.page_host.send::<ContentDownloadPage>(
                        &tab,
                        ContentDownloadMsg::Download(ContentDownloadSubMsg::SetInstance {
                            name: reference.name,
                        }),
                    );
                    self.page_host.view.set_selected_page(&tab);
                } else {
                    let (id, tab_title) = self.alloc_tab(false, sender);
                    let shell = self.shell.clone();
                    let page = self.page_host.open_page::<ContentDownloadPage>(
                        tab_title,
                        (
                            shell,
                            root.clone(),
                            ContentDownloadArgs {
                                reference,
                                kind,
                                game_version,
                                loader,
                            },
                        ),
                    );
                    self.bind_tab(id, &page);
                    self.content_tabs.insert(key, ContentTab { tab: page });
                }
            }
        }
        if reload_home && let Some(home) = self.homes.iter().find(|home| home.name == root_name) {
            let _ = home.page.controller.sender().send(HomeMsg::Reload);
        }
    }

    /// 共享配置变更后同步 root 主页与标题栏菜单。
    pub(super) fn on_config_changed(&mut self, sender: &ComponentSender<Self>) {
        // roots 只增不减：新 root 补建常驻主页，删掉的保留页面；菜单按配置刷新。
        let roots = self.config.read().minecraft.roots();
        self.sync_roots(roots, sender);
    }

    /// 配置里的 root 有增减：给新 root 补建主页，再把菜单交给标题栏。
    ///
    /// 只在新增时建页面——同名的 root 改路径不重建（页面已经按旧路径挂了 watcher），
    /// 删除 root 也不销毁页面，已经打开的标签保留。
    pub(super) fn sync_roots(
        &mut self,
        roots: Vec<(String, PathBuf)>,
        sender: &ComponentSender<Self>,
    ) {
        for (name, path) in &roots {
            if self.homes.iter().any(|home| &home.name == name) {
                continue;
            }
            let (id, tab) = self.alloc_tab(true, sender);
            let controller = HomePage::builder()
                .launch((self.shell.clone(), path.clone(), tab))
                .forward(sender.input_sender(), {
                    let name = name.clone();
                    move |out| AppMsg::Home {
                        root: name.clone(),
                        out,
                    }
                });
            self.homes.push(HomeSlot {
                name: name.clone(),
                page: PageSlot {
                    controller,
                    tab: None,
                    tab_id: id,
                },
            });
        }
        let _ = self.header.sender().send(HeaderMsg::SetRoots(roots));
    }
}
