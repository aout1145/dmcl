//! 分类选择器：展开行 + 已有分类 + 自定义输入。
//!
//! 新建实例页与实例设置页共用。用户选已有分类、取消选择时发 [`CategoryPickerOut::Selected`]；
//! 在自定义输入框里打字时发 [`CategoryPickerOut::Edited`]，让需要防抖保存的页面自己安排写入。

use relm4::adw;
use relm4::adw::prelude::*;
use relm4::gtk;
use relm4::prelude::*;

use crate::gui::gtk4::PendingText;

const UNCATEGORIZED: &str = "未分类";

/// 组件初始化参数。
pub(crate) struct CategoryPickerInit {
    pub(crate) categories: Vec<String>,
    pub(crate) category: String,
}

/// 组件输入。
#[derive(Debug)]
pub(crate) enum CategoryPickerMsg {
    /// 自定义输入框内容变化。
    Edited(String),
    /// 选中已有分类。
    Select(String),
    /// 取消分类。
    Clear,
    /// 程序设置分类（不产生输出）。
    SetCategory(String),
    /// 展开状态随用户操作变化。
    Expanded(bool),
}

/// 组件输出。
#[derive(Debug)]
pub(crate) enum CategoryPickerOut {
    /// 通过选择已有分类或取消选择确定的分类。
    Selected(String),
    /// 输入框里的分类正在编辑。
    Edited(String),
}

pub(crate) struct CategoryPicker {
    category: String,
    expanded: bool,
    choices: FactoryVecDeque<CategoryChoice>,
    /// 仅程序设置分类时把新值写回输入框。
    pending_entry_text: PendingText,
}

impl CategoryPicker {
    fn subtitle(&self) -> &str {
        if self.category.trim().is_empty() {
            UNCATEGORIZED
        } else {
            &self.category
        }
    }

    fn has_category(&self) -> bool {
        !self.category.trim().is_empty()
    }

    /// 把当前分类的选中标记同步给所有已有分类行。
    fn refresh_selection(&self) {
        let selected = self.category.trim();
        for index in 0..self.choices.len() {
            let is_selected = self
                .choices
                .get(index)
                .is_some_and(|choice| choice.category.as_str() == selected);
            self.choices.send(index, is_selected);
        }
    }

    fn apply_category(&mut self, category: String) -> bool {
        if self.category == category {
            return false;
        }
        self.category = category;
        self.refresh_selection();
        true
    }
}

/// 展开区里的一条已有分类。
struct CategoryChoice {
    category: String,
    selected: bool,
}

#[relm4::factory]
impl FactoryComponent for CategoryChoice {
    type Init = (String, bool);
    type Input = bool;
    type Output = String;
    type CommandOutput = ();
    type ParentWidget = adw::ExpanderRow;
    type Index = DynamicIndex;

    view! {
        adw::ActionRow {
            add_css_class: "dmcl-category-choice",
            // 分类由用户输入，`&`、`<` 等字符按纯文本显示。
            set_use_markup: false,
            #[watch]
            set_title: &self.category,
            set_activatable: true,

            add_suffix = &gtk::Image {
                set_icon_name: Some("object-select-symbolic"),
                #[watch]
                set_visible: self.selected,
                add_css_class: "accent",
                set_valign: gtk::Align::Center,
            },

            connect_activated[sender] => move |_| {
                let _ = sender.output(category.clone());
            },
        }
    }

    fn init_model(
        (category, selected): Self::Init,
        _index: &DynamicIndex,
        _sender: FactorySender<Self>,
    ) -> Self {
        Self { category, selected }
    }

    fn init_widgets(
        &mut self,
        _index: &DynamicIndex,
        _root: Self::Root,
        _returned_widget: &gtk::Widget,
        sender: FactorySender<Self>,
    ) -> Self::Widgets {
        let category = self.category.clone();
        let widgets = view_output!();
        widgets
    }

    fn update(&mut self, selected: Self::Input, _sender: FactorySender<Self>) {
        self.selected = selected;
    }
}

#[relm4::component(pub(crate))]
impl SimpleComponent for CategoryPicker {
    type Init = CategoryPickerInit;
    type Input = CategoryPickerMsg;
    type Output = CategoryPickerOut;

    view! {
        adw::ExpanderRow {
            set_title: "分类",
            set_use_markup: false,
            #[watch]
            set_subtitle: model.subtitle(),
            set_show_enable_switch: false,
            #[watch]
            #[block_signal(expander_handler)]
            set_expanded: model.expanded,

            connect_expanded_notify[input = sender.input_sender().clone()] => move |row| {
                let _ = input.send(CategoryPickerMsg::Expanded(row.is_expanded()));
            } @expander_handler,

            add_suffix = &gtk::Button::from_icon_name("window-close-symbolic") {
                add_css_class: "flat",
                set_valign: gtk::Align::Center,
                set_tooltip_text: Some("取消选择（未分类）"),
                #[watch]
                set_visible: model.has_category(),
                connect_clicked[sender] => move |_| sender.input(CategoryPickerMsg::Clear),
            },

            add_row = &adw::EntryRow {
                set_title: "自定义分类",
                set_tooltip_text: Some("留空表示未分类"),
                #[track = "model.pending_entry_text.is_pending()"]
                #[block_signal(entry_handler)]
                set_text: model.pending_entry_text.text(),

                connect_changed[sender] => move |row| {
                    sender.input(CategoryPickerMsg::Edited(row.text().into()));
                } @entry_handler,
            },
        }
    }

    fn init(
        init: Self::Init,
        root: Self::Root,
        sender: ComponentSender<Self>,
    ) -> ComponentParts<Self> {
        let CategoryPickerInit {
            categories,
            category,
        } = init;

        let mut choices = FactoryVecDeque::builder()
            .launch(root.clone())
            .forward(sender.input_sender(), CategoryPickerMsg::Select);
        {
            let selected = category.trim();
            let mut guard = choices.guard();
            for name in categories {
                let is_selected = name.as_str() == selected;
                guard.push_back((name, is_selected));
            }
        }

        let model = Self {
            pending_entry_text: PendingText::new(category.clone()),
            category,
            expanded: false,
            choices,
        };

        let widgets = view_output!();
        ComponentParts { model, widgets }
    }

    fn update(&mut self, message: Self::Input, sender: ComponentSender<Self>) {
        self.pending_entry_text.clear();
        match message {
            CategoryPickerMsg::Edited(text) => {
                if text == self.category {
                    return;
                }
                self.category = text.clone();
                self.refresh_selection();
                let _ = sender.output(CategoryPickerOut::Edited(text));
            }
            CategoryPickerMsg::Select(category) => {
                if self.apply_category(category.clone()) {
                    self.pending_entry_text.request(category.clone());
                }
                self.expanded = false;
                let _ = sender.output(CategoryPickerOut::Selected(category));
            }
            CategoryPickerMsg::Clear => {
                if self.apply_category(String::new()) {
                    self.pending_entry_text.request(String::new());
                }
                let _ = sender.output(CategoryPickerOut::Selected(String::new()));
            }
            CategoryPickerMsg::SetCategory(category) => {
                if self.apply_category(category.clone()) {
                    self.pending_entry_text.request(category);
                }
            }
            CategoryPickerMsg::Expanded(expanded) => self.expanded = expanded,
        }
    }
}
