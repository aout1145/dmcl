# 公共组件

`pages/settings/common` —— 首选项各分类与实例设置共用的小组件和展示逻辑，不持有配置。
整体设置页见 [../README.md](../README.md)，GTK4 约定见
[gtk4/README.md](../../../../README.md)。

## 文件布局

```text
account_display.rs  账户的 ID 与类型文案
choice_row.rs       展开式选择行的列表项（ChoiceRow）
drag_list.rs        通用拖动排序
java_cache.rs       Java 探测结果缓存
java_display.rs     Java 标题 / 供应商 / 架构的展示文案
java_list.rs        展开行里的 Java 选项列表
mod.rs              导出与收起展开行等公共工具
```

## 设计约定

- **展开式选择行**：列表项用 `ChoiceRow`，激活后自动收起所在的展开行；固定选项行直接写在
  各自分组组件的 `view!` 里，不再保留重复的通用行组件。
- **组件状态**：`ChoiceRow` 的 Model 只保存行文本、标题右侧小字、选中状态与头像图像，头像
  加载结果通过消息回填，不持有控件；标题与副标题按纯文本转义后再拼标题右侧小字的 Pango
  标记。
- **Java 选项列表**：`JavaChoices` 负责条目构造、下标映射与在途探测路径集合。
  `probe_missing` 只返回需要探测的绝对 Java 目录路径并记入在途集合，由页面通过后台命令执行
  探测后调用 `apply_probe` 写入缓存并刷新对应行；失败会移出在途集合以便重试。
- 账户展示文案（`account_display`）供首选项的账户行、默认账户选择器和设置页标题共用，
  保证同一个账户在各处的名字与类型文案一致。
