# dmcl-mirror

通用镜像策略、base 分组与带重试的取数层。它**不认识任何具体平台**：有哪些官方 base、
哪些镜像覆盖它们，都由调用方在构造 `MirrorSet` 时用 `UrlGroup` 传入；镜像策略由调用方
在展开候选时给出。它不下载游戏文件、不读配置；`Source` 自带进程级 HTTP 响应缓存。

它是 workspace 底层的叶子业务 crate，不依赖其他成员 crate。

## 模块布局

```text
mirror.rs   MirrorPolicy / UrlGroup / MirrorSet / base 匹配
fetch.rs    FetchOptions / Fetcher / RequestOptions（方法、请求头、超时、重试、退避、限流、候选轮换）
cache.rs    进程级 HTTP 响应缓存：Cache-Control 策略、条件重验证、LRU、字节预算、并发合并与启停
source.rs   Source：MirrorSet + 策略 + Fetcher 的组合，以及缓存键与取数入口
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

`RequestOptions` 指定请求方法（默认 GET、`head()` 为 HEAD、`post_json` 为 POST）、额外请求头
与请求体；`without_cache()` 让单次请求完全绕过响应缓存。`fetch_with` 返回 `Fetched`（状态码、
响应头和正文），请求自带条件验证头时服务器的 `304 Not Modified` 作为成功响应返回，供缓存层
合并旧响应。重试与退避对各方法一视同仁；响应头里总数一类的信息不必再单独请求。

### Source

`Source` 把调用方构造好的 `MirrorSet`、策略与 `Fetcher` 绑在一起，提供 `candidates`、
`fetch` / `fetch_shared`、`fetch_json` / `fetch_json_with`、`remember_json` 和取数配置的
builder，保证同一组请求始终使用同一套根表与镜像顺序。具体平台的取数入口（Minecraft 的
版本清单、加载器列表等）由上层 crate 的扩展 trait 提供。

`Source` 的 GET / HEAD 取数默认使用本 crate 私有的进程级 HTTP 响应缓存，请求键按方法、URL、
请求头、User-Agent 与当前源的候选地址区分（长度前缀字节编码）。响应是否可存与新鲜度交由
`http-cache-semantics` 按单用户客户端缓存（`shared = false`）判定，遵守 `Cache-Control`、
`Expires`、`Age`、`Vary` 与验证头：服务端有新鲜度时优先采用，但单条新鲜度不超过本地 5 分钟
硬上限；响应没有 `Cache-Control` 与 `Expires` 时按本地 5 分钟缺省缓存（`Vary: *`、
`Pragma: no-cache` 等除外）。过期且带 `ETag` / `Last-Modified` 时生成条件请求，收到 `304`
后合并响应头并复用旧正文；完整响应替换条目，不可缓存响应清除旧条目。缓存限制 512 条与
16 MiB 总字节预算并按 LRU 淘汰；同键并发加载只发一次请求，等待者共享成功响应或失败结果，
只有成功响应写入缓存。POST 等其他方法
始终直接取网络，不读也不写回缓存。`RequestOptions::without_cache()` 让单次 GET / HEAD 请求
绕过缓存，既不读取、写回，也不更新已有条目。`remember_json` 仅对 GET 把已解析出的详情 JSON
写回同一缓存键，作为本地 5 分钟有效的合成条目，不携带服务端响应头；`set_http_cache_enabled`
独立启停这层 HTTP 缓存，切换时清空已有条目并递增代际，关闭前发出的请求完成后不会写回新
缓存。具体平台请求可以由调用方沿用 `Source` 的缓存，下载文件流与账户鉴权不经过这层缓存。

## 相关文档

- 总体结构与依赖关系：[ARCHITECTURE.md](../../ARCHITECTURE.md)
