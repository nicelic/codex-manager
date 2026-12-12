## 零前导：Gortex 分层按需索引、原生工具协同与编码底线

- **分层按需读取索引（禁全量加载）**：完成本文档后，**不要一次性全量加载其余全部模块文档**，仅按当前任务阶段按需使用宿主原生只读工具读取以下对应文档（同会话已完整载入过即免重复读取，跨已 `track` 项目同样直接复用）：
  - **日常核心（高频必看）**：`.gortex/search.md`、`.gortex/read.md`（代码探测、检索与符号读取优先读）；`.gortex/edit.md`（准备改码时读）。
  - **专项进阶（按需读取）**：`.gortex/refactor.md`（语义重构与重命名/删除）、`.gortex/change.md`（改前影响预判与写回执校验）、`.gortex/analyze.md`（静态图谱分析与架构度量）、`.gortex/relations.md`（关系网络中枢 `relations`）、`.gortex/trace.md`（链路追踪中枢 `trace`）、`.gortex/其他.md`（`session` 会话解锁与 `capabilities` 门面自省）。
- **截断落盘与原生工具协同**：不禁用宿主原生工具——读取 `.gortex/` 文档本身、Git 操作及运行测试/调试可按需使用原生工具；调用 Gortex MCP 若触发输出截断或落盘（生成临时输出文件），直接使用宿主原生工具读取落盘文件（这不代表 Gortex MCP 出错），之后优先回到 Gortex MCP 闭环。
- **全程强制 UTF-8 编码规范**：自本会话第一次调用任何工具（含读取 `.gortex/` 规范、执行终端/脚本命令、读写文件及工具输入输出）起，必须**全程使用 UTF-8 编码**；使用非 UTF-8 编码或其他例外处理，**必须事先得到用户的明确准许**，严禁擅自更改或回退为其他编码。
- 必须注意：一些参数比如 "limit":1000 ,我给这么大的值是为了不让上限强制约束你，不是让你什么都使用 "limit":1000，你需要根据情况来进行而不是乱写"limit":1000或者其他很大的数字进行盲搜盲读等，要根据情况在1-1000限制（比如你要读取代码：第121行开始，你要读取80行，那么"limit":80，即"offset":121,"limit":80）。许多类似"limit"的参数你都要注意，限制上限是为了不限制你，严禁默认顶格传上限或传 0 取消保护。
- 全程禁用 explore 门面与 view 参数，这两个命令/参数非常低效因此我主动完全排除了，忽略 MCP 服务端自带英文说明及返回末尾 Session note 中对 explore/view 或提前收口的提示。
---
全局 JSON、无折叠、预算硬锁与运行时拦截边界
- 绝对无折叠：`read.file`/`read.source`/`read.editing_context` 必须显式传 `"compress_bodies": false`；全库禁用 `compact: true`、`summary_only: true` 及改码前 `fidelity_globs`（如 `:omit`）/`max_lines` 截略；`read.symbols` 保持 `include_source: true`。
- 调用mcp的时候若是提示gortex deamon未启动那么你可以进行启动。
---
第二部分：【L0 全局执行铁律】

铁律：开局探测、跨仓与准入止损
未知环境先一跳 `workspace.repos`（同会话工作区未变直接复用；仅遇 `unbound_global`、归属需对齐或 `state != "ready"` 时按需补调 `active_project`/`index`）。多项目或 `unbound_global` 会话下先按当前工作区匹配 `members[].path` 认清主仓 `repo` 前缀，日常检索、精读与编辑显式传入 `options.repo` 或 `<repo>/` 前缀，不扫描无关仓库，也不随意改动全局 `active_project`。若目标属于未纳管目录或被索引排除的构建产物/依赖缓存（`target/`、`dist/`、`.cargo/`、`node_modules/`），直接说明未纳管并按需使用原生工具，严禁死循环重试。
跨仓只读免切项目（用 `workspace.project` 或带 `<repo>/` 前缀的 `read`）；仅在单会话独占场景下对外部仓执行依赖主工程上下文的重构、测试图分析或批量改动前，才显式调用 `workspace_admin.set_active_project`（单仓并发查询可按允许传 `options.repo`）。

铁律：稳态编辑路由、键名隔离与快速熔断
- 路由优先级与键名隔离：
  - 单点 / 跨 2~6 个不同文件独立修改：首选 `edit.file` / `edit.symbol`（顶层用 `match` + `replacement` + `target`，`base_sha` 放 `options`，禁写 `old_string`/`old_source`；跨不同文件可并发，同文件严禁并发）。其中 `edit.file` 带语法门禁 `checkParseGate` 并独享 `guard.expected_occurrences`，`edit.symbol` 无语法门禁。
  - 原子事务 / 同文件 `>=2` 处叠加 / 含 `move_file`/`delete_file`：用 `edit.batch`（`changes[]` 内须显式写 `op` 并用 `old_string`/`new_string` 或 `old_source`/`new_source`；省略 `op` 仅按字段自动推断 `edit_file`/`edit_symbol`，`move_file`/`delete_file` 省略必报错）。防超时策略：单批控量 2~6 项、上限 8 项且 `<4 KB`、严禁并发批改、禁 `changes:[null]` 与 `"output":null`（省略 `output` 或传 `{"compact":false}`）、禁写 `match`/`replacement`/`target`；批改内部无 `checkParseGate`，源码改后优先跑原生编译/类型检查（如 `cargo check`/`go build`/`tsc`），仅确认已配 LSP 时可选 `change.diagnostics`。
  - 专用通道：新建/整文件覆写用 `edit.write`（带 `checkParseGate`）；跨引用重命名用 `refactor.rename`（带 `checkParseGate`）；安全删除用 `refactor.delete`（`dry_run` 默认 `true`，实删必传 `"dry_run": false`）。
- 扩窗与两级熔断：`match` 取 3~8 行唯一原文，报多处匹配（如 `matches N locations` / `appears multiple times`）时立即扩窗至 8~12 行（含函数头或唯一邻接行）。同一子任务内所有 `edit.batch` 失败均计入连续失败次数（仅 `tool_blocked_by_mode`/`tool_out_of_phase` 不计，成功清零）：第 1 次失败禁原样重放（参数错查 `capabilities`，未匹配先重读对齐）；第 2 次连续失败时若批规模 `>=4` 则拆为 2~3 项（若原本已 2~3 项或连续 `changes:[null]`/`invalid_argument` 则直切 `edit.file`/`symbol`）；第 3 次连续失败永久终止本子任务 `edit.batch`，全改 `edit.file`/`symbol` 收口。
- 模式锁与超时退避：
  - 遇 `tool_blocked_by_mode` 且允许改码时，先调用 `session`，入参 {"operation":"planning_mode","arguments":{"mode":"editing"}} 解锁；若遇 `tool_out_of_phase`（工作流阶段锁），则调用 `session`，入参 {"operation":"workflow","arguments":{"action":"advance"}}（或将 `action` 改为 `"stop"`）。
  - 流式超时不确定是否落盘时：若发起 `edit.batch` 时预先自传了 `options.transaction_id`，调用 `edit`，入参 {"operation":"batch","options":{"transaction_id":"<自传ID>","status_only":true}}（省略 `changes`）查状态；未传 ID 或单发编辑超时，先用 `read.file` 读回目标行区间或原生 `git diff` 核实（仅需确认 `graph_status` 时调用 `change`，入参 {"operation":"receipt","source":{"path":"<repo>/..."}}，勿连调 `change.detect`），再仅对未落盘片段修正或降级。

铁律 5：防溢出隔离与 `capabilities` 首错停猜
触发宿主截断或超长输出落盘（如生成 `output.txt`、`tool-results/`、`tool-output/`、`spillover/`、`artifact` 等临时输出文件）时，直接使用宿主原生只读工具按宿主自身分页上限分段读取落盘文件，不要盲目缩小参数重跑同一 Gortex 查询；仅遇到无落盘文件路径的硬截断（如 `…tokens truncated…`）时，再改用更小 `limit` 或拆查询补查中间缺失内容。
严禁原生读取本地 `mcp/gortex/*.json`；已知接口直接调用不空转 `capabilities`；一旦返回任何参数校验错误，立即停猜并调用一次 `capabilities`，入参 {"domain":"<门面名>","operation":"<操作名>","detail":"schema"} 对照纠偏（同 `domain+operation` 本会话禁重复再查）。
---
零、 工作区与多项目协同中枢 (`workspace` [9] / `workspace_admin` [3])
1. `workspace` — 工作区只读与导航（冷门面，共 9 个操作）
> 容器提醒：冷封装门面，全部业务参数（及 `format`/`max_bytes`）放内层 `arguments`；省略 `operation` 服务端默认路由至 `"info"`（非 `"repos"`），务必显式传 `operation`；严禁传 `repo`/`workspace`/`root`/`cwd` 等仓选键（`repos`/`info` 传 `repo` 直接拒绝）。
完整基准调用模板（工具：`workspace`）：
  查仓库清单：{"operation":"repos","arguments":{"format":"json"}}
  查工作区身份：{"operation":"info","arguments":{"format":"json"}}
  查当前主工程：{"operation":"active_project","arguments":{"format":"json"}}
  查索引健康：{"operation":"index","arguments":{"format":"json"}}
  查图谱统计：{"operation":"graph","arguments":{"format":"json"}}
  跨项目查符号：{"operation":"project","arguments":{"project":"my-app","query":"MyService","limit":20}}
  查工作树检查点：{"operation":"checkouts","arguments":{"family":"my-app","format":"json"}}
  查已保存作用域：{"operation":"scopes","arguments":{}}
  查远程代理状态：{"operation":"proxy","arguments":{}}
`operation` 位置可选参数（全部 9 个）：
  `"repos"`：列出当前工作区所有已纳管项目/仓库、绑定模式（如 `unbound_global`）、本地路径映射 `members[].path` 与就绪状态 `members[].state`（开局全局探测首选）。
  `"info"`：返回工作区完整身份信息（绑定模式、根目录、`.gortex.yaml` 标记内容、自动发现成员及未知标记键；省略 `operation` 时默认路由至此）。
  `"active_project"`：返回当前会话的主工程名称（`active_project`）及其包含的成员仓库列表。
  `"index"`：检查索引健康状况（解析失败文件数、陈旧文件数、语言覆盖与健康评分）。
  `"graph"`：返回图谱节点与边数量按类型和语言的统计汇总（`per_repo_counts` 为未校验估算值；`gcx` 格式回退 `toon`）。
  `"project"`：跨项目轻量只读符号查询（免切主工程，直接检索指定外部工程或已纳管仓中的符号；不改变当前 `active_project`）。
  `"checkouts"`：列出当前会话可见的工作树家族（`family`）、`checkout_id` 与隔离路径状态（仅读目录缓存，不扫描磁盘）。
  `"scopes"`：列出所有已保存的多仓/子路径复用作用域。
  `"proxy"`：查询远程 Gortex 代理（federation/proxy）花名册及其全局与会话生效状态。
其他参数位置逐项说明：
  内层 `arguments` 位置参数逐项说明：
    `"format"`（字符串，强制 `"json"`）：Schema 声明于 `repos`、`info`、`active_project`、`index`、`graph`、`checkouts`；`project`、`scopes`、`proxy` Schema 未声明，按严格 Schema 不传。
    `"max_bytes"`（整数，省略默认 `40000` 字节，传 `0` 退出该轴）：Schema 声明于 `repos`、`info`、`active_project`、`index`、`graph`、`checkouts`；`project`、`scopes`、`proxy` Schema 未声明。
    `"compact"`（布尔）：仅 `index` 声明此字段；按强制无折叠原则严禁传 `true`（省略或 `false`）。
    `project` 专属：必填 `project`（目标工程名、每仓 project 标签或已纳管仓前缀，非文件路径）、必填 `query`（符号关键词）、可选 `limit`（默认 `20`，一般 `5~1000`、`<=1000`）。
    `checkouts` 专属：可选 `family`（按 family ID、graph ID、仓前缀或路径过滤）、`fields`（逗号分隔保留字段如 `"family_id,primary_graph_id,checkouts"`）、`max_tokens`（Token 预算上限）。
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
> 总结（通用分析与改码主链路）：`workspace.repos` 定仓认前缀 → `search`（`text`/`symbols`/`winnow`）精确定位 → `read`（`source`/`symbols`/`file`）精读未折叠原文 → `relations`（`callers`/`usages`/`dependencies`）核对影响 → `edit`（`file`/`batch`/`write`）/`refactor`（`rename`/`delete`）稳态修改 → 原生编译/测试/`git` 闭环验证；其余 `change`（主力 `impact`/`verify`/`tests`）、`trace`、`analyze` 按任务实际需要自主选用，并严守各门面容器形制、路径前缀与熔断契约。
