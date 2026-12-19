# 公共组件

`pages/settings/common` —— 首选项各分类与实例设置共用的小组件和展示逻辑，不持有配置。
整体设置页见 [../README.md](../README.md)，GTK4 约定见
[gtk4/README.md](../../../README.md)。

## 文件布局

```text
account_display.rs  账户的 ID 与类型文案
choice_row.rs       展开式选择行的列表项（ChoiceRow）
fixed_row.rs        展开式选择行的固定项（FixedRow）
drag_list.rs        通用拖动排序
java_cache.rs       Java 探测结果缓存
java_display.rs     Java 标题 / 供应商 / 架构的展示文案
java_list.rs        展开行里的 Java 选项列表
mod.rs              导出与收起展开行等公共工具
```

## 设计约定

- **展开式选择行**：列表项用 `ChoiceRow`，固定项用 `FixedRow`；两者激活后都自动收起所在的
  展开行。需要保留输入框的行显式 `keep_open`，分组里不再手写 `set_expanded(false)`。
- 账户展示文案（`account_display`）供首选项的账户行、默认账户选择器和设置页标题共用，
  保证同一个账户在各处的名字与类型文案一致。
