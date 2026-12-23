## 一、 检索中枢 (`search` [7])
> 检索策略门禁：
> 1. 排查未知逻辑可并发 `search.text`（字面量）+ `search.symbols`（`path` 窄化）；`search.winnow` 仅用于无 `query` 结构筛或高区分度专有词（多仓高频词易被他仓挤满归零且跨图耗时较高）。
> 2. `.vue` / `.tsx` / `.svelte` 模板事件与闭包通常不在全局导出符号中，必须首选 `search.text` 定位，禁先用 `symbols` 搜空。
> 3. 省略 `operation` 时服务端默认路由至 `"symbols"`，但仍须显式传 `operation`；多仓模式下 `winnow`/`ast` 的 `options.path_prefix` 必须带前导 `<repo>/` 前缀（否则 0 命中），而 `symbols`/`files` 的 `options.path` 严禁带 `<repo>/`。
> 4. **52 KB 控量与禁 0 红线**：首跳一律用常规档 `limit`（`text: 25~50`、`symbols/winnow/ast/completion: 15~35`、`files: 20~60`）；结果多优先加 `repo`/`path`/`path_prefix`/`kind` 窄化或用 `symbols`/`winnow` 的 `paginate: true` + `cursor` 翻页，**忽略返回中 `truncation_note` 对调大 `limit` 的诱导**。严禁传 `0`（含 `limit: 0`、`max_bytes: 0`、`max_tokens: 0`、`max_per_file: 0`）。
### 3. `search` — 精准检索与约束过滤（平铺门面，共 7 个操作）
完整基准调用模板（工具：`search`）：
  全文/正则检索：{"operation":"text","query":"handle_save_user","options":{"repo":"my-app","path":"frontend/src/views","regexp":false,"limit":35},"output":{"format":"json"}}
  约束链检索（多仓 `path_prefix` 须含 `<repo>/`）：{"operation":"winnow","query":"forward_handler","options":{"repo":"my-app","path_prefix":"my-app/src/api","min_fan_in":0,"limit":20},"output":{"format":"json","max_bytes":52000}}
  符号语义检索：{"operation":"symbols","query":"validateToken","options":{"repo":"my-app","path":"internal/auth","limit":25},"output":{"format":"json","max_bytes":52000}}
  AST 原生结构扫描：{"operation":"ast","query":"(function_declaration name: (identifier) @match)","options":{"repo":"my-app","language":"go","path_prefix":"my-app/internal/api","limit":25},"output":{"format":"json","max_bytes":52000}}
  AST 内置规则扫描：{"operation":"ast","options":{"repo":"my-app","language":"rust","detector":"<已知规则名>","limit":25},"output":{"format":"json","max_bytes":52000}}
  文件查找：{"operation":"files","query":"","options":{"repo":"my-app","glob":"**/*.rs","limit":40},"output":{"format":"json"}}
  知识资产检索：{"operation":"artifacts","query":"schema","options":{"kind":"schema","limit":15},"output":{"format":"json"}}
  图扩展候选补全：{"operation":"completion","query":"validateToken","options":{"edge_kinds":"calls,references","max_seed_expansion":8,"limit":20},"output":{"format":"json"}}
`operation` 位置可选参数（全部 7 个）：
  `"text"`：Trigram 加速的全文**大小写敏感**精确子串或 RE2 正则检索，返回命中行及其外层封闭符号 ID（`symbol_id`/`symbol_name`）。顶层 `query` 必填。活工作树待刷新源码直扫态下返回 `symbols_enriched: false`（无 `symbol_id`）且自动对配置文件脱敏。
  `"winnow"`：多轴约束链检索（结合 BM25 文本与结构条件：`kind`、`language`、`fan_in`/`fan_out`、`community`、`path_prefix`、`churn`、`is_test`、`test_role`；结果恒剔除 `file`/`import` 节点）。若未传顶层 `query`，则 `options` 必须至少含 1 个有效结构过滤条件（严禁只传 `min_fan_in: 0` 或仅传 `repo`/`project`/`ref`，否则必报空约束错误；`is_test: false` 属于有效约束）。
  `"symbols"`：支持驼峰分词、概念语义、11 信号重排与内联查询子句的符号/文档检索（门面硬锁 `assist: "off"`；省略 `operation` 默认路由至此）。顶层 `query` 必填；文件名不进符号索引，查文件名须用 `"files"`；大仓修复/重索引窗口若报 `projection: build past the deadline` 或 `repo_loading`，先改用 `search.text` / `search.files` 兜底（或稍后重试），勿误判未纳管。
  `"ast"`：Tree-sitter AST 结构模式匹配或内置安全/卫生检测器扫描（直读基图文件列表并从磁盘重新解析）。`query` 与 `options.detector` 严格互斥：原生模式须传顶层 `query` + `options.language`；内置规则须传明确规则名 `options.detector`（**严禁传 `"help"` 拉取全量英文规则目录**，勿传 `""` 且无 `query`）。
  `"files"`：按文件名子串或通配符枚举已索引源码文件清单（禁在逻辑排查时盲猜文件；按 `basename精确 > 前缀 > 子串 > 路径子串 > fuzzy` 排序，同分浅目录优先）。顶层 `query` 与 `options.glob` 至少必填其一，同传取 **AND**（`query` 禁 `*`/`?` 通配符，通配放 `options.glob`）。
  `"artifacts"`：检索 `.gortex.yaml::artifacts` 登记的非代码知识资产节点（Schema/API 文档/基础设施等，按 `Name`/`Path` 大小写不敏感子串匹配）。顶层 `query` 可选（省略列全部）。
  `"completion"`：从符号名子串种子执行 1 跳图扩展候选补全并重排。顶层 `query` 必填。
其他参数位置逐项说明：
  顶层 `query` 位置：
    `text`、`symbols`、`completion` 必填；`files`（与 `options.glob` 至少其一）；`winnow`（可选，传入时先拉取 `limit*10+50` 候选，省略则扫描全图节点）、`artifacts` 可选；`ast` 仅原生 AST 模式必填（`@match` 锚定、`#eq?`/`#match?` 谓词，与 `options.detector` 互斥）。
    `text` 大小写敏感（需忽略大小写时用 `regexp: true` + `(?i)...`）。
    `symbols` 内联子句规则：仅按空白识别并剥离 **7 类**字段 `kind:`、`flavor:`、`lang:`/`language:`（别名 `ts`/`js`/`py`/`rb`/`rs`/`kt`/`yml`）、`path:`（同时进入模糊子串与仓内锚定前缀，须写仓内相对前缀如 `path:internal/auth`）、`repo:`（支持 `repo:*`）、`project:`、`name:`（符号名大小写不敏感子串后过滤）；其余带冒号 token（如 `pkg::Type`/URL）原样保留在自由文本中；显式 `options.kind`/`flavor`/`repo`/`project` 覆盖内联同名子句，`options.path` 与内联 `path:`/`scope` 路径取并集；勿写 `"A OR B"`（触发 `keyword_soup`）；过滤归零会自动放宽（`filters_relaxed: true`）、拆复合名（`decomposed: true`）或附非符号 `content_matches`。
  `options` 位置（通用域选择器权限——核心防闪断）：
    `"repo"`（仓前缀；支持 `"*"` 放宽至会话允许全仓，也兼容传仓路径自动归一化）：`text`、`symbols`、`files`、`winnow`、`ast` 允许；`artifacts`、`completion` 严禁传入。
    `"project"`（工程名）：`text`、`symbols`、`files`、`winnow`、`ast` 允许；`artifacts`、`completion` 严禁传入。
    `"ref"`（引用标签）：仅 `symbols`、`winnow`、`ast` 允许；`text`、`files`、`artifacts`、`completion` 严禁传入。
    `"workspace"`（工作区 slug）与 `"scope"`（Saved-Scope slug）：仅 `text`、`symbols`、`files` 允许；`winnow`、`ast`、`artifacts`、`completion` 全部严禁传入！（不存在的 `scope` 直接报错；显式传 `repo`/`project`/`ref` 时 `scope` 仓列表被忽略，但其路径仍并入 `pathFilter`）。
  `options` 位置（子路径过滤差异与专属字段）：
    `"path"`（仅 `text`、`symbols`、`files` 支持，逗号分隔，锚定 `/` 目录边界）：`symbols`/`files` 剥离 `<repo>/`，严禁带 `<repo>/` 前缀；`text` 兼容仓内相对与 `<repo>/子路径`（仍建议写仓内相对 + `options.repo`）。
    `"path_prefix"`（仅 `winnow`、`ast` 支持，原始前缀匹配、**不剥离 `<repo>/` 且不按 `/` 边界锚定**）：**多仓模式下必须带前导 `<repo>/` 前缀**（如 `"my-app/src/api"`，不带返回 0 结果；仅单仓独立模式不带）；`winnow` 支持逗号分隔多前缀（不归一 `\`/`./`），`ast` 仅支持**单个前缀**（不拆逗号）。
    `text` 专属：`regexp`（布尔，默认 `false`；`true` 须合法 RE2 正则）、`limit`（整数，默认 `100`，常规 `25~50`，52 KB 上限 `<=150`；服务端硬上限 `1000` 可经 `GORTEX_SEARCH_TEXT_MAX_LIMIT` 覆盖，严禁日常使用或传 `0`；触上限带 `_truncated_by_limit: true`/`count_is_exact: false`）。
    `winnow` 专属：`kind`（逗号串，严格按合法节点类型校验，**无 `class`→`flavor` 自动转换**）、`language`（单语种完整名，**不做 `ts`/`py`/`rs` 短别名转换**）、`community`（社区 ID 或 Label）、`min_fan_in`（入边 `calls+references`，默认 `0`）、`min_fan_out`（出边 `calls`，默认 `0`）、`min_churn`（**当前会话**修改次数下限，非 Git 历史，默认 `0`）、`is_test`（三态布尔）、`test_role`（逗号串：`"test,benchmark,fuzz,example"`）、`limit`（默认 `20`，常规 `15~30`，52 KB 上限 `<=80`，注意传入 `query` 时先全仓拉取前 `limit*10+50` 候选再按 `repo`/`path_prefix` 过滤并计算扇入/社区，多仓通用高频词易归零且较慢，高频词请改走 `text`/`symbols`，严禁传 `0`）、`paginate`（布尔）、`cursor`（无状态整数偏移，按 `offset+limit` 推进，若单页被 `max_bytes` 裁短则翻页会跳过被裁行）。
    `symbols` 专属：`kind`（逗号串，标准+覆盖类型；误传 `class`/`struct`/`enum`/`component` 自动转 `flavor`）、`flavor`（逗号分隔多值，可选值：`class`、`struct`、`enum`、`interface`、`trait`、`protocol`、`object`、`record`、`type_alias`、`newtype`、`anonymous_class`、`component`、`message`、`service`、`table`、`view`、`module`、`signature`、`type_def`、`instance`、`hook`、`play`、`typedef`，与 `kind` 取 AND）、`corpus`（单选，可选值：`"code"` 默认、`"docs"`/`"doc"`/`"prose"` 含 Markdown+content、`"content"`、`"all"`/`"both"`；非法值报错）、`query_class`（单选，可选值：`"auto"`、`"symbol"`、`"concept"`、`"path"`、`"signature"`、`"keyword_soup"`；非法值报错；标识符类自动禁扩展与向量）、`expand`（单选，可选值：`"both"`、`"equivalence"`（别名 `"equiv"`）、`"llm"`、`"off"`（别名 `"none"`）；因门面硬锁 `assist:"off"`，`"llm"` 等价 `"off"`、`"both"` 等价 `"equivalence"`）、`vocab_anchored`（布尔；**门面下因 `assist:"off"` 恒无效**）、`max_per_file`（默认 `3`，超限降权不丢弃，常规 `2~5`，**严禁传 `0` 禁用**）、`limit`（默认 `20`，常规 `15~35`，52 KB 上限 `<=100`，超出改用 `paginate`/`cursor` 翻页，严禁传 `0`）、`paginate`/`cursor`（JSON 模式 `v:2` 有状态分页，**只要有剩余或触发 `max_bytes` 裁剪即自动返回 `next_cursor`** 并从实裁位置续传，带 TTL 与图谱版本校验，预算连 1 行都装不下时报错）、`debug`（布尔，输出 11 信号 `rerank` 明细）。（服务端固定 `assist: "off"`，勿传）。
    `ast` 专属：`language`（单选，可选值：`"go"`、`"python"`、`"javascript"`、`"typescript"`、`"ruby"`、`"java"`、`"kotlin"`、`"scala"`、`"rust"`、`"elixir"`、`"php"`、`"c"`、`"cpp"`、`"csharp"`、`"bash"`；原生 AST 必填，**`detector` 模式下传入同样会预过滤语种**；注意 `.tsx` 文件节点语言为 `"typescript"`，勿传 `"tsx"`）、`detector`（明确内置规则名，**严禁传 `"help"`**；内置规则含 `error-not-wrapped`、`sql-string-concat`、`weak-crypto`、`panic-in-library`、`goroutine-without-recover`、`http-client-no-timeout`、`hardcoded-secret`、`empty-catch`、`java-string-equality`、`python-mutable-default-arg`、`unsafe-rust-unwrap`、`unsafe-rust-panic-macro`、`unsafe-rust-assert-macro`、`unsafe-rust-block`、`unsafe-python-assert`、`unsafe-js-throw`，及 `hygiene-js-console-log`/`hygiene-js-debugger`/`hygiene-py-print`/`hygiene-go-fmt-println` 等；常规结构匹配优先用原生 `query` + `language`）、`exclude_tests`（布尔；默认 `detector` 为 `true`、原生模式为 `false`；部分内置检测器强制排除测试文件，传 `false` 亦无法覆盖）、`min_fan_in_of_enclosing_func`（整数，按封闭函数总入边数过滤，**文件级无封闭符号命中会保留**；若启用该过滤后存在无法判定外层归属的命中，响应会带 `attribution_withheld` 且 `complete: false`）、`limit`（默认 `50`，常规 `15~35`，52 KB 上限 `<=80`，严禁传 `0`）。
    `files` 专属：`glob`（仓内相对通配，`*` 限段内、`**` 跨 0+ 段、`dir/*` 整子树、纯名匹配 basename；**硬上限 `<=1024` 字节且 `<=64` 段**，超限报错）、`fuzzy`（布尔，默认 `false`）、`limit`（默认 `50`，常规 `20~60`，52 KB 上限 `<=350`，**服务端硬上限 `500`**，超 350 易超 52 KB，严禁传 `0`）。
    `artifacts` 专属：`kind`（单选，可选值：`"schema"`、`"api"`、`"infra"`、`"doc"`，非逗号串）、`limit`（默认 `50`，最小 `1`，常规 `10~25`，52 KB 上限 `<=130`，严禁传 `0`）。
    `completion` 专属：`edge_kinds`（默认 `""`/`"default"` 等价 `"calls,references"`，或 `"all"`，或逗号串）、`max_seed_expansion`（默认 `8`，常规 `4~10`，最小 `1`）、`limit`（默认 `25`，最小 `1`，常规 `15~25`，52 KB 上限 `<=100`，内部按 `limit*4` 预留扩展池，严禁传 `0`）、`seed_limit`（默认 `5`；**源码死参，当前实现解析后丢弃无效果**）。
  `output` 位置：
    `"format"`：全 7 个操作均声明且传 `"json"`（底层另支持 `toon`，除 `artifacts` 外支持 `gcx`）。
    `"max_bytes"`（服务端省略默认 `40000` 字节，**严禁传 `0` 关闭上限**）：Schema 仅在 `symbols`/`ast`/`winnow` 声明，按 52 KB 上限统一显式传 `52000`；`text`/`files`/`artifacts`/`completion` 在静态 Schema 中未声明（按模板省略并控好上表 `limit` 守住 52 KB；运行时若传入仍按预算裁剪，若传亦须传 `52000`，禁传 `0`）。
    `"fields"`（逗号分隔保留字段名）：Schema 仅声明于 `winnow`/`symbols`，运行时全 7 项均生效。
    `"max_tokens"`（按 `3.5` 字节/Token 与 `max_bytes` 取更严者，按需传 `<=14800`，**严禁传 `0` 退出**）：静态 Schema 未声明，运行时全局生效。
    `"compact"`：仅 `symbols`/`winnow` 声明，全门面严禁传 `true`。
