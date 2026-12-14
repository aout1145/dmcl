# dmcl-mirror

通用镜像策略、base 分组与带重试的取数层。它**不认识任何具体平台**：有哪些官方 base、
哪些镜像覆盖它们，都由调用方在构造 `MirrorSet` 时用 `UrlGroup` 传入；镜像策略由调用方
在展开候选时给出。这个 crate 不下载游戏文件、不读配置、不缓存。

它是 workspace 最底层的叶子 crate，不依赖其他成员 crate。

## 模块布局

```text
mirror.rs   MirrorPolicy / UrlGroup / MirrorSet / base 匹配
fetch.rs    FetchOptions / Fetcher / RequestOptions（超时、重试、退避、限流、候选轮换）
source.rs   Source：MirrorSet + 策略 + Fetcher 的组合
```

## 设计意图

### 根表由调用方提供

`UrlGroup` 描述一组等价的下载根：官方 base 列表（第一个是规范地址，其余是等价域名）与
按优先级排列的镜像 base。`MirrorSet` 把这些组收在一起，构造一次后复用。`MirrorPolicy`
只决定官方源放在候选的最前、最后还是只留官方；镜像源之间的顺序就是 `UrlGroup.mirrors`
的顺序。策略的字符串表示与默认值属于应用配置，不在这个 crate 里。

- `candidates` 只按**官方** base 识别地址：运行时拿到的镜像站点路径（例如 bmclapi 独有的
  接口）不会因为落在镜像站点根下就被误判成官方地址；官方源的位置由策略决定，结果保序
  去重；
- 认不出任何 base 的地址原样保留（不可镜像）。

### 取数

`Fetcher` 接受按优先级排好的候选地址，用 `CandidateRotation` 记录每个源的重试冷却：

- 服务器给了明确的短等待（≤ `SHORT_RETRY_WAIT`，5 秒）就等完继续用同一个源——换源要
  重新建连，通常比等几秒更贵；
- 等待更长、或遇到 5xx / 网络错误，就立刻换下一个源，不空等；
- 换走的源在冷却结束前不会被提前重试；轮转回来时如果冷却还没结束，冷却不久就等够再试，
  冷却还很久就直接放弃——宁可报错，也不让界面无声卡住；
- 非 2xx 错误带上状态码与 URL，方便上层定位。

429 优先遵循 `Retry-After`，bmclapi 的 `retry-after-short` 作为兜底；其它错误按指数退避。

`RequestOptions` 给单次请求加额外请求头或 JSON body（有 body 时改用 POST），重试与退避对
两种方法一视同仁；`fetch_with` 返回 `Fetched`，同时带回响应头和正文，响应头里的总数一类的
信息不必再单独请求。

### Source

`Source` 把调用方构造好的 `MirrorSet`、策略与 `Fetcher` 绑在一起，提供 `candidates`、
`fetch`、`fetch_json` 和取数配置的 builder，保证同一组请求始终使用同一套根表与镜像顺序。
具体平台的取数入口（Minecraft 的版本清单、加载器列表等）由上层 crate 的扩展 trait 提供。

## 相关文档

- 总体结构与依赖关系：[ARCHITECTURE.md](../../ARCHITECTURE.md)
