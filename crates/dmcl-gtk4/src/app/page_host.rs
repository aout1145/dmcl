//! 页面生命周期：一次性页面用 [`PageHost`] 懒创建，长期保活页面用 [`PageSlot`] 直接持有。
//!
//! 一次性页面（如 `CustomPage`）实现 [`Page`]，`Init` 固定是 [`PageInit`]（标签句柄 + 页面
//! 自己的参数）。打开页面用 [`PageHost::open_page`]：它启动组件、把根控件 append 成新的标签
//! 页、切到新标签页，并**保活**组件控制器；标签被移除时（`page-detached`）再把它丢掉。
//!
//! 长期保活页面（如主页和设置页）在启动时创建好组件，由 [`PageSlot`] 持有控制器与当前标签；
//! 关闭标签只清空标签句柄，组件本身继续存活，重新打开时把同一个根控件挂到新标签。
//!
//! 页面拿到的 [`TabTitle`] 只带标签 id 与根组件的消息发送端：改标题、图标或关闭标签都发消息
//! 回到根组件，由根组件统一更新模型与真实标签页。

use std::any::Any;
use std::collections::HashMap;

use relm4::adw;
use relm4::gtk;
use relm4::gtk::prelude::*;
use relm4::prelude::*;

use super::AppMsg;

/// 页面用来改标签标题、图标或关闭标签的句柄。
///
/// 句柄本身不保存标签页状态；所有操作都以消息送回根组件，页面关闭后发送失败会被忽略。
#[derive(Clone)]
pub(crate) struct TabTitle {
    id: u64,
    input: relm4::Sender<AppMsg>,
}

impl TabTitle {
    pub(super) fn new(id: u64, input: relm4::Sender<AppMsg>) -> Self {
        Self { id, input }
    }

    /// 改标签标题。
    pub fn set_title(&self, title: &str) {
        let _ = self.input.send(AppMsg::SetTabTitle {
            id: self.id,
            title: title.to_string(),
        });
    }

    /// 改标签图标（主题 symbolic 图标名）。
    pub fn set_icon_name(&self, icon_name: &str) {
        let _ = self.input.send(AppMsg::SetTabIcon {
            id: self.id,
            icon_name: icon_name.to_string(),
        });
    }

    /// 请求关闭这个标签页（走 `AdwTabView` 的默认关闭行为；所有页面都允许关闭）。
    pub fn close(&self) {
        let _ = self.input.send(AppMsg::CloseTab(self.id));
    }
}

/// 能作为标签页打开的页面组件：`Init` 是 [`PageInit`]。
pub(crate) trait Page: Component<Root: IsA<gtk::Widget>> + 'static {
    /// [`PageHost::open_page`] 的实参，也就是 [`PageInit::args`]。
    ///
    /// 参数不止一个时打包成元组（如 `(String, u32)`）；没有参数就是 `()`。
    type Args;
}

/// 页面组件的初始化参数：[`TabTitle`] + 页面自己的参数。
pub(crate) struct PageInit<A> {
    pub tab: TabTitle,
    pub args: A,
}

/// 页面宿主：持有标签视图，并管一次性页面打开后的控制器生命周期。
pub(crate) struct PageHost {
    /// 标签视图；根组件通过它切换 / 关闭标签，不单独再存一份控件句柄。
    pub(crate) view: adw::TabView,
    /// 保活表：打开的页面（关标签时丢弃）。键是标签页，值是组件控制器。
    opened: HashMap<adw::TabPage, Box<dyn Any>>,
}

impl PageHost {
    pub fn new(view: adw::TabView) -> Self {
        Self {
            view,
            opened: HashMap::new(),
        }
    }

    /// 打开一个页面，返回它的标签页。
    pub fn open_page<C>(&mut self, tab: TabTitle, args: C::Args) -> adw::TabPage
    where
        C: Page + Component<Init = PageInit<C::Args>>,
    {
        let connector = C::builder().launch(PageInit { tab, args });
        let page = self.view.append(connector.widget());
        // 新开的页面直接切过去，不用等用户再点一下标签。
        self.view.set_selected_page(&page);
        self.opened
            .insert(page.clone(), Box::new(connector.detach()));
        page
    }

    /// 打开一个页面，并把组件输出转发给 `sender`。
    pub fn open_page_with_output<C, M>(
        &mut self,
        tab: TabTitle,
        args: C::Args,
        sender: &relm4::Sender<M>,
        map: impl Fn(C::Output) -> M + 'static,
    ) -> adw::TabPage
    where
        C: Page + Component<Init = PageInit<C::Args>>,
        M: 'static,
    {
        let connector = C::builder()
            .launch(PageInit { tab, args })
            .forward(sender, map);
        let page = self.view.append(connector.widget());
        self.view.set_selected_page(&page);
        self.opened.insert(page.clone(), Box::new(connector));
        page
    }

    /// 标签页被移除时丢掉页面的保活（由 `page-detached` 调用）。
    pub fn close(&mut self, page: &adw::TabPage) {
        self.opened.remove(page);
    }

    /// 给一个已打开页面发消息；页面已关闭或类型不匹配时静默忽略。
    pub fn send<C>(&self, page: &adw::TabPage, message: C::Input)
    where
        C: Component + 'static,
        C::Input: 'static,
    {
        let Some(controller) = self
            .opened
            .get(page)
            .and_then(|controller| controller.downcast_ref::<Controller<C>>())
        else {
            return;
        };
        let _ = controller.sender().send(message);
    }
}

/// 长期保活页面的句柄：组件控制器、标签 id 与当前标签。
///
/// 页面在启动时创建，关闭标签只把 [`PageSlot::tab`] 置空，控制器和组件状态继续保留；
/// 再次打开时把同一个根控件挂到新标签。
pub(crate) struct PageSlot<C: Component> {
    pub(crate) controller: Controller<C>,
    /// 当前标签；关闭后为 `None`。
    pub(crate) tab: Option<adw::TabPage>,
    /// 标签在根组件模型里的稳定 id。
    pub(crate) tab_id: u64,
}

impl<C> PageSlot<C>
where
    C: Component<Root: IsA<gtk::Widget>>,
{
    /// 已打开就聚焦；否则把组件根控件挂成新标签并返回它。
    pub fn open(&mut self, view: &adw::TabView) -> Option<adw::TabPage> {
        match &self.tab {
            Some(tab) => {
                view.set_selected_page(tab);
                None
            }
            None => {
                let tab = view.append(self.controller.widget());
                view.set_selected_page(&tab);
                self.tab = Some(tab.clone());
                Some(tab)
            }
        }
    }

    /// 标签被移除时清空句柄。
    pub fn close(&mut self, page: &adw::TabPage) {
        if self.tab.as_ref() == Some(page) {
            self.tab = None;
        }
    }
}
