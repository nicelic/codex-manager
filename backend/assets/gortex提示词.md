第一部分：容器结构、选择器与全局输出约定
1. 工具调用与四类门面容器
直接调用对应 Gortex MCP 门面工具（入参即外层 JSON 对象，勿套伪函数壳；Gortex `facade-v1` 全量 21 个门面中，本契约收录 14 个本地开发门面，其余 7 个未收录：`explore`、`pr`、`publish_review`、`overlay`、`recall`、`remember`、`review`）。
3. 全局 JSON、无折叠、预算硬锁与缓冲环边界
- 显式动词头：外层必传 `operation`（`analyze` 必传 `kind`，`capabilities`/`ask` 除外）；服务端 `normalizeFacadeOperation` 会将 `-` 转为 `_` 并转小写，仍须按规范精确书写下划线原名。
- 强制 `"json"` 与禁传例外：Schema 声明 `format` 的查询/分析统一传 `"format": "json"`（禁 `"toon"`/`"gcx"`/`"markdown"`；仅 `edit.docs`/`wiki`/`skill`/`export_graph` 按需选格式）；`read.file`、`ask` 及未声明 `format` 的操作按严格 Schema 规范不传 `format`。注：运行时 `arg_schema_guard.go` 的 `toolArgShapingKeys` 全局放行 `{format, fields, max_bytes, max_tokens, cursor}`，所有经 `respondJSONOrTOON` 的接口在运行时均可识别这些键，但日常仍以各节标注的严格 Schema 为准。
- 绝对无折叠：`read.file`/`read.source`/`read.editing_context` 必须显式传 `"compress_bodies": false`；全库禁用 `compact: true`、`summary_only: true` 及改码前 `fidelity_globs`（如 `:omit`）/`max_lines` 截略；`read.symbols` 保持 `include_source: true`。
- 分片、预算与标量底线：`read.file` 严禁盲读整文件，必传 `options: {"offset": 1基行号, "limit": 50~80}`（硬上限 `<=150`，高密度中文/长行收紧至 `35~60`）+ `output: {"max_bytes": 8400}`。`respbudget.go` **只裁剪顶层数组字段，绝不截断 `read.file` 的 `content` 或 `read.source` 的 `source` 标量正文**（控体积须靠 `limit` 或 `options.max_chars`，超大单函数改用 `read.file` 分片）。服务端省略 `max_bytes`/`max_tokens` 时默认上限 `40000` 字节（非无上限，传 `0` 才退出该轴；`max_tokens` 按 `3.5` 字节/Token 与 `max_bytes` 取更严者）；日常支持 `max_bytes` 的查询统一按 `8400`（`search.winnow` 按 `8250`）防溢出。
---
第二部分：【L0 全局执行铁律】
铁律 1：外部只读豁免、Gortex 闭环与原生跳出边界
1. 代码仓库外部系统目录的规范文档仅限宿主原生只读工具分片读取，严禁调 Gortex 读外部路径。
2. 纳管工程内所有源码、测试代码（含 `#[cfg(test)]` 与独立测试文件）、配置与维护脚本的探测、阅读、新建、修改与审查 100% 走 Gortex 闭环。

铁律 2：多仓路径前缀规则与禁乱传仓选键
定位具体文件/符号必须保留 <repo>/：多仓及 unbound_global 模式下，传 target.file、target.symbol、source.file、changes 等具体路径或符号 ID 时，原样照抄 workspace/search 返回值（如 "my-app/src/main.rs"、"my-app/src/main.rs::main"），不要私自删掉前导 <repo>/。
按目录前缀过滤时严格看参数名（仅单仓独立模式全都不带 <repo>/）：
用 options.path（search.text / symbols / files，以及 symbols 内联 path:、files 的 glob）：写仓内相对路径，不带 <repo>/（如 "src/api"），限仓另传 options.repo。
用 options.path_prefix（以及 analyze(untested) 的 file_prefix、analyze(cycles) 的 scope、trace.graph 的 path=）：多仓下必须带 <repo>/（如 "my-app/src/api"），漏写会静默返回 0 条结果。
禁止顺手乱传仓选键：不要凭直觉给工具额外塞 repo、project、workspace、scope、root、cwd、dir 等仓/目录选择键（未声明消费的接口传入即报 invalid_argument）；只传第三部分对应操作明确允许的键。

铁律 3：开局探测、跨仓与准入止损
未知环境先一跳 `workspace.repos`（同会话工作区未变直接复用；仅遇 `unbound_global`、归属需对齐或 `state != "ready"` 时按需补调 `active_project`/`index`）。若目标属于被索引排除的构建产物/依赖缓存（`target/`、`dist/`、`.cargo/`、`node_modules/`），直接说明未纳管，严禁死循环重试。
跨仓只读免切项目（用 `workspace.project` 或带 `<repo>/` 前缀的 `read`）；对外部仓执行依赖主工程上下文的重构、测试图分析或批量改动前，先 `workspace_admin.set_active_project`（单仓并发查询可按允许传 `options.repo`）。

铁律 4：稳态编辑路由、键名隔离与快速熔断
未读原文禁盲改 · 已读未变禁重读：修改前上下文必须有未折叠的逐字符原文（读 .env/.yaml/.yml/.toml/.ini/.cfg/.conf/.properties 及 Dockerfile/Makefile/.gitignore/.dockerignore 时须带 allow_secrets: true）；仅未直读、曾读到脱敏占位符或文件漂移失配时才补读。注：UTF-16 编码源码可由 read.file/read.source 自动解码读取，但所有 Gortex 写盘/重构操作（edit.* 改写已有文件及 refactor.rename/delete）均拒绝直接改写磁盘上的 UTF-16 文件。
路由优先级与键名隔离：
单点 / 跨 2~6 个不同文件独立修改：首选 edit.file / edit.symbol（顶层用 match + replacement + target，base_sha 放 options，禁写 old_string/old_source；跨不同文件可并发，同文件严禁并发）。其中 edit.file 带语法门禁 checkParseGate 并独享 guard.expected_occurrences，edit.symbol 无语法门禁。
原子事务 / 同文件 >=2 处叠加 / 含 move_file/delete_file：用 edit.batch（changes[] 内须显式写 op 并用 old_string/new_string 或 old_source/new_source；省略 op 仅按字段自动推断 edit_file/edit_symbol，move_file/delete_file 省略必报错）。防超时策略：单批控量 2~6 项、上限 8 项且 <4 KB、严禁并发批改、禁 changes:[null] 与 "output":null（省略 output 或传 {"compact":false}）、禁写 match/replacement/target；批改内部无 checkParseGate，源码改后必补 change.diagnostics（无 LSP 时原生构建兜底）。
专用通道：新建/整文件覆写用 edit.write（带 checkParseGate）；跨引用重命名用 refactor.rename（带 checkParseGate）；安全删除用 refactor.delete（dry_run 默认 true，实删必传 "dry_run": false）。
扩窗与两级熔断：match 取 3~8 行唯一原文，报多处匹配（如 matches N locations / appears multiple times）时立即扩窗至 8~12 行（含函数头或唯一邻接行）。同一子任务内所有 edit.batch 失败均计入连续失败次数（仅 tool_blocked_by_mode/tool_out_of_phase 不计，成功清零）：第 1 次失败禁原样重放（参数错查 capabilities，未匹配先重读对齐）；第 2 次连续失败时若批规模 >=4 则拆为 2~3 项（若原本已 2~3 项或连续 changes:[null]/invalid_argument 则直切 edit.file/symbol）；第 3 次连续失败永久终止本子任务 edit.batch，全改 edit.file/symbol 收口。
模式锁与超时退避：
遇 tool_blocked_by_mode 且允许改码时，先调 session（Arguments={"operation":"planning_mode","arguments":{"mode":"editing"}}）解锁；若遇 tool_out_of_phase（工作流阶段锁），则调 session（Arguments={"operation":"workflow","arguments":{"action":"advance"}} 或 "stop"）。
流式超时不确定是否落盘时：若发起 edit.batch 时预先自传了 options.transaction_id，调 edit（Arguments={"operation":"batch","options":{"transaction_id":"<自传ID>","status_only":true}}）（省略 changes）查状态；未传 ID 或单发编辑超时，调 change（Arguments={"operation":"receipt","source":{"path":"<repo>/..."}}）+ change.detect 核实后，仅对未落盘片段重读并修正或降级。

铁律 5：防溢出隔离与 `capabilities` 首错停猜
触发 `output.txt` 截断或缓冲句柄时，你可以使用宿主原生工具读取 `output.txt`，但是后面必须要更加的注意改第一部分第三点的分片规则，必须更加的注意限制大小，不能因为能够使用原生工具就放肆不加限制。
严禁原生读取本地 `mcp/gortex/*.json`；已知接口直接调用不空转 `capabilities`；一旦返回任何参数校验错误，立即停猜并调用一次 `capabilities(domain, operation, detail:"schema")` 对照纠偏（同 `domain+operation` 本会话禁重复再查）。
---
 第三部分：14 个本地开发门面命令与逐位置参数拆解（L1 ~ L3 源码全量核验）
---
零、 工作区与多项目协同中枢 (`workspace` [9] / `workspace_admin` [14])
1. `workspace` — 工作区只读与导航（冷门面，共 9 个操作）
> 容器提醒：冷封装门面，全部业务参数（及 `format`/`max_bytes`）放内层 `arguments`；省略 `operation` 服务端默认路由至 `"info"`（非 `"repos"`），务必显式传 `operation`；严禁传 `repo`/`workspace`/`root`/`cwd` 等仓选键（`list_repos`/`workspace_info` 传 `repo` 直接拒绝）。
完整基准调用模板：
  查仓库清单：`workspace`（`Arguments={"operation":"repos","arguments":{"format":"json","max_bytes":8400}}`）
  查工作区身份：`workspace`（`Arguments={"operation":"info","arguments":{"format":"json","max_bytes":8400}}`）
  查当前主工程：`workspace`（`Arguments={"operation":"active_project","arguments":{"format":"json","max_bytes":8400}}`）
  查索引健康：`workspace`（`Arguments={"operation":"index","arguments":{"format":"json","max_bytes":8400}}`）
  查图谱统计：`workspace`（`Arguments={"operation":"graph","arguments":{"format":"json","max_bytes":8400}}`）
  跨项目查符号：`workspace`（`Arguments={"operation":"project","arguments":{"project":"my-app","query":"MyService","limit":20}}`）
  查工作树检查点：`workspace`（`Arguments={"operation":"checkouts","arguments":{"family":"my-app","format":"json","max_bytes":8400}}`）
  查已保存作用域：`workspace`（`Arguments={"operation":"scopes","arguments":{}}`）
  查远程代理状态：`workspace`（`Arguments={"operation":"proxy","arguments":{}}`）
`operation` 位置可选参数（全部 9 个）：
  `"repos"`：列出当前工作区所有已纳管项目/仓库、绑定模式（如 `unbound_global`）、本地路径映射 `members[].path` 与就绪状态 `members[].state`（开局全局探测首选）。
  `"info"`：返回工作区完整身份信息（绑定模式、根目录、`.gortex.yaml` 标记内容、自动发现成员及未知标记键；省略 `operation` 时默认路由至此）。
  `"active_project"`：返回当前会话的主工程名称（`active_project`）及其包含的成员仓库列表。
  `"index"`：检查索引健康状况（解析失败文件数、陈旧文件数、语言覆盖与健康评分）。
  `"graph"`：返回图谱节点与边数量按类型和语言的统计汇总（`per_repo_counts` 为未校验估算值；`gcx` 格式回退 `toon`）。
  `"project"`：跨项目轻量只读符号查询（免切主工程，直接检索指定外部工程或已纳管仓中的符号；不改变当前 `active_project`）。
  `"checkouts"`：列出当前会话可见的工作树家族（`family`）、`checkout_id` 与隔离路径状态（仅读目录缓存，不扫描磁盘）。
  `"scopes"`：列出所有通过 `workspace_admin.save_scope` 保存的多仓/子路径复用作用域。
  `"proxy"`：查询远程 Gortex 代理（federation/proxy）花名册及其全局与会话生效状态。
其他参数位置逐项说明：
  内层 `arguments` 位置参数逐项说明：
    `"format"`（字符串，强制 `"json"`）：Schema 声明于 `repos`、`info`、`active_project`、`index`、`graph`、`checkouts`；`project`、`scopes`、`proxy` Schema 未声明，按严格 Schema 不传。
    `"max_bytes"`（整数，推荐 `8400`）：Schema 声明于 `repos`、`info`、`active_project`、`index`、`graph`、`checkouts`；`project`、`scopes`、`proxy` Schema 未声明。
    `"compact"`（布尔）：仅 `index` 声明此字段；按强制无折叠原则严禁传 `true`（省略或 `false`）。
    `project` 专属：必填 `project`（目标工程名、每仓 project 标签或已纳管仓前缀，非文件路径）、必填 `query`（符号关键词）、可选 `limit`（默认 `20`）。
    `checkouts` 专属：可选 `family`（按 family ID、graph ID、仓前缀或路径过滤）、`fields`（逗号分隔保留字段如 `"family_id,primary_graph_id,checkouts"`）、`max_tokens`（Token 预算上限）。
    `scopes` / `proxy`：无业务入参，传 `{}`。
  顶层严格禁传项：全 9 项严禁传顶层 `output` 与 `repo`/`workspace`/`root`/`cwd` 等仓选键。
---
### 2. `workspace_admin` — 工作区管理与持久化富化（冷门面 + 4 项混合顶层 `output`，共 14 个操作）
> 门禁与容器提醒：
> 1. 项目已确保 `track` 就绪时，日常代码分析无需调用本门面（查 Git 历史/归属直接走原生 `git` 命令）；无默认 `operation`，省略必报错。
> 2. **两类容器形制**：普通 10 项全放内层 `arguments`（严禁传顶层 `output` 与 `repo`/`root`/`cwd`）；**4 项混合分析富化**（`blame`、`coverage`、`sql_rebuild`、`temporal_verify`，对应 `analyze` 禁用的 4 个写状态 `kind`）的内层 `arguments` 允许 `{repo, project, scope, workspace}`（`coverage` 必填 `profile`），而 `format`/`max_bytes`/`compact` 必须放**外层顶层 `output`**！
完整基准调用模板：
  切换主工程：`workspace_admin`（`Arguments={"operation":"set_active_project","arguments":{"project":"my-app"}}`）
  增量重索引：`workspace_admin`（`Arguments={"operation":"reindex","arguments":{"path":"my-app","paths":["src/auth"],"format":"json"}}`）
  追踪新仓库：`workspace_admin`（`Arguments={"operation":"track","arguments":{"path":"E:/repos/my-app","name":"my-app"}}`）
  移除仓库（需确认删行）：`workspace_admin`（`Arguments={"operation":"untrack","arguments":{"path":"my-app","confirm":false}}`）
  保存复用作用域：`workspace_admin`（`Arguments={"operation":"save_scope","arguments":{"name":"auth-svc","repos":"my-app","paths":"internal/auth"}}`）
  预计算 Git 变更频率/发布时间线：`workspace_admin`（`Arguments={"operation":"enrich_churn","arguments":{"path":"my-app","format":"json"}}`）
  混合特例（外层顶层 `output`）：`workspace_admin`（`Arguments={"operation":"coverage","arguments":{"repo":"my-app","profile":"cover.out"},"output":{"format":"json","max_bytes":8400}}`）
`operation` 位置可选参数（全部 14 个）：
  普通管理类（10 个，无顶层 `output`）：
    `"set_active_project"`：切换并持久化当前活跃主工程（重新限定后续默认工程范围）。
    `"reindex"`：按 mtime/Merkle 增量重索引变更文件并剔除已删文件（支持 `paths` 局部重索引，开销远低于 `index`）。
    `"index"`：全量重建指定已追踪仓库的图谱索引（多仓下须先已 `track`）。
---
## 一、 检索中枢 (`search` [7])
> 检索策略门禁：
> 1. 排查未知逻辑可并发 `search.text`（字面量）+ `search.winnow`（`min_fan_in: 2`）。
> 2. `.vue` / `.tsx` / `.svelte` 模板事件与闭包通常不在全局导出符号中，必须首选 `search.text` 定位，禁先用 `symbols` 搜空。
> 3. 省略 `operation` 时服务端默认路由至 `"symbols"`，但仍须显式传 `operation`；多仓模式下 `winnow`/`ast` 的 `options.path_prefix` 必须带前导 `<repo>/` 前缀（否则 0 命中），而 `symbols`/`files` 的 `options.path` 严禁带 `<repo>/`。
### 3. `search` — 精准检索与约束过滤（平铺门面，共 7 个操作）
完整基准调用模板：
  全文/正则检索：`search`（`Arguments={"operation":"text","query":"handle_save_user","options":{"repo":"my-app","path":"frontend/src/views","regexp":false,"limit":50},"output":{"format":"json"}}`）
  约束链检索（多仓 `path_prefix` 须含 `<repo>/`）：`search`（`Arguments={"operation":"winnow","query":"forward_handler","options":{"repo":"my-app","path_prefix":"my-app/src/api","min_fan_in":0,"limit":30},"output":{"format":"json","max_bytes":8250}}`）
  符号语义检索：`search`（`Arguments={"operation":"symbols","query":"validateToken","options":{"repo":"my-app","path":"internal/auth","limit":35},"output":{"format":"json","max_bytes":8400}}`）
  AST 原生结构扫描：`search`（`Arguments={"operation":"ast","query":"(function_declaration name: (identifier) @match)","options":{"repo":"my-app","language":"go","path_prefix":"my-app/internal/api","limit":30},"output":{"format":"json","max_bytes":8400}}`）
  AST 内置规则目录/扫描：`search`（`Arguments={"operation":"ast","options":{"repo":"my-app","detector":"help"},"output":{"format":"json","max_bytes":8400}}`）
  文件查找：`search`（`Arguments={"operation":"files","query":"","options":{"repo":"my-app","glob":"**/*.rs","limit":100},"output":{"format":"json"}}`）
  知识资产检索：`search`（`Arguments={"operation":"artifacts","query":"schema","options":{"kind":"schema","limit":20},"output":{"format":"json"}}`）
  图扩展候选补全：`search`（`Arguments={"operation":"completion","query":"validateToken","options":{"edge_kinds":"calls,references","max_seed_expansion":8,"limit":25},"output":{"format":"json"}}`）
`operation` 位置可选参数（全部 7 个）：
  `"text"`：Trigram 加速的全文**大小写敏感**精确子串或 RE2 正则检索，返回命中行及其外层封闭符号 ID（`symbol_id`/`symbol_name`）。顶层 `query` 必填。活工作树待刷新源码直扫态下返回 `symbols_enriched: false`（无 `symbol_id`）且自动对配置文件脱敏。
  `"winnow"`：多轴约束链检索（结合 BM25 文本与结构条件：`kind`、`language`、`fan_in`/`fan_out`、`community`、`path_prefix`、`churn`、`is_test`、`test_role`；结果恒剔除 `file`/`import` 节点）。若未传顶层 `query`，则 `options` 必须至少含 1 个有效结构过滤条件（严禁只传 `min_fan_in: 0` 或仅传 `repo`/`project`/`ref`，否则必报空约束错误；`is_test: false` 属于有效约束）。
  `"symbols"`：支持驼峰分词、概念语义、11 信号重排与内联查询子句的符号/文档检索（门面硬锁 `assist: "off"`；省略 `operation` 默认路由至此）。顶层 `query` 必填；`KindFile` 不进 BM25，查文件名须用 `"files"`。
  `"ast"`：Tree-sitter AST 结构模式匹配或内置安全/卫生检测器扫描（直读基图文件列表并从磁盘重新解析）。`query` 与 `options.detector` 严格互斥：原生模式须传顶层 `query` + `options.language`；内置规则须传 `options.detector`（查目录传 `"help"`，大小写不敏感，返回纯文本忽略 `format`；勿传 `""` 且无 `query`）。
  `"files"`：枚举图谱 `KindFile` 按文件名子串或通配符收集文件清单（禁在逻辑排查时盲猜文件；按 `basename精确 > 前缀 > 子串 > 路径子串 > fuzzy` 排序，同分浅目录优先）。顶层 `query` 与 `options.glob` 至少必填其一，同传取 **AND**（`query` 禁 `*`/`?` 通配符，通配放 `options.glob`）。
  `"artifacts"`：检索 `.gortex.yaml::artifacts` 登记的非代码知识资产节点（Schema/API 文档/基础设施等，按 `Name`/`Path` 大小写不敏感子串匹配）。顶层 `query` 可选（省略列全部）。
  `"completion"`：从符号名子串种子执行 1 跳图扩展候选补全并重排。顶层 `query` 必填。
其他参数位置逐项说明：
  顶层 `query` 位置：
    `text`、`symbols`、`completion` 必填；`files`（与 `options.glob` 至少其一）；`winnow`（可选，门面降级为 `text_match`，传入先拉 `limit*10+50` BM25 候选，省略扫 `AllNodes`）、`artifacts` 可选；`ast` 仅原生 AST 模式必填（门面降级为 `pattern`，`@match` 锚定、`#eq?`/`#match?` 谓词，与 `options.detector` 互斥）。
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
    `text` 专属：`regexp`（布尔，默认 `false`；`true` 须合法 RE2 正则）、`limit`（整数，默认 `100`，硬上限 `1000` 可经 `GORTEX_SEARCH_TEXT_MAX_LIMIT` 覆盖，推荐 `35~80`；触上限带 `_truncated_by_limit: true`/`count_is_exact: false`）。
    `winnow` 专属：`kind`（逗号串，严格按 `ValidNodeKind` 校验，无 `class`→`flavor` 转换）、`language`（单语种完整名，**不做 `ts`/`py`/`rs` 短别名转换**）、`community`（社区 ID 或 Label）、`min_fan_in`（入边 `calls+references`，默认 `0`）、`min_fan_out`（出边 `calls`，默认 `0`）、`min_churn`（**当前会话**修改次数下限，非 Git 历史，默认 `0`）、`is_test`（三态布尔）、`test_role`（逗号串：`"test,benchmark,fuzz,example"`）、`limit`（默认 `20`，推荐 `25~50`）、`paginate`（布尔）、`cursor`（无状态整数偏移，按 `offset+limit` 推进，若单页被 `max_bytes` 裁短则翻页会跳过被裁行）。
    `symbols` 专属：`kind`（逗号串，标准+覆盖类型；误传 `class`/`struct`/`enum`/`component` 自动转 `flavor`）、`flavor`（逗号串：`class|struct|enum|interface|trait|protocol|object|record|type_alias|newtype|anonymous_class|component|message|service|table|view|module|signature|type_def|instance|hook|play|typedef`，与 `kind` 取 AND）、`corpus`（`"code"` 默认 | `"docs"`/`"doc"`/`"prose"` 含 Markdown+content | `"content"` | `"all"`/`"both"`；非法值报错）、`query_class`（`"auto|symbol|concept|path|signature|keyword_soup"`；非法值报错；标识符类自动禁扩展与向量）、`expand`（`"both|equivalence(equiv)|llm|off(none)"`；因门面硬锁 `assist:"off"`，`"llm"` 等价 `"off"`、`"both"` 等价 `"equivalence"`）、`vocab_anchored`（布尔；**门面下因 `assist:"off"` 恒无效**）、`max_per_file`（默认 `3`，超限降权不丢弃，`0` 禁用）、`limit`（默认 `20`，推荐 `28~70`）、`paginate`/`cursor`（JSON 模式 `v:2` 有状态分页，**只要有剩余或触发 `max_bytes` 裁剪即自动返回 `next_cursor`** 并从实裁位置续传，带 TTL 与图谱版本校验，预算连 1 行都装不下时报错）、`debug`（布尔，输出 11 信号 `rerank` 明细）。（服务端固定 `assist: "off"`，勿传）。
    `ast` 专属：`language`（`go|python|javascript|typescript|ruby|java|kotlin|scala|rust|elixir|php|c|cpp|csharp|bash`；原生 AST 必填，**`detector` 模式下传入同样会预过滤语种**；注意 `.tsx` 文件节点语言为 `"typescript"`，勿传 `"tsx"`）、`detector`（内置规则名或 `"help"`）、`exclude_tests`（布尔；默认 `detector` 为 `true`、原生模式为 `false`；若检测器自带 `ExcludeTests=true` 传 `false` 亦无法覆盖）、`min_fan_in_of_enclosing_func`（整数，按封闭函数总入边数过滤，**文件级无封闭符号命中会保留**）、`limit`（默认 `50`，推荐 `28~50`）。
    `files` 专属：`glob`（仓内相对通配，`*` 限段内、`**` 跨 0+ 段、`dir/*` 整子树、纯名匹配 basename；**硬上限 `<=1024` 字节且 `<=64` 段**，超限报错）、`fuzzy`（布尔，默认 `false`）、`limit`（默认 `50`，**硬上限 `500`**，推荐 `70~220`）。
    `artifacts` 专属：`kind`（单值 `"schema|api|infra|doc"`，非逗号串）、`limit`（默认 `50`，最小 `1`，推荐 `20`）。
    `completion` 专属：`edge_kinds`（默认 `""`/`"default"` 等价 `"calls,references"`，或 `"all"`，或逗号串）、`max_seed_expansion`（默认 `8`，最小 `1`）、`limit`（默认 `25`，最小 `1`，内部按 `limit*4` 预留扩展池）、`seed_limit`（默认 `5`；**源码死参，当前实现解析后丢弃无效果**）。
  `output` 位置：
    `"format"`：全 7 个操作均声明且传 `"json"`（底层另支持 `toon`，除 `artifacts` 外支持 `gcx`）。
    `"max_bytes"`（省略默认 `40000` 字节，传 `0` 才关闭上限）：Schema 仅在 `symbols`/`ast`（传 `8400`）与 `winnow`（传 `8250`）声明；`text`/`files`/`artifacts`/`completion` 在 Schema 中未声明（严格对齐客户端 Schema 时省略并控 `limit`，运行时 `respondJSONOrTOON` 实际仍放行并生效）。
    `"fields"`（逗号分隔保留字段名）：Schema 仅声明于 `winnow`/`symbols`，运行时全 7 项均生效。
    `"max_tokens"`（按 `3.5` 字节/Token 与 `max_bytes` 取更严者，`0` 退出）：Schema 未在 `search` 声明，运行时全局生效。
    `"compact"`：仅 `symbols`/`winnow` 声明，全门面严禁传 `true`。
---
二、 源码精读中枢 (`read` [7])
> 容器、标量底线与防脱敏硬锁：
> 1. 平铺门面，严禁外包 `"arguments"`；省略 `operation` 按 `target` 推断（`file`/`source`/`symbols`/`artifact`，否则 `source`），但仍须显式传 `operation`。
> 2. 已拿到完整 `<repo>/path::Symbol` ID 后优先用 `read.symbols`（批量 2~8 个）或 `read.source`（单个）；短名歧义会报 `symbol shorthand "..." is ambiguous`。注意 `read.history` 不做短名解析。
> 3. 绝对禁止折叠：`read.file` / `read.source` / `read.editing_context` 必须显式保持 `"compress_bodies": false`！
> 4. **标量底线提醒**：`output.max_bytes` 只裁剪顶层数组字段（如 `omissions`/`dependents`），**绝不截断 `read.file` 的 `content` 或 `read.source` 的 `source` 标量正文**；控体积必须靠 `read.file` 的 `options.limit`（及超长单行时的 `options.max_chars`），超大单函数改用 `read.file` 分片读取。
4. `read` — 源码与文件精读（平铺门面，共 7 个操作）
完整基准调用模板：
  分片精读文件原文：`read`（`Arguments={"operation":"file","target":{"file":"my-app/src/main.rs"},"options":{"offset":1,"limit":60},"context":{"compress_bodies":false},"output":{"max_bytes":8400}}`）
  精读单个符号源码：`read`（`Arguments={"operation":"source","target":{"symbol":"my-app/src/main.rs::main"},"context":{"compress_bodies":false,"context_lines":3},"output":{"format":"json","max_bytes":8400}}`）
  批量精读多个符号：`read`（`Arguments={"operation":"symbols","target":{"symbols":["my-app/src/main.rs::main","my-app/src/lib.rs::init"]},"options":{"include_source":true},"context":{"context_lines":3},"output":{"format":"json","max_bytes":8400}}`）
  获取文件符号大纲：`read`（`Arguments={"operation":"summary","target":{"file":"my-app/src/main.rs"},"options":{"repo":"my-app"},"output":{"format":"json","max_bytes":8400}}`）
  改前文件编辑上下文：`read`（`Arguments={"operation":"editing_context","target":{"file":"my-app/src/main.rs"},"context":{"compress_bodies":false},"output":{"format":"json","max_bytes":8400}}`）
  会话符号修改历史：`read`（`Arguments={"operation":"history","target":{"symbol":"my-app/src/main.rs::main"}}`）
  知识资产全文精读：`read`（`Arguments={"operation":"artifact","target":{"artifact":"artifact::docs/schema.sql"},"output":{"format":"json"}}`）
`operation` 位置可选参数（全部 7 个）：
  `"file"`：按行号切片读取文件原文（支持磁盘及已安装 skill 文件，自动解码 UTF-16，附 `dependents` 与 `etag`；Schema 未声明 `output.format`，按规范禁传 `format`）。
  `"source"`：精读单个符号（函数/方法/类型）的完整未折叠源码与签名（自动 `ensureFresh`、支持 UTF-16 解码；别名 `symbol`/`symbol_source`/`get_symbol_source` 也会路由至此，请统一写 `"source"`；配 `target.symbols` 自动转 `symbols`、配 `target.file` 自动转 `file`）。
  `"symbols"`：批量精读多个符号的签名、源码（门面默认注入 `include_source: true`）与 1 跳调用者/被调用者样本（仅 `function`/`method`，`callers`/`callees` 各上限 10 条带 `_truncated` 标志；推荐一次 2~8 个；配 `target.symbol` 自动转 `source`、配 `target.file` 自动转 `file`）。无 `ensureFresh` 自动刷新、无 `allow_secrets`/脱敏逻辑。
  `"summary"`：获取文件内定义的所有符号结构大纲（剔除 `KindFile`/`KindImport`，自动 `ensureFresh`，附 `dependents` 与 `etag`；无定义符号的已索引文件返回 `file_not_indexed` 引导；`read` 中唯一允许域过滤器的操作）。
  `"editing_context"`：改码前单次装配目标文件的定义、导入、`called_by`（跨文件硬上限 20）与 `calls`（跨文件硬上限 20），自动 `ensureFresh`；仅 `compress_bodies: true` 时附加 `source_compressed`。
  `"history"`：查询当前 Gortex 会话内已修改符号的计次、变动轨迹与 `churning` 标记（修改 `>=3` 次为 `true`；查 Git 行级历史请用原生 `git` 或 `workspace_admin.blame`/`analyze(kind="churn")`）。
  `"artifact"`：读取 `.gortex.yaml::artifacts` 登记的非代码知识资产元数据、引用符号与正文（单文件上限 64 KiB，超出置 `content_truncated: true`）。
其他参数位置逐项说明：
  `target` 位置（严格单属性）：
    `file`、`summary`：必填 `{"file": "<repo>/path/to/file"}`。
    `source`：必填 `{"symbol": "<repo>/path::Symbol"}`（支持无歧义短名解析）。
    `symbols`：必填 `{"symbols": ["<repo>/path::Sym1", ...]}`（严禁传空数组 `[]`，逐项走短名解析；勿传逗号串以防泛型逗号误切；传单个 `{"symbol": "..."}` 会被服务端归一化为 `source`）。
    `editing_context`：必填 `{"file": "<repo>/..."}` 或 `{"symbol": "<repo>/...::Sym"}`（禁传 `symbols`；传 `target.symbol` 会被解析为所属 `node.FilePath`，实际返回**整个文件**的编辑上下文）。
    `history`：可省略 `target`（列全部已改符号，按次数降序），或传 `{"symbol": "<repo>/...::Sym"}`（不走短名解析，必传 `file::Symbol` ID）。
    `artifact`：必填 `{"artifact": "artifact::<path>"}`（或省略 `target` 改传 `options.path`）。
  `context` 位置：
    `"compress_bodies"`（布尔，必须显式传 `false`）：适用于 `file`、`source`、`editing_context`；绝对禁止设为 `true`。
    `"context_lines"`（整数，默认 `3`）：适用于 `source`、`symbols`（仅 `include_source: true` 生效），在符号首尾额外附带的上下文行数。
    `"max_lines"`（整数，默认 `0`）：`file`、`source` 虽有此键，但准备读完整代码或改代码时严禁设置（以免截略源码）。
  `options` 位置（含严格的 `repo` 与 `new_user_task` 禁传边界）：
    域选择器（仅 `summary` 允许！）：`summary` 支持 `repo`（支持 `"*"`）、`project`、`scope`、`workspace`、`ref`（多仓查非当前主工程文件必传 `options.repo`；显式传 `repo`/`project`/`ref` 时 `scope` 失效）；其余 6 个操作（`file`/`source`/`symbols`/`editing_context`/`history`/`artifact`）严禁传入 `repo`/`project`/`workspace`/`scope` 等仓选键！
    `"new_user_task"`（布尔）：仅 `read.file` 合法（仅新用户问题首次调用传 `true`）；其余 6 项严禁传！
    `file` 专属：必传 `offset`（1 基起始行号，`offset > total_lines` 返回空内容不报错）+ `limit`（推荐 `50~80`，硬上限 `<=150`；高密度中文/长行收紧至 `35~60`）（注：服务端另兼容 `start_line`/`start` + `end_line`/`end` 且会覆盖 `offset`/`limit`，以及 `window:{offset?,limit?,line?}`/`line:N`，但规范统一用 `offset`+`limit`）；可选 `allow_secrets`（布尔，读 `.env`/`.yaml`/`.yml`/`.toml`/`.ini`/`.cfg`/`.conf`/`.properties` 及 `Dockerfile`/`Makefile`/`.gitignore`/`.dockerignore` 明文及开启 `physical_evidence: true` 时必须设 `true`）、`physical_evidence`（布尔，对含敏文件按**整盘原文件**判定，即使切片未含敏感行未传 `allow_secrets: true` 亦报错；窗口/压缩/脱敏/UTF-16/`max_chars` 均令 `same_buffer_as_content: false`）、`digest`（仅 `"sha256"`，**必与 `physical_evidence: true` 同传**，单传报错）、`max_chars`（按 UTF-8 字节边界真实截断 `content`，极端长行/压缩文件兜底用）、`if_none_match`（ETag）、`keep` / `fidelity_globs`（硬上限 8192 B、64 条、单 glob 1024 B/64 段，超限即便 `compress_bodies: false` 亦报错；无折叠原则下不传）。
    `source` 专属：`allow_secrets`（布尔，默认 `false`）、`if_none_match`。
    `symbols` 专属：`include_source`（门面默认 `true`，必须保持 `true`）、`if_none_match`。
    `summary` 专属：`max_tokens`（3.5 字节/Token，与 `max_bytes` 取更严者）、`if_none_match`。
    `editing_context` 专属：`max_tokens`（3.5 字节/Token）、`if_none_match`、`keep`（逗号串，仅 `compress_bodies: true` 生效）、`fidelity_globs`（同 `file` 规则，编辑前禁传省略）、`detail`（`"full"` | `"brief"`，**源码死参，当前实现未读取无效果**）。
    `artifact` 专属：`path`（当省略 `target` 时使用，支持精确路径或 `/<path>` 后缀）。
  `output` 位置：
    `file`：仅传 `{"max_bytes": 8400}`（Schema 未声明 `format`，按规范绝对禁传 `format`；注意 `max_bytes` 不截断 `content` 正文，仅裁 `omissions`/`dependents`）。
    `source`、`symbols`、`summary`、`editing_context`：`{"format": "json", "max_bytes": 8400}`（`summary` 禁传 `compact: true`；注意 `source` 的 `max_bytes` 同样不截断 `source` 标量正文）。
    `artifact`：`{"format": "json"}`（Schema 无 `max_bytes`，仅 `json`/`toon` 无 `gcx`；运行时 `respondJSONOrTOON` 识别 `max_bytes`/`fields`/`max_tokens`）。
    `history`：省略 `output` 或 `{"compact": false}`（Schema 无 `format`/`max_bytes`；运行时 `respondJSONOrTOON` 识别 `format`/`fields`/`max_bytes`/`max_tokens`）。
---
## 三、 修改与重构中枢 (`edit` [9] / `refactor` [6])
### 5. `edit` — 代码与文件修改（平铺门面，收录 9 个操作）
> 键名防串记与源码陷阱铁律：
> 1. 单发 `edit.file` / `edit.symbol`：顶层用 `match` + `replacement` + `target`（严禁写 `old_string`/`old_source`）；CRLF/LF 行尾自动容错（触发时返回 `eol_normalized: true`）。
> 2. 批量 `edit.batch`：`changes[]` 内须显式写 `op` 并用 `old_string`/`new_string`（`edit_file`）或 `old_source`/`new_source`（`edit_symbol`）；省略 `op` 仅按字段自动推断 `edit_file`/`edit_symbol`，`move_file`/`delete_file` 省略必报错；严禁写 `match`/`replacement`/`target`/`null`！
> 3. **Schema 键位修正**：`guard` 仅在 `edit.file` 声明 `expected_occurrences`；`base_sha` 在 `edit.file`/`edit.write`/`edit.symbol` 的严格 Schema 中位于 `options`（非 `guard`；`edit.write` Schema 无 `guard` 容器）。

> 4. **产物导出陷阱**：`edit.export_graph` 的 `options.scope` 是 **Mermaid 图范围**（`architecture|communities|processes|all`），非 Saved-Scope；`edit.wiki` 的 `options.repo` 是输出目录 slug（默认 `"repo"`）；`edit.docs` 的 `options.path_prefix` 多仓下须带 `<repo>/`。
> 5. 遇 `tool_blocked_by_mode` 先调 `session`（`Arguments={"operation":"planning_mode","arguments":{"mode":"editing"}}`）解锁（若遇工作流阶段锁 `tool_out_of_phase` 则调 `session.workflow` 推进或停止），禁连闪重试；UTF-16 源码文件拒改（涵盖 `edit.file`/`symbol`/`write` 覆写/`batch`）。
完整基准调用模板（覆盖全部形态）：
  单文件单点替换（含跨文件并发首选）：
    `edit`（`Arguments={"operation":"file","target":{"file":"my-app/src/a.rs"},"match":"old_call()","replacement":"new_call()","guard":{"expected_occurrences":1},"dry_run":false}`）
  原子/同文件多处批量修改：
    `edit`（`Arguments={"operation":"batch","changes":[{"op":"edit_file","path":"my-app/src/a.rs","old_string":"sig_v1","new_string":"sig_v2"},{"op":"edit_symbol","id":"my-app/src/b.rs::caller","old_source":"sig_v1()","new_source":"sig_v2(ctx)"}],"dry_run":false,"options":{"transaction_id":"tx-sig-01"}}`）
  按符号单点替换：
    `edit`（`Arguments={"operation":"symbol","target":{"symbol":"my-app/src/b.rs::calc"},"match":"x + 1","replacement":"x + 2","dry_run":false}`）
  新建文件或整文件覆写：
    `edit`（`Arguments={"operation":"write","target":{"file":"my-app/src/new_mod.rs"},"content":"pub fn ready() -> bool { true }\n","dry_run":false}`）
  脚手架生成（实写必传 `dry_run: false`）：
    `edit`（`Arguments={"operation":"scaffold","target":{"symbol":"my-app/src/a.rs::old_fn"},"options":{"new_name":"new_fn"},"dry_run":false}`）
  活文档导出（多仓 `path_prefix` 须含 `<repo>/`）：
    `edit`（`Arguments={"operation":"docs","options":{"path_prefix":"my-app/src/api"},"output":{"format":"markdown"}}`）
  知识图谱导出：
    `edit`（`Arguments={"operation":"export_graph","options":{"repo":"my-app","scope":"architecture"},"output":{"format":"mermaid"}}`）
  Wiki 生成：
    `edit`（`Arguments={"operation":"wiki","options":{"output_dir":"wiki","repo":"my-app"},"output":{"format":"markdown"}}`）
  Skill 打包（必填 `options.directory`）：
    `edit`（`Arguments={"operation":"skill","options":{"directory":"my-app/internal/auth","compress":false},"dry_run":false,"output":{"format":"json"}}`）
`operation` 位置可选参数（收录 9 个）：
  `"file"`：单文件字符串精准替换（或 `replace_all: true` 全量替换）；带 `checkParseGate` 语法门禁与 `dry_run` unified-diff 预览，并独享 `guard.expected_occurrences`，单点修改及跨不同文件独立修改首选。
  `"batch"`：跨文件强原子事务或同文件 `>= 2` 处叠加修改（支持 `edit_file`、`edit_symbol`、`move_file`、`delete_file` 混合，失败全回滚，带持久化事务回执）；内部无 `checkParseGate`，源码改后必跑 `change.diagnostics`。
  `"symbol"`：限定在单个符号源码体内精准替换 1 处（支持 `dry_run` unified-diff 预览；无 `checkParseGate`、`guard`、`replace_all` 与 `allow_parse_errors`）。
  `"write"`：新建文件或整文件全量覆写（带 `checkParseGate`）。
  `"scaffold"`：参照已有符号模式生成新实现骨架与测试桩（服务端默认 `dry_run: true`，实写落盘必传 `"dry_run": false`）。
  `"docs"`：生成仓库活文档（支持 `markdown` 默认 / `json`）。
  `"export_graph"`：导出知识图谱（支持 `cypher` 默认 / `graphml` / `mermaid`）。
  `"wiki"`：生成代码库 Wiki 页面（服务端固定 `enhance: false` 本地生成，支持 `markdown` 默认 / `html`）。
  `"skill"`：将指定目录打包为 Skill 产物（写入 `<output_dir>/SKILL.md` 及 `references/`，支持 `json` 默认 / `gcx` / `toon`）。
其他参数位置逐项说明：
  `target` 位置（严格单属性）：
    `file`、`write`：必填 `{"file": "<repo>/path/to/file"}`；
    `symbol`、`scaffold`：必填 `{"symbol": "<repo>/path::Symbol"}`；
    `batch`、`docs`、`export_graph`、`wiki`、`skill`：严禁传入 `target`！
  顶层编辑载荷位置：
    `match`（字符串，`file`/`symbol` 必填）：精确待替换原文片段（3~8 行唯一锚点；报多处匹配如 `matches N locations` / `appears multiple times` 时立即扩窗至 8~12 行）。
    `replacement`（字符串，`file`/`symbol` 必填）：替换后新文本。
    `content`（字符串，`write` 必填）：完整文件内容。
    `changes`（对象数组，`batch` 执行必填，仅查 `status_only` 时省略）：防超时策略推荐 2~6 项、单批上限 8 项且 `< 4 KB`，严禁含 `null` 元素，4 种合法 `op`（均须显式写 `op`；省略仅按字段推断 `edit_file`/`edit_symbol`，`move_file`/`delete_file` 省略必报错）：
      `{"op":"edit_file","path":"<repo>/...","old_string":"...","new_string":"...","replace_all?":false}`
      `{"op":"edit_symbol","id":"<repo>/...::fn","old_source":"...","new_source":"..."}`
      `{"op":"move_file","source":"<repo>/...","destination":"<repo>/...","expected_sha256?":"..."}`
      `{"op":"delete_file","path":"<repo>/...","expected_sha256?":"..."}`
    `dry_run`（布尔）：`file`/`symbol`/`write`/`batch`/`skill` 默认 `false`（建议实写均显式传 `false`）；`scaffold` 默认 `true`（实写必传 `false`）。注：`file`/`symbol`/`write` 的 `dry_run: true` 均返回 unified-diff 预览；`batch` 的 `dry_run: true` 仅返回依赖序计划与路径生命周期校验，**不检查磁盘内容里的 `old_string`/`old_source` 是否匹配**。
  `guard` 位置（严格 Schema 仅 `file` 声明）：
    `expected_occurrences`（整数，仅 `file`）：期望匹配次数（可配 `replace_all: true` 断言全量替换数；0 禁用）。
  `options` 位置（含仓选键禁传边界）：
    域选择器：`file`、`symbol`、`write`、`batch`、`scaffold`、`skill` 严禁传 `repo`/`project`/`workspace`/`scope` 等仓选键！产物导出类按实际字段：`docs`（`workspace`）、`export_graph`（`repo`；注意 `scope` 是 Mermaid 图范围而非 Saved-Scope）、`wiki`（`repo` 为输出子目录 slug、`project`、`workspace`）。
    `file` 专属：`base_sha`（Git Blob SHA-1 漂移守卫）、`replace_all`（布尔，默认 `false`）、`allow_parse_errors`（布尔，跳过 `checkParseGate`）、`mutation_id`（幂等键）、`physical_evidence`（布尔，返回落盘后重读 SHA-256；**严禁与 `dry_run: true` 同传**，且对含敏感值的配置文件会直接拒绝，写工具无 `allow_secrets` 参数可放行）、`digest`（仅 `"sha256"`，须配 `physical_evidence: true`）。
    `symbol` 专属：`base_sha`、`mutation_id`、`physical_evidence`（同 `file`，禁配 `dry_run: true` 与含敏配置）、`digest`（严禁传 `allow_parse_errors`/`replace_all`/`guard`）。
    `write` 专属：`base_sha`、`allow_parse_errors`、`mutation_id`、`physical_evidence`（同 `file`，禁配 `dry_run: true` 与含敏配置）、`digest`。
    `batch` 专属：`transaction_id`（幂等事务 ID）、`status_only`（布尔，查事务状态时设为 `true` 并省略 `changes`；依赖发起时已预先自传 `transaction_id`，否则无法按 ID 查询）。
    `scaffold` 专属：必填 `new_name`（新符号名）。
    `docs`：`include`（逗号串：`recent,ownership,stale,blame`）、`output_path`、`path_prefix`（**多仓须带 `<repo>/`**）、`run_blame`（布尔）、`since`（默认 `"168h"`）、`top`（默认 `20`）、`workspace`。
    `export_graph`：`kinds`、`languages`、`repo`、`scope`（Mermaid 专用：`"architecture"` 默认 | `"communities"` | `"processes"` | `"all"`）、`max_communities`（20）、`min_community`（3）、`no_synthetic`（布尔）、`output_path`、`output_dir`。
    `wiki`：`output_dir`（默认 `"wiki"`）、`repo`（输出目录 slug，默认 `"repo"`）、`project`、`workspace`、`max_communities`（20）、`min_community`（3）、`force`、`wikilinks`、`no_contracts`、`no_docs`、`no_processes`（服务端固定 `enhance: false`）。
    `skill`：必填 `directory`（源码运行时强校验必填）、可选 `skill_name`、`description`、`output_dir`、`include_patterns`、`ignore_patterns`、`compress`（保持 `false`）、`max_references`（默认 `50`）。
  `output` 位置：
    `batch` / `scaffold`：推荐省略 `output`（或传 `{"compact": false}`）；绝对严禁传 `"output": null` 或 `compact: true`。
    `file`/`symbol`/`write`：不传 `output`（严禁传 `format`）。
    `docs`：`{"format": "markdown" | "json"}`；`export_graph`：`{"format": "cypher" | "graphml" | "mermaid"}`；`wiki`：`{"format": "markdown" | "html"}`；`skill`：`{"format": "json" | "gcx" | "toon"}`。
---
### 6. `refactor` — 语义级重构与 LSP 自动修复（平铺门面，共 6 个操作）
> 高危纠偏提醒：
> 1. **`refactor.delete` 的 `dry_run` 服务端默认是 `true`**（与 `rename`/`move`/`inline` 默认 `false` 不同！），真正删除必须显式传 `"dry_run": false`！
> 2. `fix_all` 与 `apply_code_action` 直接写盘且无 `dry_run`，需目标语言 LSP 就绪；行列号均为 **0-based**。
> 3. `move` 与 `inline` 当前**仅支持 Go 语言**（非 Go 文件直接报错）。
完整基准调用模板：
  全局重命名：`refactor`（`Arguments={"operation":"rename","target":{"symbol":"my-app/src/a.rs::old_fn"},"new_name":"new_fn","dry_run":false}`）
  安全级联删除（实删必传 `dry_run: false`）：`refactor`（`Arguments={"operation":"delete","target":{"symbol":"my-app/src/a.rs::dead_fn"},"options":{"cascade":"apply"},"dry_run":false,"output":{"format":"json"}}`）
  LSP 一键自动修复：`refactor`（`Arguments={"operation":"fix_all","target":{"file":"my-app/src/a.rs"},"options":{"repo":"my-app"}}`）
  应用单个 LSP CodeAction：`refactor`（`Arguments={"operation":"apply_code_action","target":{"file":"my-app/src/a.rs"},"options":{"index":0,"start_line":10,"start_char":0,"end_line":11,"end_char":0,"repo":"my-app"}}`）
  搬移符号（仅 Go）：`refactor`（`Arguments={"operation":"move","target":{"symbol":"my-app/pkg/a.go::Helper"},"destination":"my-app/pkg/b.go","dry_run":false}`）
  内联函数（仅 Go）：`refactor`（`Arguments={"operation":"inline","target":{"symbol":"my-app/pkg/a.go::GetVal"},"options":{"delete_after":true},"dry_run":false}`）
`operation` 位置可选参数（全部 6 个）：
  `"rename"`：全仓拓扑协同重命名（重写定义、跨文件调用点/引用、接收器及嵌入旧名的测试函数名；带 `checkParseGate` 门禁，默认 `dry_run: false`）。
  `"delete"`：符号安全删除与可选级联清理（删除符号体及前导文档注释；有入边引用时默认拒绝，除非 `force: true` 或 `propagate: true`；默认 `dry_run: true`）。
  `"fix_all"`：循环收敛应用 LSP 自动修复诊断（直接写盘，无 `dry_run`，需 LSP 就绪）。
  `"apply_code_action"`：按 `change.code_actions` 返回的 `index` 应用单个 LSP CodeAction（直接写盘，无 `dry_run`，须复传同一 `start_line`/`start_char`/`end_line`/`end_char`/`only` 元组）。
  `"move"`：仅 Go 语言；将函数/方法/类型/接口/变量/常量搬移至目标文件/包并自动重写跨包引用与导入。
  `"inline"`：仅 Go 语言；将单语句/单表达式且至多 1 返回值的简单函数内联至所有调用点（含 `defer`/`go`/闭包/多返回值或实参有调用副作用时拒绝）。
其他参数位置逐项说明：
  `target` 位置（严格单属性）：
    `rename`、`delete`、`move`、`inline`：必填 `{"symbol": "<repo>/path::Symbol"}`；
    `fix_all`、`apply_code_action`：必填 `{"file": "<repo>/path/to/file"}`。
  顶层专属字段：
    `new_name`（字符串，`rename` 必填）：新符号名。
    `destination`（字符串，`move` 必填，门面降级为 `target_file`）：目标文件路径（仅 Go）。
    `dry_run`（布尔）：`rename`/`move`/`inline` 默认 `false`；**`delete` 默认 `true`**（实删必显式传 `false`）；`fix_all`/`apply_code_action` 无此参数。
  `options` 位置：
    域选择器：仅 `fix_all` 与 `apply_code_action` 允许 `options.repo`；`rename`、`delete`、`move`、`inline` 严禁传 `repo`/`project`/`workspace`/`scope` 等仓选键！
    `rename` 专属：`allow_parse_errors`（布尔，默认 `false`）。
    `delete` 专属：`cascade`（`"off"` 默认 | `"preview"` | `"apply"`，计算/删除传递孤儿闭包）、`cascade_into_tests`（布尔，默认 `false`）、`force`（布尔，默认 `false`，绕过引用检查）、`propagate`（布尔，默认 `false`，生成/执行调用点自动清理补丁）。
    `fix_all` 专属：`kinds`（默认 `"quickfix,source.organizeImports"`）、`diagnostic_timeout_ms`（默认 `5000`）、`max_actions_per_iter`（默认 `50`）、`max_iterations`（默认 `5`）。
    `apply_code_action` 专属：必填 `index`（整数，来自 `change.code_actions`）、可选 `start_line`/`start_char`/`end_line`/`end_char`（均 0-based）、`only`（逗号分隔 CodeAction 种类）。
    `move` 专属：`target_package`（字符串，目标目录为空新包时覆写包名）。
    `inline` 专属：`delete_after`（布尔，默认 `true`，内联后是否删除原定义）。
  `output` 位置：
    仅 `delete` 支持 `{"format": "json"}`（无 `max_bytes`）；其余 5 个操作不传 `output`。
---
四、 改前影响预判与写回执辅助 (change [按需选用，非改后必跑])

定位与防频繁报错门禁（核心原则）：

与原生测试分工明确（不强制跑 change 闭环）：日常改完代码后的编译、类型检查与运行测试，直接走宿主原生命令（如 cargo check/cargo test/go test/pytest/npm test），不要每次改完都强跑 change.detect / change.diagnostics / change.tests！
仅在以下场景按需选用 change：① 改公共函数/核心结构前评估爆炸半径（impact）或签名破坏（verify）；② 超大仓库全量测试太慢时，按改动符号定位局部测试（tests）；③ 写操作超时核实是否落盘（receipt）；④ 确有 LSP 且需单文件实时诊断（diagnostics）或需 Git 变更符号映射（detect）。
防报错三大铁律（change 各操作容器极度不统一，且均为 additionalProperties: false，严禁凭直觉混填）：
target 与 source 严格看表：impact/tests 用 target（其中 tests 禁传 file）；verify/receipt/detect/diagnostics 用 source（禁传 target；且 receipt 键名是 path 不是 file）。
禁乱塞 options.repo：高频项里仅 detect/diagnostics 允许 options.repo；impact/verify 连 options 容器都没有，tests/receipt 严禁传 repo。
禁乱塞 output.format：高频 6 项里只有 impact 接受 output.format 和 output.max_bytes（且 impact 的 limit/summary_only 放在 output 内）；tests/verify/receipt/diagnostics 直接省略 output，detect 的 output 仅允许 {"summary_only": false}。
7. change — 改前影响分析、局部选测与写回执（平铺门面，严禁外包 "arguments"）

核心 6 项容器防报错速查表：

operation	寻址容器（互斥）	options 容器与 repo	output 容器
"impact"	target: {file | symbol | symbols}	无 options（禁传）	{"format":"json","max_bytes":8400,"limit":100,"summary_only":false}
"verify"	source: {changes:[{symbol_id,new_signature}]}	无 options（禁传）	省略（禁传 format/max_bytes）
"tests"	target: {symbol | symbols}（禁 file）	{"depth": 3}（禁 repo）	省略（禁传 format/max_bytes）
"receipt"	source: {"path":"<repo>/..."} 或省去改用 options	{"mutation_id"|"receipt"}（禁 repo）	无 output（禁传）
"detect"	source: {"scope":"unstaged|staged|all|compare"}	{"repo","base_ref","limit","offset"}	{"summary_only": false}（禁 format/max_bytes）
"diagnostics"	source: {"file":"<repo>/..."}	{"repo","project","wait","timeout_ms"}	无 output（禁传）

完整基准调用模板（核心 6 项，直接照抄防错）： 改前查爆炸半径：change（Arguments={"operation":"impact","target":{"symbol":"my-app/src/main.rs::main"},"output":{"format":"json","max_bytes":8400,"limit":100,"summary_only":false}}） 改前查签名破坏：change（Arguments={"operation":"verify","source":{"changes":[{"symbol_id":"my-app/src/main.rs::main","new_signature":"fn main(ctx: Ctx)"}]}}） 大仓按符号选测：change（Arguments={"operation":"tests","target":{"symbols":["my-app/src/main.rs::main"]},"options":{"depth":3}}） 写超时查落盘回执（按路径）：change（Arguments={"operation":"receipt","source":{"path":"my-app/src/main.rs"}}） 写超时查落盘回执（按幂等键）：change（Arguments={"operation":"receipt","options":{"mutation_id":"mut-01"}}） 按需盘点 Git 变更符号：change（Arguments={"operation":"detect","source":{"scope":"unstaged"},"options":{"repo":"my-app","limit":100},"output":{"summary_only":false}}） 按需查 LSP 诊断（无 LSP 勿调）：change（Arguments={"operation":"diagnostics","source":{"file":"my-app/src/main.rs"},"options":{"repo":"my-app","wait":false}}）

核心 6 个 operation 逐项说明： "impact"：改前评估目标符号或文件的风险爆炸半径（d=1 必断、d=2 可能受影响、d=3 需测；对无代码符号的文件会返回 file_not_indexed，勿重复调用）。 "verify"：改公共接口/函数签名前，静态核验会破坏哪些调用点与接口实现方。 "tests"：仅静态沿调用图列出受改动符号影响的测试文件与测试函数（不会实际执行测试；仅大仓精准选测时按需调用，实际验证仍跑原生测试）。 "receipt"：写操作超时或流式中断后，按 source.path、options.mutation_id 或 options.receipt 查询 disk_status 与 graph_status（全省略列近期记录；回执保留 30 分钟）。 "detect"：基于 git diff 盘点工作区变更并映射到受影响符号（非 Git 目录或未跟踪新文件不可用；多仓必传 options.repo）。 "diagnostics"：读取目标文件最近一次 LSP 诊断（需对应语言 LSP 已运行，否则返回 no_lsp_for，无 LSP 时直接走原生编译检查）。

其余中低频操作（日常无需记忆，确需使用时先调 capabilities(domain="change", operation="<op>", detail="schema") 现查容器后再调用）： 架构/API/顺序类：guards（架构守卫）、contract（改前风险合同；仅建议用 target: {"symbols": [...]} 符号源，避开非符号源的 source.source Schema 冲突）、api_impact（HTTP/gRPC 路由跨服务影响）、edit_plan（多符号依赖编辑序）、pattern（示例符号结构模式）、ranges（行区间转符号）、code_actions（LSP 修复动作列表，0-based）、preview/simulate（影子预演）。
---
五、 架构分析中枢 (analyze [96] — 顶层必传 "kind"，严禁写 "operation"！)

防报错五大红线（analyze 参数跨 kind 极度分裂，且全量严格校验 additionalProperties: false）：

顶层鉴别键固定为 "kind"（全库唯一，严禁写成 "operation"；省略默认 "help"）。4 个写状态 kind（blame/coverage/sql_rebuild/temporal_verify）已被禁止，须改走 workspace_admin。
重型分析严禁并发（单并发槽硬锁）：cycles、dead_code、hotspots、bottlenecks、clusters、components、kcore、louvain、pagerank、scc、wcc 等全图扫描 kind 服务端限并发 = 1，严禁并发同时调两个重型分析（否则立刻报 expensive analysis already running），须串行调用并等待 daemon 富化完成。
严禁乱传 target：96 个 kind 中只有 4 个允许 target——co_change（file|symbol）、why（symbol）、def_use（symbol）必填，impact（file|symbol）可选；其余 92 个 kind 绝对禁传 target！
严禁乱传 repo 与 output：13 个全禁域 kind 严禁传 repo/project/workspace/scope；communities/health/lint/recent_changes/help 没有 output 容器（禁塞 format）；impact/clones/untested/cross_repo 的 limit 放 output 而非 options。多仓下 path_prefix、cycles.scope、untested.file_prefix 全部必须带前导 <repo>/。
冷门 kind 绝不盲猜入参：高频项直接照下表与模板调用；其余冷门 kind 先调 analyze({"kind":"help"}) 查名，再调一次 capabilities(domain="analyze", operation="<kind>", detail="schema") 核对后再调用。
8. analyze — 静态图谱分析、安全审计与架构度量（平铺门面，严禁外包 "arguments"）

高频 14 项防报错容器速查表：

kind	单并发重型	target	options 关键字段与 repo 权限	output 精确形制
"cycles"	是（禁并发）	禁传	允许 repo；scope 为路径前缀（多仓必带 <repo>/）	{"format":"json","max_bytes":8400}
"dead_code"	是（禁并发）	禁传	允许 repo；include_variables/fields/constants 等	{"format":"json","max_bytes":8400}
"hotspots"	是（禁并发）	禁传	允许 repo；threshold	{"format":"json","max_bytes":8400}
"would_create_cycle"	否	禁传	允许 repo；必填 from_id, to_id	{"format":"json","max_bytes":8400}
"impact"	否	可选 {file|symbol}	允许 repo；id/ids/path/kinds/min_score/max_score/path_prefix（多仓带 <repo>/）	{"format":"json","max_bytes":8400,"limit":100}
"def_use"	否	必填 {symbol}	允许 repo（仅支持 7 语种的 function/method）	{"format":"json","max_bytes":8400}
"sast" / "hygiene"	否	禁传	允许 repo；language/severity/detector/exclude_tests（sast 另有 cwe/kinds_only）	{"format":"json","max_bytes":8400}
"todos"	否	禁传	允许 repo；tag/assignee/has_assignee/ticket	{"format":"json","max_bytes":8400}
"race_writes" / "field_writers"	否	禁传	允许 repo（严格 Schema 无 id，勿传 id）	{"format":"json","max_bytes":8400}
"contracts"	否	禁传	仅 {action, repo, project, ref}（禁 scope/workspace）	{"format":"json","max_bytes":8400}（可加 fields/cursor）
"cross_repo"	否	禁传	允许 repo（边界仓过滤）；base_kind（calls|implements|extends）	{"format":"json","max_bytes":8400,"limit":200}
"untested"	否	禁传	禁 repo；file_prefix（多仓必带 <repo>/）、min_fan_in	{"limit": 50}（禁 format/max_bytes）
"architecture"	否	禁传	禁 repo；path_prefix（多仓带 <repo>/）、resolution、top_*	{"format":"json"}（禁 max_bytes）
"help"	否	禁传	传 {} 或省略（禁 repo）	无 output（禁传）

完整基准调用模板（覆盖全部主要容器形态，直接照抄）： 循环依赖扫描（重型禁并发；多仓 scope 须含 <repo>/）： analyze（Arguments={"kind":"cycles","options":{"repo":"my-app","scope":"my-app/src/auth"},"output":{"format":"json","max_bytes":8400}}） 无入边死代码扫描（重型禁并发）： analyze（Arguments={"kind":"dead_code","options":{"repo":"my-app"},"output":{"format":"json","max_bytes":8400}}） 符号/文件爆炸半径综合评分（limit 在 output）： analyze（Arguments={"kind":"impact","target":{"symbol":"my-app/src/main.rs::main"},"options":{"repo":"my-app"},"output":{"format":"json","max_bytes":8400,"limit":100}}） 过程内定义-使用链（必填 target.symbol）： analyze（Arguments={"kind":"def_use","target":{"symbol":"my-app/src/main.rs::main"},"output":{"format":"json","max_bytes":8400}}） SAST 安全漏洞扫描： analyze（Arguments={"kind":"sast","options":{"repo":"my-app","language":"rust","severity":"error,warning"},"output":{"format":"json","max_bytes":8400}}） 未测生产符号扫描（禁 repo，file_prefix 须含 <repo>/，output 仅 limit）： analyze（Arguments={"kind":"untested","options":{"file_prefix":"my-app/src/","min_fan_in":1},"output":{"limit":50}}） 跨仓契约检查： analyze（Arguments={"kind":"contracts","options":{"action":"list","repo":"my-app"},"output":{"format":"json","max_bytes":8400}}） 查询全量 96 个 kind 速查目录（无 output）： analyze（Arguments={"kind":"help"}）

全量 96 个 kind 域选择器与 output 速查红黑名单（防冷门项踩雷）： 域选择器白名单（13 全禁 + 3 部分 + 80 全限）： 全禁域（13 个，严禁传 repo/project/workspace/scope）：architecture、coupling、churn、co_change、untested、extraction、knowledge_gaps、surprising_connections、agent_config（仅允许 root）、inspection_catalog、replay、lint（外置 Go/Python/Shell Lint，日常优先用原生构建/Lint）、help。 部分限域（3 个）：contracts 仅 {repo, project, ref}；citation 仅 {repo}；why 仅记忆域 scope: "workspace"|"global"。 其余 80 个 kind：均允许 {repo, project, scope, workspace}（注意 cycles 的 scope 为路径前缀，cross_repo 的 repo 为边界仓名）。 output 5 档形制（全库禁传 compact: true）： 完全无 output（5 个）：communities、health、lint、recent_changes、help。 仅 compact（1 个）：agent_config（省略或 {"compact": false}）。 仅 limit（1 个）：untested（{"limit": 50}）。 仅 {"format":"json"} 无 max_bytes（12 个）：architecture、coupling、co_change、churn、extraction、inspection_catalog、inspections、why、replay、citation、knowledge_gaps、surprising_connections（其中除 architecture/inspection_catalog/inspections/citation 外均可在 output 附 limit）。 其余 77 个 kind：传 {"format": "json", "max_bytes": 8400}（其中 impact/clones/cross_repo/error_surface/unsafe_patterns 可在 output 附 limit）。
---
## 六、 关系网络中枢 (`relations` [11])
> 核心门禁与高危纠偏：
> 1. 改公共函数/类型签名前必先 `callers` 或 `usages`；查向下依赖唯一合法操作名为 `dependencies`（严禁自创 `callees`，且禁传 `target.file`）；查引用用 `usages`/`references`（严禁写 `instantiations`）。
> 2. **致命 Bug 纠偏（`relations.import_path`）**：底层 `handleFindImportPath` 按最后一个 `.` 拆包名后调 `FindSymbols(bareName)`，**`target.symbol` 必须传裸符号名（如 `"Client"`）或包限定名（如 `"graph.Node"`）**——严禁传 `<repo>/file::Symbol`（含 `.rs::` 会拆成 `rs::Client` 必报找不到）！
> 3. **参数纠偏**：`relations.cluster` **不支持** `min_tier` 与 `include_speculative`（仅前 7 项支持）；`relations.declaration` 支持 `json`/`toon`（无 `gcx`），且 `options.path_prefix` 存在分裂行为（`regex: false` 多仓须带 `<repo>/`，`regex: true` 为单仓相对前缀）。
### 9. `relations` — 符号调用、依赖与继承关系查询（平铺门面，共 11 个操作）
完整基准调用模板：
  查调用方：`relations`（`Arguments={"operation":"callers","target":{"symbol":"my-app/src/mod.rs::init"},"options":{"limit":40,"exclude_tests":true},"output":{"format":"json","max_bytes":8400}}`）
  查向下依赖：`relations`（`Arguments={"operation":"dependencies","target":{"symbol":"my-app/src/mod.rs::init"},"options":{"depth":2,"limit":50},"output":{"format":"json","max_bytes":8400}}`）
  查全部使用点：`relations`（`Arguments={"operation":"usages","target":{"symbol":"my-app/src/mod.rs::Client"},"options":{"exclude_tests":true,"limit":50},"output":{"format":"json","max_bytes":8400}}`）
  查引用综合判定：`relations`（`Arguments={"operation":"references","target":{"symbol":"my-app/src/mod.rs::Client"},"options":{"exclude_tests":true,"evidence_limit":50},"output":{"format":"json"}}`）
  查声明点（多仓 `regex: false` 时 `path_prefix` 须含 `<repo>/`）：`relations`（`Arguments={"operation":"declaration","target":{"query":"validateToken("},"options":{"path_prefix":"my-app/internal/","regex":false,"limit":20},"output":{"format":"json"}}`）
  查导入路径（`target.symbol` 须为裸名或 `pkg.Sym`，禁传 `file::Sym`）：`relations`（`Arguments={"operation":"import_path","target":{"symbol":"Client"},"options":{"path":"my-app/src/handler.rs"}}`）
`operation` 位置可选参数（全部 11 个）：
  `"callers"`：向上查询谁调用了目标符号。
  `"dependencies"`：向下查询目标符号（或文件节点 ID）依赖了哪些导入、调用与类型（唯一合法名，勿写 `callees`）。
  `"usages"`：按使用语境（参数类型/返回值/字段/泛型/调用/导入等）全量查找符号被使用位置（省略 `operation` 默认路由至此）。
  `"implementations"`：查找接口/抽象类的具体实现类型与方法。
  `"overrides"`：查找方法的重写子方法或被重写的父方法。
  `"hierarchy"`：查询类/接口/方法的完整继承与重写层次树（向上/向下/双向）。
  `"dependents"`：多跳影响面查询（谁直接或间接依赖目标符号；不支持 `target.file`）。
  `"cluster"`：以目标符号为中心提取指定半径内的局部交互子图（**不支持 `min_tier`/`include_speculative`**）。
  `"references"`：综合入边、同名符号与导入文件判定“符号是否被使用”（可用 `options.name` 查已删符号短名）。
  `"declaration"`：根据代码使用点片段（字面量或 RE2 正则）反向定位其原始声明符号。
  `"import_path"`：给定要导入的符号名（裸名或 `pkg.Sym`）与目标文件路径，直接返回正确的导入路径与是否已导入。
其他参数位置逐项说明：
  `target` 位置（严格单属性）：
    `callers`、`dependencies`、`usages`、`implementations`、`overrides`、`hierarchy`、`dependents`、`cluster`：必填 `{"symbol": "<repo>/path::Symbol"}`（`dependencies` 严禁传 `target.file`，查文件依赖须把文件节点 ID 放进 `target.symbol`）。
    `import_path`：必填 `{"symbol": "<裸符号名或pkg.Sym>"}`（门面降级为 `name`，严禁传 `<repo>/file::Symbol`！）。
    `references`：可选 `{"symbol": "<repo>/path::Symbol"}`（省略时必填 `options.name`）。
    `declaration`：必填 `{"query": "使用点代码片段"}`（门面降级为 `use_site`）。
  `options` 位置：
    域选择器：
      前 8 项（`callers`、`dependencies`、`usages`、`implementations`、`overrides`、`hierarchy`、`dependents`、`cluster`）允许 `{repo, project, scope, workspace, ref}`；
      后 3 项（`references`、`declaration`、`import_path`）严禁传入 `repo`/`project`/`workspace`/`scope` 等仓选键！

      
    置信度过滤（精确区分 `cluster`）：
      `min_tier`（可信度降序：`"lsp_resolved"` > `"lsp_dispatch"` > `"ast_resolved"` > `"ast_inferred"` > `"text_matched"`）：`callers`、`dependencies`、`usages`、`implementations`、`overrides`、`hierarchy`、`dependents`、`references`（共 8 项，**不含 `cluster`**）支持。
      `include_speculative`（布尔）：`callers`、`dependencies`、`usages`、`implementations`、`overrides`、`hierarchy`、`dependents`（共 7 项，**不含 `cluster` 与 `references`**）支持。
    `exclude_tests`（布尔）：仅 `callers`、`usages`、`references` 支持（`dependencies`、`dependents` 不支持！）。
    `callers` / `dependencies`：`depth`（默认 `2`）、`limit`（默认 `50`，推荐 `40~50`）。
    `usages`：`context`（`"parameter_type|return_type|field|value|type|attribute|generic_arg|call|import"`）、`flavor`（逗号串，含 `"component"`）、`return_usage`（`"discarded|assigned|partially_ignored|returned|goroutine|deferred|argument|condition"`）、`group_by`（`"file"`）、`limit`（默认 `50`，`0` 不设上限）、`max_tokens`。
    `overrides`：`direction`（`"children"` 默认 | `"parents"`）。
    `hierarchy`：`direction`（`"both"` 默认 | `"up"` | `"down"`）、`depth`（默认 `5`，硬上限 `64`）、`include_methods`（布尔）。
    `dependents`：`depth`（默认 `3`）、`limit`（默认 `50`）。
    `cluster`：`radius`（默认 `2`）、`limit`（默认 `50`）。
    `references`：`name`（符号名，省略 `target` 时必填）、`evidence_limit`（默认 `50`）。
    `declaration`：`kind`（逗号分隔声明节点类型）、`limit`（默认 `20`，硬上限 `1000`）、`regex`（布尔，默认 `false`）、`path_prefix`（`regex: false` 时多仓须带 `<repo>/` 前缀，`regex: true` 时按单仓相对前缀匹配）。
    `import_path`：必填 `path`（目标使用文件路径，多仓推荐 `<repo>/path/to/file`）。
  `output` 位置：
    前 8 项：`{"format": "json", "max_bytes": 8400}`（其中 `callers`/`dependencies`/`dependents`/`usages`/`cluster` 声明 `compact`，按规范禁传 `compact: true`）；
    `references`、`declaration`：`{"format": "json"}`（Schema 无 `max_bytes`；`declaration` 底层支持 `json`/`toon` 无 `gcx`）；
    `import_path`：不传 `output`。
---
## 七、 链路追踪中枢 (`trace` [7])
> 源码关键边界提醒：
> 1. `trace.flow` 与 `trace.taint` 始终在基图 `s.graph` 上计算数据流（响应附带 `base_scoped` 标注）。
> 2. `trace.cfg` 仅支持 `function`/`method` 且限定 **7 种语言**（`go, python, javascript, typescript, java, rust, ruby`）。
> 3. `trace.graph` DSL 最多 5 个管道阶段，`path=<prefix>` 直接前缀匹配 `n.FilePath`（**多仓模式下必须带 `<repo>/` 前缀**！）。
### 10. `trace` — 跨函数路径、数据流、污点与控制流追踪（平铺门面，共 7 个操作）
完整基准调用模板：
  双端点调用路径：`trace`（`Arguments={"operation":"path","target":{"symbol":"my-app/src/a.rs::fn1"},"to":{"symbol":"my-app/src/b.rs::fn2"},"options":{"max_depth":24,"k":1},"output":{"format":"json","max_bytes":8400}}`）
  双端点数据流：`trace`（`Arguments={"operation":"flow","target":{"symbol":"my-app/src/a.rs::fn1"},"to":{"symbol":"my-app/src/b.rs::fn2"},"options":{"max_depth":8,"max_paths":10},"output":{"format":"json","max_bytes":8400}}`）
  污点追踪：`trace`（`Arguments={"operation":"taint","target":{"query":"os.Getenv"},"to":{"query":"db.Exec"},"options":{"max_depth":8,"limit":20},"output":{"format":"json","max_bytes":8400}}`）
  函数控制流图：`trace`（`Arguments={"operation":"cfg","target":{"symbol":"my-app/src/a.rs::fn1"},"options":{"mermaid":false},"output":{"format":"json","max_bytes":8400}}`）
  调用链展开：`trace`（`Arguments={"operation":"call_chain","target":{"symbol":"my-app/src/a.rs::fn1"},"options":{"depth":4,"limit":50},"output":{"format":"json","max_bytes":8400}}`）
  预算可控图游走：`trace`（`Arguments={"operation":"walk","target":{"symbol":"my-app/src/a.rs::fn1"},"options":{"edge_kinds":"calls,references","direction":"out","max_depth":8,"token_budget":4000,"repo":"my-app"},"output":{"format":"json"}}`）
  图查询 DSL（多仓 `path=` 须含 `<repo>/`）：`trace`（`Arguments={"operation":"graph","options":{"query":"nodes kind=interface | traverse implements in | filter path=my-app/internal/mcp/","limit":100},"output":{"format":"json"}}`）
`operation` 位置可选参数（全部 7 个）：
  `"path"`：双向 BFS 查找起点 `target` 到终点 `to` 的最短/K-最短调用路径，不可达时返回结构化诊断（双端点）。
  `"flow"`：追踪起点 `target` 到终点 `to` 的过程间数据流路径（`EdgeValueFlow`/`EdgeArgOf`/`EdgeReturnsTo`；双端点；基图范围）。
  `"taint"`：从输入源模式 `target` 到危险汇点模式 `to` 的污点传播路径扫描（双端点；基图范围）。
  `"cfg"`：提取单个函数/方法的过程内控制流图（基本块、标签边、到达定义 def→use 链，可选 Mermaid；单端点；仅支持 7 语种）。
  `"call_chain"`：以目标符号为根向前展开多层调用链与行号（单端点；省略 `operation` 默认路由至此）。
  `"walk"`：按自定义边类型和方向从起点符号执行 Token 预算受控的 BFS 图游走（单端点）。
  `"graph"`：执行 Gortex 只读图查询管道 DSL（无端点；最多 5 个管道阶段）。
其他参数位置逐项说明：
  `target` 与 `to` 位置（严格单属性）：
    `path`、`flow`：必填 `target: {"symbol": "起点ID"}` + `to: {"symbol": "终点ID"}`。
    `taint`：必填 `target: {"query": "源模式"}` + `to: {"query": "汇模式"}`（用 `query`；模式语法：裸词=符号名大小写不敏感子串、`exact:Foo`=精确名、`path:dir/`=路径前缀、`kind:method`=节点类型，空格组合）。
    `cfg`、`call_chain`、`walk`：必填 `target: {"symbol": "符号ID"}`，严禁传 `to`。
    `graph`：严禁传 `target` 与 `to`。
  `options` 位置：
    域选择器：仅 `call_chain` 与 `walk` 允许 `{repo, project, scope, workspace, ref}`；其余 5 项（`path`/`flow`/`taint`/`cfg`/`graph`）严禁传入 `repo`/`project`/`workspace`/`scope` 等仓选键！
    `path`：`max_depth`（默认 `24`）、`k`（默认 `1`）、`include_references`（布尔，默认 `true`）、`max_frontier`（默认 `25`）、`min_tier`。
    `flow`：`max_depth`（默认 `8`）、`max_paths`（默认 `10`）、`min_tier`。
    `taint`：`max_depth`（默认 `8`）、`limit`（默认 `20`）、`min_tier`。
    `cfg`：`mermaid`（布尔，默认 `false`）。
    `call_chain`：`depth`（默认 `4`）、`limit`（默认 `50`）、`max_tokens`、`min_tier`、`include_speculative`（布尔）。
    `walk`：`edge_kinds`（逗号串，默认 `"calls"`）、`direction`（`"out"` 默认 | `"in"` | `"both"`）、`max_depth`（默认 `8`）、`token_budget`（默认 `6000`）、`community`（社区 ID 或 Label）。
    `graph`：必填 `query`（管道阶段用 `|` 分隔，上限 5 阶段：`nodes FILTER*`、`traverse EDGEKINDS [out|in|both]`、`filter FILTER+`；`FILTER` 支持 `kind=<kind>`、`name~<regex>`、`path=<prefix>` 多仓须带 `<repo>/`、`lang=<lang>`）、可选 `limit`（默认 `100`，硬上限 `1000`）。
  `output` 位置：
    `path`、`flow`、`taint`、`cfg`、`call_chain`：`{"format": "json", "max_bytes": 8400}`（`call_chain` 严禁传 `compact: true`）。
    `walk`、`graph`：`{"format": "json"}`（Schema 无 `max_bytes`）。
---
## 八、 缓冲提炼 (`response` [5])、会话治理 (`session` [8])、自省 (`capabilities` / `ask`)
### 11. `response` — 大输出缓冲提炼（冷门面，共 5 个操作）
> 缓冲环边界提醒：仅捕获 `[1024 B, 8 MiB]` 且成功的非 `response` 工具输出（最多保留最近 8 条）；捕获发生在 Handler `max_bytes` 裁剪**之后**，因此已被 `max_bytes: 8400` 裁掉的尾部无法用本门面恢复。
完整基准调用模板：
  查看缓冲清单：`response`（`Arguments={"operation":"stats","arguments":{}}`）
  首尾预览：`response`（`Arguments={"operation":"peek","arguments":{"response_id":"resp_01","lines":20}}`）
  行区间切片：`response`（`Arguments={"operation":"slice","arguments":{"response_id":"resp_01","from":1,"to":80}}`）
  正则/字面量过滤：`response`（`Arguments={"operation":"grep","arguments":{"pattern":"error","response_id":"resp_01","context":2}}`）
  导出便携简报：`response`（`Arguments={"operation":"export_context","arguments":{"task":"导出认证流程简报","token_budget":2000,"format":"json"}}`）
`operation` 位置可选参数（全部 5 个）：
  `"stats"`：列出当前会话近期缓存的 `response_id` 与字节/行数/Token 统计（支持传 `response_id` 查单条；省略 `operation` 默认路由至此）。
  `"peek"`：预览缓存输出的**前 N 行与后 N 行**（中间省略，非仅前 N 行）。
  `"slice"`：按 1-based 闭区间 `[from, to]` 切片提取缓存输出。
  `"grep"`：对已缓存的大输出执行 RE2 正则或字面量行匹配检索（必填 `pattern`）。
  `"export_context"`：生成可跨工具传递的便携式任务上下文简报（必填 `task`）。
其他参数位置逐项说明：
  内层 `arguments` 位置参数逐项说明：
    `stats`：`{"response_id?": "..."}`（省略列全部，传 `response_id` 查单条）。
    `peek`：`lines`（默认 `20`，首尾各取 N 行）、`response_id`（省略取最近 1 条）。
    `slice`：`from`（1-based，默认 `1`）、`to`（含，默认末行）、`response_id`。
    `grep`：必填 `pattern`，可选 `response_id`、`context`（默认 `0`）、`before`（覆盖 `context`）、`after`（覆盖 `context`）、`ignore_case`（布尔）、`literal`（布尔）、`max_matches`（默认 `100`）。
    `export_context`：必填 `task`，可选 `entry_point`、`max_symbols`（默认 `5`）、`token_budget`（默认 `2000`，上限 `8000`）、`format`（底层默认 `"markdown"`，按规范强制传 `"json"`）。
  顶层严格禁传项：严禁传顶层 `output` 及 `repo`/`project`/`workspace` 等仓选键。
---
### 12. `session` — 会话状态与事件治理（共 8 个公开操作，无默认 `operation`，均无顶层 `output`！）
完整基准调用模板：
  频道订阅（含频道专属过滤参数）：
    `session`（`Arguments={"operation":"subscribe","channel":"diagnostics","arguments":{"min_severity":2}}`）
    `session`（`Arguments={"operation":"subscribe","channel":"daemon_health","arguments":{"interval_ms":15000}}`）
  退订频道：
    `session`（`Arguments={"operation":"unsubscribe","channel":"diagnostics","arguments":{}}`）
  切换规划/编辑模式：
    `session`（`Arguments={"operation":"planning_mode","arguments":{"mode":"editing"}}`）
  图谱游标导航：
    `session`（`Arguments={"operation":"cursor","arguments":{"action":"goto","id":"my-app/src/main.rs::main","format":"json"}}`）
  多 Agent 协同注册：
    `session`（`Arguments={"operation":"agents","arguments":{"action":"list","format":"json"}}`）
  阶段工作流控制：
    `session`（`Arguments={"operation":"workflow","arguments":{"action":"status"}}`）
  会话级代理开关：
    `session`（`Arguments={"operation":"proxy_enable","arguments":{"slug":"remote-prod"}}`）
`operation` 位置可选参数（全部 8 个；无默认操作，省略必报错）：
  `"subscribe"` / `"unsubscribe"`：订阅或退订守护进程实时推送频道（内部展开为 `subscribe_<channel>` / `unsubscribe_<channel>`）。
  `"planning_mode"`：切换当前会话的只读规划态与可写编辑态（解除 `tool_blocked_by_mode` 拦截）。
  `"cursor"`：有状态图谱游标导航（在会话内维护当前定位点与回退栈，单跳漫游）。
  `"agents"`：多 Agent 协同注册表（宣告在线、同步焦点 cursor 与声明文件建议锁，防并发改冲突）。
  `"workflow"`：管理结构化开发工作流阶段锁（源码阶段顺序为 **`explore → implement → verify`**）。
  `"proxy_enable"` / `"proxy_disable"`：仅对当前 MCP 会话临时启用或禁用某个远程 Gortex 代理（断连自动还原）。
其他参数位置逐项说明：
  顶层 `channel` 位置（仅 `subscribe` / `unsubscribe` 必填，严禁塞进内层 `arguments`）：
    可选值：`"daemon_health"` | `"diagnostics"` | `"graph_invalidated"` | `"stale_refs"` | `"workspace_readiness"`。
  内层 `arguments` 位置：
    `subscribe`：`diagnostics` 支持 `min_severity`（`1=error, 2=warning, 3=info, 4=hint, 0=all`）、`path_prefix`（绝对路径前缀）；`daemon_health` 支持 `interval_ms`（默认 `15000`，钳制 `[1000, 300000]`）；其余 3 频道及 `unsubscribe` 传 `{}`。
    `planning_mode`：必填 `mode`（`"planning"` | `"editing"`；底层亦接受别名 `plan`/`read-only`/`readonly` 与 `edit`/`write`）。
    `cursor`：必填 `action`（`"goto" | "into" | "up" | "sibling" | "back" | "where" | "read"`）、`id`（`goto` 必填精确符号 ID，**不走短名解析**）、`select`（字符串，`into/up/sibling` 选 0-based 序号或名称子串，默认首项）、`format`（传 `"json"`，仅 `json`/`toon` 无 `gcx`）。
    `agents`：`action`（`"list"` 默认 | `"register"` | `"heartbeat"` | `"lock"` | `"unlock"` | `"unregister"`）、`id`（Agent ID；所有动作省略时均自动回退为当前 MCP 会话 ID）、`name`（`register`）、`cursor`（`register`/`heartbeat`）、`status`（`register`/`heartbeat`）、`paths`（逗号分隔路径串，`register`/`lock`/`unlock`，`lock` 必填）、`format`（传 `"json"`）。
    `workflow`：必填 `action`（`"start" | "advance" | "status" | "stop"`）、可选 `mode`（`start` 专用：`"block"` 默认 | `"warn"`）。
    `proxy_enable` / `proxy_disable`：必填 `slug`（远程代理标识）。
  顶层严格禁传项：
    全 8 个操作严禁传顶层 `output` 与 `repo`/`project`/`workspace`/`scope` 等仓选键；6 个内层操作顶层只传 `{operation, arguments}`。
---
### 13. `capabilities` 与 14. `ask` — 自省门面与条件研究门面
`capabilities` 完整基准调用模板：
  查全库门面总览：`capabilities`（`Arguments={"detail":"summary"}`）
  查单门面操作列表：`capabilities`（`Arguments={"domain":"change","detail":"summary"}`）
  查精确入参 Schema：`capabilities`（`Arguments={"domain":"edit","operation":"batch","detail":"schema"}`）
`capabilities` 参数逐项说明：
  `domain`（字符串，可选）：21 个全量门面名之一；省略时返回全部 21 个门面摘要及操作数。
  `operation`（字符串，可选）：该门面下的具体 `operation`（或 `analyze` 下的 `kind`）；省略时返回该门面下所有操作清单。
  `detail`（字符串，可选，默认 `"summary"`）：仅 `"schema"` 返回精确 `input_schema` 与 `request_shape`，其余值（或省略）均返回摘要（勿传 `"operations"`）。
`ask` 完整基准调用模板（无 `output`，参数放 `options`）：
  `ask`（`Arguments={"question":"该系统鉴权链路如何流转？","options":{"repo":"my-app","chain":false,"include_transcript":false}}`）
`ask` 参数逐项说明：
  顶层 `question`（字符串，必填）：自然语言研究问题（无需传 `operation`，默认 `"research"`）。
  `options` 位置：`repo`（仓前缀，留空跨仓研究）、`project`（工程名）、`ref`（引用标签）、`chain`（布尔，默认 `false`，启用跨服务契约调用链模式）、`include_transcript`（布尔，默认 `false`，包含代理推理轨迹）。
  `output` 位置：Schema 无 `output`（`handleAsk` 固定返回缩进 JSON，省略 `output`）。
  前置门禁：未配置 LLM 研究提供方时 `capabilities(domain="ask")` 返回 `operations: []`，切勿盲调。
---
> 总结（通用分析主链路）：`workspace` 定仓认前缀 → `search`（`text`/`symbols`/`winnow`）精确定位 → `read`（`source`/`symbols`/`file`）精读未折叠原文；其余关系、链路、分析与改码核验工具（`relations`/`trace`/`analyze`/`edit`/`refactor`/`change` 等）按任务实际需要自主选用，并严格遵守各门面容器形状、路径前缀分档与预算截断契约。