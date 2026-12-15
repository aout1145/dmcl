# dmcl-lwjgl2-ime-fix

[lwjgl2-ime-fix](https://github.com/aout1145/lwjgl2-ime-fix) 的补丁资源：把上游的
`manifest.json` 类型化，并嵌入改写好的类补丁 jar 与 Windows 辅助 DLL。这里没有 Minecraft
知识，也不认识安装流程；按 LWJGL 版本挑补丁、把类与 DLL 写回官方 jar 由 `dmcl-install`
负责。

## 文件布局

```text
src/manifest.rs   manifest.json（schema 1）的类型化模型
build.rs          按 release tag 取回 manifest、类补丁与辅助 DLL，校验后写进 OUT_DIR
```

## 设计意图

### 资源不放进仓库

构建时按钉死的 release tag 从 GitHub 取回 `manifest.json`，再按 `downloads.class_patches`
取回类补丁 jar、按 `downloads.windows_helpers` 取回两个辅助 DLL，用条目里的 `sha1` / `size`
校验后嵌入二进制。`generated` 里的完整替换文件不嵌入：启动器会用官方文件现场生成补丁后的
类 jar 与 natives jar。

产物缓存进 `OUT_DIR`：manifest 与组件命中校验值时不再联网；manifest 用 tag 标记，换 tag
会重新取。离线构建把 `DMCL_LWJGL2_IME_FIX_DIR` 指向含 `manifest.json` 与同名文件的目录
（例如上游的 `out/`）。

### manifest 是单一事实来源

`schema`、`downloads.class_patches`、`downloads.windows_helpers` 与 `generated` 都建模成
`manifest` 模块里的类型；`patches()` / `helpers()` 把嵌入的字节和对应条目配起来，manifest
里有组件没被嵌入（或反过来）会在测试里暴露。crate 的版本号独立于启动器，就是补丁版本
（`VERSION`），release tag 是 `v` + 版本；发版时保证两者一致，`dmcl-install` 用它判断要不要
重新生成产物。
