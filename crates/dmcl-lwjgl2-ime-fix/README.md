# dmcl-lwjgl2-ime-fix

[lwjgl2-ime-fix](https://github.com/aout1145/lwjgl2-ime-fix) 的资源：上游统一的
`lwjgl2-ime-fix-installer-<版本>.jar`。这里没有 Minecraft 知识，也不解析或重写安装器内容；
安装时由 `dmcl-install` 读清单、下载所需库并运行它。

## 文件布局

```text
build.rs   按 release tag 取回 installer jar，写进 OUT_DIR
src/lib.rs 暴露嵌入的 installer jar 字节
```

## 设计意图

### 资源不放进仓库

上游 release 只发布统一的 installer jar。构建时按钉死的 release tag 下载它并整体嵌入
二进制，不拆出内部 jar / 辅助库，也不在启动器里复制安装器的生成逻辑。

产物缓存进 `OUT_DIR`：按 tag 标记，换 tag 会重新下载。离线构建把
`DMCL_LWJGL2_IME_FIX_DIR` 指向含该 installer jar 的目录（例如上游的 `out/`）。

### 版本

crate 的版本号独立于启动器，就是补丁版本（`VERSION`），release tag 是 `v` + 版本；
发版时保证两者一致，`dmcl-install` 用它判断要不要重新生成产物。
