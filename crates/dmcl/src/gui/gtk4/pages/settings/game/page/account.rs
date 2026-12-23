//! 账户分组：从全局账户表里选默认账户。

use relm4::adw;
use relm4::prelude::*;

use crate::config::{AccountConfig, Config, LaunchConfig};
use crate::gui::gtk4::pages::settings::common::{
    ChoiceRow, ChoiceRowInit, ChoiceRowMsg, ChoiceRowOut, account_type_label, account_username,
};

use super::super::{ACCOUNT_NONE_INDEX, account_for_index, account_index_for, account_label};
use super::GameOptionsMsg;

pub(super) struct AccountGroup {
    rows: FactoryVecDeque<ChoiceRow>,
    accounts: Vec<(String, AccountConfig)>,
    /// 当前选中的账户下标；账户从 1 开始，0 表示还没有选中账户。
    pub(super) index: u32,
}

impl AccountGroup {
    pub(super) fn new(expander: &adw::ExpanderRow, input: &relm4::Sender<GameOptionsMsg>) -> Self {
        let rows = FactoryVecDeque::builder()
            .launch(expander.clone())
            .forward(input, |out| match out {
                ChoiceRowOut::Selected(index) => GameOptionsMsg::AccountSelected(index),
            });
        Self {
            rows,
            accounts: Vec::new(),
            index: ACCOUNT_NONE_INDEX,
        }
    }

    /// 读取全局账户表，按当前配置定位选中项并重建选择行。
    pub(super) fn reload(&mut self, config: &Config, launch: &LaunchConfig) {
        self.accounts = config
            .accounts
            .iter()
            .map(|(name, account)| (name.clone(), account.clone()))
            .collect();
        self.index = account_index_for(&self.accounts, &launch.account);

        let mut guard = self.rows.guard();
        guard.clear();
        for (offset, (_, account)) in self.accounts.iter().enumerate() {
            guard.push_back(ChoiceRowInit {
                index: offset as u32 + 1,
                title: account_username(account).to_string(),
                subtitle: account_type_label(account).to_string(),
                detail: String::new(),
                avatar: Some(account.clone()),
                selected: false,
            });
        }
    }

    /// 按当前配置重新定位选中下标（不改列表）。
    pub(super) fn refresh_index(&mut self, launch: &LaunchConfig) {
        self.index = account_index_for(&self.accounts, &launch.account);
    }

    /// 同步对勾；`inherited` 为 true 时整列都不选中。
    pub(super) fn sync(&self, inherited: bool) {
        for position in 0..self.rows.len() {
            self.rows.send(
                position,
                ChoiceRowMsg::SetSelected(!inherited && position as u32 + 1 == self.index),
            );
        }
    }

    /// 选中账户：返回新的 `launch.account`；没有变化时返回 `None`。
    pub(super) fn select(&mut self, index: u32, inherited: bool) -> Option<Option<String>> {
        if index == ACCOUNT_NONE_INDEX || index as usize > self.accounts.len() {
            return None;
        }
        if index == self.index && !inherited {
            return None;
        }
        self.index = index;
        Some(account_for_index(&self.accounts, index))
    }

    /// 某个账户配置在收起状态下的显示文字。
    pub(super) fn label_of(&self, account: &Option<String>) -> String {
        match account_index_for(&self.accounts, account) {
            ACCOUNT_NONE_INDEX => "未选择".to_string(),
            index => self
                .accounts
                .get((index - 1) as usize)
                .map(|(name, account)| account_label(name, account))
                .unwrap_or_else(|| "未选择".to_string()),
        }
    }
}
