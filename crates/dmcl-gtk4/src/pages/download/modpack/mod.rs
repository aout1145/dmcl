//! 整合包安装：本地导入模态对话框与在线整合包浏览页。
//!
//! 主页「添加实例」的「导入」选好本地 `.mrpack` / CurseForge zip 后打开
//! [`dialog::ModpackImportDialog`]；「整合包」打开 [`browse::ModpackBrowsePage`]，在浏览页
//! 选中版本后先把整合包下载到临时目录，再打开同一个导入对话框安装。

mod browse;
mod dialog;

pub(crate) use browse::ModpackBrowsePage;
pub(crate) use dialog::{ModpackImportDialog, ModpackImportInit, ModpackImportOut};

use relm4::gtk;
use relm4::gtk::gio;
use relm4::gtk::prelude::*;

pub(crate) fn choose_modpack_file(on_pick: impl FnOnce(std::path::PathBuf) + 'static) {
    let Some(parent) = relm4::main_adw_application().active_window() else {
        return;
    };
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("整合包文件 (*.mrpack, *.zip)"));
    filter.add_pattern("*.mrpack");
    filter.add_pattern("*.zip");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    let dialog = gtk::FileDialog::builder()
        .title("选择整合包文件")
        .accept_label("选择")
        .filters(&filters)
        .build();
    dialog.open(Some(&parent), None::<&gio::Cancellable>, move |result| {
        if let Some(path) = result.ok().and_then(|file| file.path()) {
            on_pick(path);
        }
    });
}
