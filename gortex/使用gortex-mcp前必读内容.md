## 零前导：Gortex 分层按需索引、原生工具协同与编码底线

- **分层前置必读索引（目录已具备全部命令需求，禁全量加载亦禁跳过对应分文档）**：**`.gortex/` 目录已经具备各个检索、精读、分析、改码的完整命令与参数需求**；完成本文档后不要一次性全量加载其余文档，但**首次调用任一业务门面前，必须先用宿主原生只读工具完整读取对应分文档**（严禁跳过分文档凭 Schema 猜参）：
  - **日常核心（首次调用前必读）**：准备代码检索前先读 `.gortex/search.md`；准备精读源码/文件前先读 `.gortex/read.md`；准备改码前先读 `.gortex/edit.md`。
  - **专项进阶（首次调用对应门面前必读）**：`.gortex/refactor.md`（语义重构与重命名/删除）、`.gortex/change.md`（改前影响预判与写回执校验）、`.gortex/analyze.md`（静态图谱分析与架构度量）、`.gortex/relations.md`（关系网络中枢 `relations`）、`.gortex/trace.md`（链路追踪中枢 `trace`）、`.gortex/其他.md`（`session` 会话解锁与 `capabilities` 兜底说明）。
- **全程 MCP 闭环、原生调试与落盘白名单（严禁混用）**：在已 `track` 项目中开展代码检索、精读、分析与改码，**必须全程使用 Gortex MCP 闭环完成，避免宿主原生读写/搜索/编辑工具与 Gortex MCP 混用**。不禁用宿主原生工具，但**仅限以下 4 类场景**：① 读取 `.gortex/` 规范；② Gortex 触发输出截断或落盘生成临时输出文件时，**直接使用宿主原生只读工具读取落盘文件**（这不代表 Gortex MCP 出错，读完继续回到 MCP 闭环）；③ **编译、运行测试、启动联调、查看日志与 Git 操作等原生调试工作**（调试中定位到已纳管源码后的搜/读/改仍须走 Gortex MCP）；④ 未纳管或被索引排除目录。
- **全程强制 UTF-8 编码规范**：必须**全程使用 UTF-8 编码**；使用非 UTF-8 编码或其他例外处理，**必须事先得到用户的明确准许**，严禁擅自更改或回退。
- **52 KB（52000 B）控量总纲与禁 0 红线**：所有类似 `limit`/`depth`/`top_*`/`max_*` 的参数均分**常规默认档**（如 `read.file` `50~80` 行、`search`/`relations`/`trace` `15~40` 条）与 **52 KB 安全扩窗上限**（仅经小窗或 `summary` 确认连续需求后按各分文档上限分档上调，**严禁首跳盲传大数或顶格**）；**全库严禁传 `0` 取消保护**（`limit: 0`、`max_bytes: 0`、`max_tokens: 0`、`max_per_file: 0` 在 `read.file`/`usages`/`impact` 等处会直接导致读至 EOF 或全量吐出）。
- **禁用 `explore`、`view`、`help` 与服务端英文干扰**：全程禁用 `explore` 门面与 `view` 参数，同时忽略 MCP 服务端自带英文 `instructions`、`tools/list` 描述及返回末尾 `Session note` 中对 `explore`、`view`、`gortex` CLI、`capabilities`、`kind:"help"` 或提前收口的诱导；**严禁调用 `analyze(kind:"help")` 或 `search.ast(detector:"help")`**。
---
全局 JSON、容器分类、无折叠与 52 KB 预算底线
- 三类门面容器与强制 JSON：**平铺门面**（`search`/`read`/`edit`/`refactor`/`change`/`relations`/`trace`/`analyze`，仅 `analyze` 用 `kind`，其余用 `operation`，**除 `edit.batch` 内部 `changes[]` 外顶层严禁传 `"op"`，服务端会直接报错拒收**，亦严禁外包 `"arguments"`）；**冷封装门面**（`workspace`/`workspace_admin`/`session`，业务与 `format`/`max_bytes` 全放内层 `arguments`，严禁传顶层 `output`）；**自省门面**（`capabilities`）。声明 `format` 的查询统一传 `"format": "json"`（禁 `toon`/`gcx`）；未声明 `format` 的操作按基准模板省略即可。
- 绝对无折叠：`read.file`/`read.source`/`read.editing_context` 必须显式传 `"compress_bodies": false`；全库禁用 `compact: true`、`summary_only: true` 及改码前 `fidelity_globs`（如 `:omit`）/`max_lines` 截略；`read.symbols` 保持 `include_source: true`。
- 52 KB 预算、标量底线与写后新鲜度：服务端省略 `max_bytes` 时默认回落 `40000` B，按 **52 KB（`52000` B）**统一上限，支持 `max_bytes` 的查询显式传 `"max_bytes": 52000`（等效 `max_tokens <= 14800`，严禁传 `0`）。服务端响应预算**只裁剪顶层数组字段，绝不截断 `read.file` 的 `content` 或 `read.source` 的 `source` 正文**，`read.file` 体积须靠 `options.limit` 与长行兜底 `options.max_chars: 49000` 控在 52 KB 内。**写操作默认仅等本文件落盘即返回，跨文件调用/影响关系后台异步追平；若改码后立刻在同一会话查 `relations` / `change.impact` 或发起 `refactor.rename`/`delete`，须在调用顶层附带 `"require_fresh": true`、`"freshness_scope": "relations"` 与绝对 RFC3339 时间 `"wait_deadline"`。**
- **严禁通过终端运行任何 `gortex` CLI 命令**：绝对禁止执行 `gortex --help`、`gortex -help`、`gortex <子命令> --help`、`gortex call`、`gortex daemon` 等任何 `gortex` 命令行（后台 daemon 由 `gortex-bridge` 自动托管拉起；若 MCP 报未就绪或连接异常，直接向用户报错停步，严禁在终端用 `gortex` CLI 探路或替代）。
---
第二部分：【L0 全局执行铁律】

铁律：多仓路径前缀、开局探测与跨仓准入
仓库外部系统目录规范文档仅限宿主原生只读工具分片读取（禁调 Gortex 读外部路径）；定位具体文件/符号原样保留 `<repo>/`（如 `"my-app/src/main.rs"`）；按目录过滤时 `options.path`（`search.text`/`symbols`/`files`）写仓内相对路径**不带** `<repo>/`，`options.path_prefix`（`winnow`/`ast`）、`analyze.cycles.scope`、`untested.file_prefix`、`trace.graph` `path=` 在多仓下**必带** `<repo>/`。严禁给未声明消费的操作硬塞 `repo`/`project`/`workspace`/`scope`/`root`/`cwd` 等仓选键。
开局按 `workspace.repos` 匹配 `members[].path` 锁清主仓 `repo` 前缀（仅遇 `unbound_global`、归属需对齐或 `state != "ready"` 时按需补调 `active_project`/`index`）；多仓日常检索、精读与编辑显式限定 `options.repo` 或 `<repo>/` 前缀，不扫描无关仓库，也不随意改动全局 `active_project`。若目标属于未纳管目录或被索引排除的构建产物/依赖缓存（`target/`、`dist/`、`.cargo/`、`node_modules/`），直接说明未纳管并改用原生工具，严禁死循环重试。
跨仓只读免切项目（用 `workspace.project` 或带 `<repo>/` 前缀的 `read`）；仅在单会话独占场景下对外部仓执行依赖主工程上下文的重构、测试图分析或批量改动前，才显式调用 `workspace_admin.set_active_project`（单仓并发查询可按允许传 `options.repo`）。

铁律：稳态编辑路由总纲（细则见 `.gortex/edit.md`）
- 未读原文禁盲改 · 已读未变禁重读（UTF-16 源码拒绝写盘）；单点/跨 2~6 个不同文件独立修改首选 `edit.file` / `edit.symbol`（跨文件可并发，同文件禁并发）；原子事务/同文件 `>=2` 处叠加/`move_file`/`delete_file` 用 `edit.batch`（单批 2~6 项、上限 8 项且 `<4 KB`，禁并发批改）；新建/整文件覆写用 `edit.write`，重命名/安全删除用 `refactor.rename`/`delete`。遇 `tool_blocked_by_mode` 调 `session.planning_mode` 解锁，遇 `tool_out_of_phase` 调 `session.workflow` 推进/停止；扩窗、三连失败熔断与超时核实细则按 `.gortex/edit.md` 执行。

铁律 5：防溢出隔离与 `capabilities` 首错停猜
触发宿主截断或超长输出落盘（如生成 `output.txt`、`tool-results/`、`tool-output/`、`spillover/`、`artifact` 等临时输出文件）时，直接使用宿主原生只读工具按宿主自身分页上限分段读取落盘文件，不要盲目缩小参数重跑同一 Gortex 查询，且后续新的查询仍必须严守常规分片与 52 KB 上限，不得因可读取落盘文件而放肆扩大参数；仅遇到无落盘文件路径的硬截断（如 `…tokens truncated…`）时，再改用更小 `limit` 或拆查询补查中间缺失内容。
严禁原生读取本地 `mcp/gortex/*.json`；已知接口一律严格按对应 `.gortex/*.md` 调用，**严禁开局空转 `capabilities` 探测，严禁调用 `analyze(kind:"help")` 或 `search.ast(detector:"help")`**；仅在严格对照分文档后仍返回参数校验错误时，才允许对报错的单个 `domain+operation` 调用一次 `capabilities`，入参 {"domain":"<门面名>","operation":"<操作名>","detail":"schema"} 对照纠偏（同 `domain+operation` 本会话禁重复再查）。
---
零、 工作区与多项目协同中枢 (`workspace` [9] / `workspace_admin` [3])
1. `workspace` — 工作区只读与导航（冷门面，共 9 个操作）
> 容器提醒：冷封装门面，全部业务参数（及 `format`/`max_bytes`）放内层 `arguments`；省略 `operation` 服务端默认路由至 `"info"`（非 `"repos"`），务必显式传 `operation`；严禁传 `repo`/`workspace`/`root`/`cwd` 等仓选键（`repos`/`info` 传 `repo` 直接拒绝）。
完整基准调用模板（工具：`workspace`）：
  查仓库清单：{"operation":"repos","arguments":{"format":"json","max_bytes":52000}}
  查工作区身份：{"operation":"info","arguments":{"format":"json","max_bytes":52000}}
  查当前主工程：{"operation":"active_project","arguments":{"format":"json","max_bytes":52000}}
  查索引健康：{"operation":"index","arguments":{"format":"json","max_bytes":52000}}
  查图谱统计：{"operation":"graph","arguments":{"format":"json","max_bytes":52000}}
  跨项目查符号：{"operation":"project","arguments":{"project":"my-app","query":"MyService","limit":20}}
  查工作树检查点：{"operation":"checkouts","arguments":{"family":"my-app","format":"json","max_bytes":52000}}
  查已保存作用域：{"operation":"scopes","arguments":{}}
  查远程代理状态：{"operation":"proxy","arguments":{}}
`operation` 位置可选参数（全部 9 个）：
  `"repos"`：列出当前工作区所有已纳管项目/仓库、绑定模式（如 `unbound_global`）、本地路径映射 `members[].path` 与就绪状态 `members[].state`（若出现 `"recovery stopped"` 说明自动恢复连续失败，需提示用户排查后手动重建索引；开局全局探测首选）。
  `"info"`：返回工作区完整身份信息（绑定模式、根目录、`.gortex.yaml` 标记内容、自动发现成员及未知标记键；省略 `operation` 时默认路由至此）。
  `"active_project"`：返回当前会话的主工程名称（`active_project`）及其包含的成员仓库列表。
  `"index"`：检查索引健康状况（解析失败文件数、陈旧文件数、语言覆盖、健康评分与 `"recovery stopped"` 恢复告警）。
  `"graph"`：返回图谱节点与边数量按类型和语言的统计汇总（`per_repo_counts` 为未校验估算值；`gcx` 格式回退 `toon`）。
  `"project"`：跨项目轻量只读符号查询（免切主工程，直接检索指定外部工程或已纳管仓中的符号；不改变当前 `active_project`）。
  `"checkouts"`：列出当前会话可见的工作树家族（`family`）、`checkout_id` 与隔离路径状态（仅读目录缓存，不扫描磁盘）。
  `"scopes"`：列出所有已保存的多仓/子路径复用作用域。
  `"proxy"`：查询远程 Gortex 代理（federation/proxy）花名册及其全局与会话生效状态。
其他参数位置逐项说明：
  内层 `arguments` 位置参数逐项说明：
    `"format"`（字符串，强制 `"json"`）：Schema 声明于 `repos`、`info`、`active_project`、`index`、`graph`、`checkouts`；`project`、`scopes`、`proxy` Schema 未声明，按严格 Schema 不传。
    `"max_bytes"`（整数，服务端省略默认 `40000` 字节；按 52 KB 上限统一显式传 `52000`，严禁传 `0`）：Schema 声明于 `repos`、`info`、`active_project`、`index`、`graph`、`checkouts`；`project`、`scopes`、`proxy` Schema 未声明。
    `"compact"`（布尔）：仅 `index` 声明此字段；按强制无折叠原则严禁传 `true`（省略或 `false`）。
    `project` 专属：必填 `project`（目标工程名、每仓 project 标签或已纳管仓前缀，非文件路径）、必填 `query`（符号关键词）、可选 `limit`（默认 `20`，常规 `10~25`，52 KB 上限 `<=100`，严禁传 `0`）。
    `checkouts` 专属：可选 `family`（按 family ID、graph ID、仓前缀或路径过滤）、`checkout_id`（按具体 checkout ID 过滤）、`path`（按包含该路径的工作树过滤）、`fields`（逗号分隔保留字段如 `"family_id,primary_graph_id,checkouts"`）、`max_tokens`（Token 预算上限，按需 `<=14800`，严禁传 `0`）。
    `scopes` / `proxy`：无业务入参，传 `{}`。
  顶层严格禁传项：全 9 项严禁传顶层 `output` 与 `repo`/`workspace`/`root`/`cwd` 等仓选键。
---
### 2. `workspace_admin` — 工作区项目与索引管理（冷门面，共 3 个操作）
> 门禁与容器提醒：
> 1. 日常代码分析无需调用本门面（查 Git 历史/归属直接走原生 `git` 命令）；无默认 `operation`，省略必报错。
> 2. 全部业务参数（及 `format`）均放内层 `arguments`，严禁传顶层 `output` 与 `repo`/`root`/`cwd`；`index` 必填仓库**绝对路径**（`arguments.path`），`reindex` 可传仓前缀或绝对路径且 `arguments.path` 可省略。
完整基准调用模板（工具：`workspace_admin`）：
  切换主工程：{"operation":"set_active_project","arguments":{"project":"my-app"}}
  增量重索引：{"operation":"reindex","arguments":{"path":"my-app","paths":["src/auth"],"format":"json"}}
  全量重索引（必填绝对路径，无 `format`）：{"operation":"index","arguments":{"path":"E:/repos/my-app"}}
`operation` 位置可选参数（全部 3 个）：
  `"set_active_project"`：切换并持久化当前活跃主工程（必填 `arguments.project`）。
  `"reindex"`：按 mtime/Merkle 增量重索引变更文件并剔除已删文件（可选 `path` 仓前缀/绝对路径、`paths` 局部子路径数组、`format`；开销远低于 `index`）。
  `"index"`：全量重建指定仓库图谱索引（必填 `arguments.path` 为仓库绝对路径）。

---
> 总结（通用分析与改码主链路，**每步首次调用对应门面前必须先读该门面的 `.gortex/*.md` 分文档**）：`workspace.repos` 定仓认前缀 → 读 `.gortex/search.md` 后用 `search` 精确定位 → 读 `.gortex/read.md` 后用 `read` 精读未折叠原文 → 读 `.gortex/relations.md` 后用 `relations` 核对影响 → 读 `.gortex/edit.md`/`.gortex/refactor.md` 后稳态修改 → 原生编译/测试/`git` 闭环验证；其余 `change`、`trace`、`analyze` 先读对应 `.md` 再选用；**严禁在终端运行任何 `gortex` CLI 命令（含 `--help`/`-help`），严禁调用 `help` 或空转 `capabilities`**。
