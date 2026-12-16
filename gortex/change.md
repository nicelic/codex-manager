四、 改前影响预判与写回执辅助 (`change` [8，按需选用，非改后必跑])

定位与分层选用门禁（核心原则）：
- 与原生工具分工明确（不强制跑 `change` 闭环）：日常改完代码后的编译、类型检查、运行测试与 diff 核对，直接走宿主原生命令（`cargo check` / `cargo test` / `go test` / `pytest` / `npm test` / `git diff` / `git status`），不要每次改完都强跑 `change.detect` / `change.diagnostics` / `change.tests`！
- 分层按需选用：
  - **主力（有图谱壁垒，按需选用）**：① 改公共函数/核心结构前评估分层爆炸半径与动态分发边界（`impact`）；② 改签名前静态核验调用点/实现破坏与返回值用法（`verify`）；③ 超大仓库全量测试过慢时，按改动符号静态反查受影响测试（`tests`）；④ 跨多文件重构前按依赖拓扑排出修改先后序（`edit_plan`）。
  - **超时应急**：写操作超时需确认 `disk_status` 与 `graph_status` 时查 `receipt`（平时重读文件或原生 `git diff` 即可）。
  - **次选（依赖外部前置，日常优先原生替代）**：`detect`（仅整仓已跟踪 `git diff` → 符号映射，日常直接用原生 `git diff`）、`diagnostics`（强依赖 LSP 在线，日常直接用原生编译检查）与 `code_actions`（仅配合 `refactor.apply_code_action` 获取 LSP 修复动作 `index`）。

防报错五大红线（严格按实际参数容器边界填写，严禁凭直觉混填）：
1. 必须显式传 `operation`：省略 `operation` 会**默认路由至 `"contract"`（并非 `"detect"`）**，务必显式传 `operation`。
2. `target` 与 `source` 严格看表：`impact`/`tests`/`edit_plan` 用 `target`（`tests`/`edit_plan` 禁传 `file`；`impact` 优先传 `symbol`/`symbols`，传 `file` 仅限源码文件）；`verify`/`receipt`/`detect`/`diagnostics`/`code_actions` 用 `source`（`receipt` 键名是 `path` 不是 `file`；**`detect` 仅支持整仓 `git diff`，严禁传 `target` / `target.file`，严禁按文件循环并发调用**）。
3. 禁盲信报错里的 `data.accepted_by` 重试：服务端对 `tests` 等操作的报错提示 `data.accepted_by` 存在 `target.file` 宽泛误报，收到 `unsupported_target` 时直接按本表纠偏，严禁照 `accepted_by` 盲目换操作重试。
4. 禁乱塞 `options.repo` 与 `output` 键：仅 `detect`/`diagnostics`/`code_actions` 允许 `options.repo`（`impact`/`verify` 连 `options` 容器都没有，`tests`/`edit_plan`/`receipt` 严禁传 `repo`）；仅 `impact` 在静态 Schema 声明 `output.format` 与 `output.max_bytes`（且 `limit`/`offset`/`summary_only` 在 `output` 内），`tests`/`edit_plan`/`verify`/`receipt`/`diagnostics`/`code_actions` 按基准模板直接省略 `output`，`detect` 的 `output` 仅声明 `{"summary_only": false}`。
5. 环境前置失败立即熔断：`diagnostics`/`code_actions` 遇 `no_lsp_for` 时，同会话对同语言立即熔断、改走原生编译检查，禁止再调；`impact` 对无代码符号文件（如 `.toml`/`.json`/`.yaml`/`.md`）报 `file_not_indexed` 时立即止损，勿重试或重索引。
6. **52 KB 控量与禁 0 红线**：`impact` 的 `output` 显式传 `"max_bytes": 52000` 且 `limit` 常规 `30~50`（52 KB 上限 `<=120`，**严禁传 `0`，服务端 `<=0` 直接关闭分页**）；`detect` 的 `limit` 常规 `30~50`（52 KB 上限 `<=120`，禁 `0`）；`tests`/`edit_plan` 的 `depth` 常规 `2~3`（`<=4`）。

7. `change` — 改前影响分析、局部选测与写回执（平铺门面，共 8 个操作，严禁外包 `"arguments"`）

核心 7 项容器防报错速查表（严格参数容器对照）：

| operation | 层级 | 寻址容器（互斥） | options 容器与 repo | output 容器 |
| :--- | :--- | :--- | :--- | :--- |
| `"impact"` | 主力 | `target`（三选一：`{"file":"<repo>/..."}`、`{"symbol":"<repo>/...::Sym"}` 或 `{"symbols":["..."]}`；优先符号，`file` 限源码） | 无 `options`（禁传） | `{"format":"json","max_bytes":52000,"limit":40,"summary_only":false}` |
| `"verify"` | 主力 | `source: {"changes":[{"symbol_id":"<repo>/...::Sym","new_signature":"..."}]}` | 无 `options`（禁传） | 省略（按基准模板不传） |
| `"tests"` | 主力 | `target`（二选一：`{"symbol":"<repo>/...::Sym"}` 或 `{"symbols":["..."]}`；禁 `file`） | `{"depth": 3}`（常规 `2~3`、`<=4`；禁 `repo`） | 省略（按基准模板不传） |
| `"edit_plan"` | 主力 | `target`（二选一：`{"symbol":"<repo>/...::Sym"}` 或 `{"symbols":["..."]}`；禁 `file`） | `{"depth": 3}`（常规 `2~3`、`<=4`；禁 `repo`） | 省略（按基准模板不传） |
| `"receipt"` | 应急 | `source: {"path":"<repo>/..."}` 或省去改用 `options` | `options` 可选键：`transaction_id`、`mutation_id`、`receipt`（禁 `repo`） | 无 `output`（省略） |
| `"detect"` | 次选 | `source: {"scope":"unstaged"}`（`scope` 单选：`"unstaged"` 默认、`"staged"`、`"all"`、`"compare"`；**禁传 `target`**） | `options` 可选键：`repo`、`base_ref`（默认 `"main"`）、`limit`（常规 `30~50`、`<=120`，禁 `0`）、`offset`、`answer_deadline`（RFC3339） | `{"summary_only": false}`（按基准模板省略 `format`/`max_bytes`） |
| `"diagnostics"` | 次选 | `source: {"file":"<repo>/..."}` | `options` 可选键：`repo`、`project`、`wait`、`timeout_ms` | 无 `output`（省略） |
| `"code_actions"` | 次选 | `source: {"file":"<repo>/..."}` | `options` 可选键：`repo`、`project`、`start_line`、`start_char`、`end_line`、`end_char`、`only`（均 0-based） | 无 `output`（省略） |

完整基准调用模板（工具：`change`，直接照抄防错）：
- 主力（改前查爆炸半径）：{"operation":"impact","target":{"symbol":"my-app/src/main.rs::main"},"output":{"format":"json","max_bytes":52000,"limit":40,"summary_only":false}}
- 主力（改前查签名破坏）：{"operation":"verify","source":{"changes":[{"symbol_id":"my-app/src/main.rs::main","new_signature":"fn main(ctx: Ctx)"}]}}
- 主力（大仓按符号选测）：{"operation":"tests","target":{"symbols":["my-app/src/main.rs::main"]},"options":{"depth":3}}
- 主力（跨文件改动前定修改顺序）：{"operation":"edit_plan","target":{"symbols":["my-app/src/main.rs::main"]},"options":{"depth":3}}
- 应急（写超时查落盘与图谱回执）：{"operation":"receipt","options":{"transaction_id":"batch-..."}} 或 {"operation":"receipt","source":{"path":"my-app/src/main.rs"}} 或 {"operation":"receipt","options":{"mutation_id":"mut-01"}}
- 次选（仅需整仓 Git 变更符号映射，日常优先原生 `git diff`）：{"operation":"detect","source":{"scope":"unstaged"},"options":{"repo":"my-app","limit":40},"output":{"summary_only":false}}
- 次选（仅确认已配 LSP 时用，日常优先原生编译检查）：{"operation":"diagnostics","source":{"file":"my-app/src/main.rs"},"options":{"repo":"my-app","wait":false}}
- 次选（获取 LSP 修复动作 `index`，配合 `refactor.apply_code_action`）：{"operation":"code_actions","source":{"file":"my-app/src/main.rs"},"options":{"repo":"my-app","start_line":10,"start_char":0,"end_line":11,"end_char":0}}

`operation` 位置可选参数（全部 8 个）：
- `"impact"`：改前评估目标符号或源码文件的风险爆炸半径（`d=1` 必断、`d=2` 可能受影响、`d=3` 需测，附受影响执行流/社区、`test_files` 及动态分发不可解析边界 `lower_bound`/`boundaries`；对无代码符号的文件会返回 `file_not_indexed`，立即止损勿重试）。
- `"verify"`：改公共接口/函数签名前，静态核验会破坏哪些调用点与接口实现方，并按返回值消费方式（`return_usage`）分类统计。
- `"tests"`：仅静态沿调用图列出受改动符号影响的测试文件、测试函数与运行命令；若静态调用链缺失，会自动补充基于命名或命令入口推算的 `inferred_candidates` 与 `inferred_run_commands`（注意两者均非运行时覆盖率证明；实际验证仍跑原生测试）。
- `"edit_plan"`：按改动符号依赖拓扑自动排出文件修改顺序（definition `order=0` → 接口实现/成员 `order=1` → 跨文件调用方 `order=2` → 末尾 `test_after`，返回 `edit_order` 与 `test_after`），跨文件改码/重构前使用；内部消费未发布局部更新并支持请求级 `require_fresh`。
- `"receipt"`：写操作超时或流式中断后，按 `options.transaction_id`（查 `edit.batch`）、`source.path`、`options.mutation_id` 或 `options.receipt` 只读查询 `disk_status` 与 `graph_status`（全省略列近期记录；回执保留 30 分钟）。
- `"detect"`：基于整仓 `git diff` 盘点工作区变更并映射到受影响符号与爆炸半径（不支持单文件 `target.file` 过滤，非 Git 目录或未跟踪新文件不可用；多仓必传 `options.repo`；可传 `options.answer_deadline` 防止大仓库 diff 阻塞超时）。
- `"diagnostics"`：读取目标文件最近一次 LSP 诊断（需对应语言 LSP 已运行，否则返回 `no_lsp_for` 并同会话熔断，无 LSP 时直接走原生编译检查）。
- `"code_actions"`：读取文件指定 0-based 行列区间内可用的 LSP CodeAction（如 `quickfix`、`source.organizeImports`）及其 `index`，供 `refactor.apply_code_action` 复用同一坐标与 `only` 元组执行（需 LSP 就绪，遇 `no_lsp_for` 即熔断）。
