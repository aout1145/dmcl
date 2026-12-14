# dmcl-lwjgl2-ime-fix

[lwjgl2-ime-fix](https://github.com/aout1145/lwjgl2-ime-fix) 的补丁资源：把上游的
`manifest.json` 类型化，并嵌入改写好的类补丁 jar。这里没有 Minecraft 知识，也不认识安装
流程；按 LWJGL 版本挑补丁、把类写回官方 jar 由 `dmcl-install` 负责。

## 文件布局

```text
src/manifest.rs   manifest.json 的类型化模型
build.rs          按 release tag 取回 manifest 与类补丁，校验后写进 OUT_DIR
```

## 设计意图

### 资源不放进仓库

构建时按钉死的 release tag 从 GitHub 取回 `manifest.json`，再按其中没有 `platform` 字段的
条目（类补丁）取回 jar，用条目里的 `sha1` / `size` 校验后嵌入二进制。manifest 里的 Linux
natives jar 不嵌入：启动器会用官方文件现场生成补丁后的 natives。

产物缓存进 `OUT_DIR`：manifest 与 jar 命中校验值时不再联网；manifest 用 tag 标记，换 tag
会重新取。离线构建把 `DMCL_LWJGL2_IME_FIX_DIR` 指向含 `manifest.json` 与同名 jar 的目录
（例如上游的 `out/`）。

### manifest 是单一事实来源

`target` / `artifact` / `size` / `sha1` / `classes` 都建模成 `manifest::Entry`；`patches()`
把嵌入的字节和对应条目配起来，manifest 里有类补丁没被嵌入（或反过来）会在测试里暴露。
crate 的版本号独立于启动器，就是补丁版本（`VERSION`），release tag 是 `v` + 版本；发版时
保证两者一致，`dmcl-install` 用它判断要不要重新生成产物。
