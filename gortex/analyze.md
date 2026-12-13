五、 架构分析中枢 (`analyze` [核心 14 项；其余可用 `help` + `capabilities` 现查] — 顶层必传 `"kind"`，严禁写 `"operation"`！)

防报错五大红线（`analyze` 参数跨 `kind` 分裂明显；传错 `target` 或仓选键直接报 `invalid_argument`，其余未声明键触发 `_ignored_options`）：
1. 顶层鉴别键固定为 `"kind"`（全库唯一，严禁写成 `"operation"`；省略默认 `"help"`）。
2. 重型分析严禁并发且须等预热完成（服务端单并发槽硬锁）：表中标记重型的图算法或全语料扫描类 `kind`（如 `cycles`、`dead_code`、`hotspots` 等）服务端限并发 = 1（并发即报 `expensive analysis already running`），且 daemon 富化未达 `enrichment_complete` 前会报预热未完成；务必串行调用。
3. 严禁乱传 `target`：核心 14 项中仅 `def_use`（必填 `target.symbol`）与 `impact`（可选 `target.file`/`target.symbol`）允许 `target`，其余全部禁传 `target`。
4. 严禁乱传 `repo` 与 `output`：核心项严格按下方速查表传参（`untested`、`architecture`、`help` 严禁传 `repo`；`help` 禁传 `output`；`impact`/`cross_repo`/`untested` 的 `limit` 放在 `output` 而非 `options`）。多仓下 `path_prefix`、`cycles.scope`、`untested.file_prefix` 全部必须带前导 `<repo>/`。
5. 其余冷门 `kind` 绝不盲猜入参：高频项直接照下表与模板调用；确需使用下表之外的其余分析 `kind` 时，先调用 `analyze`（入参 {"kind":"help"}）查名，再调用一次 `capabilities`（入参 {"domain":"analyze","operation":"<kind>","detail":"schema"}）核对精确 Schema（含 `target`/`repo`/`output` 约束）后再调用。
6. **52 KB 控量与全量扫描保护**：无 `limit` 的全图扫描类 `kind` 须先用 `scope`/`path_prefix`/`language`/`severity` 窄化，并在支持的 `output` 显式传 `"max_bytes": 52000`（省略退回 `40000`，**严禁传 `0`**）；`impact`/`cross_repo`/`untested` 的 `limit` **严禁传 `0`**（`impact` `<=0` 关闭分页），`architecture` 的 `top_*` 常规 `10~15`（`<=30`）。

8. `analyze` — 静态图谱分析、安全审计与架构度量（平铺门面，严禁外包 `"arguments"`）

高频 14 项防报错容器速查表：

| kind | 单并发重型 | target | options 关键字段与 repo 权限 | output 精确形制 |
| :--- | :--- | :--- | :--- | :--- |
| `"cycles"` | 是（禁并发） | 禁传 | 允许 `repo`；`scope` 为路径前缀（多仓必带 `<repo>/`） | `{"format":"json","max_bytes":52000}` |
| `"dead_code"` | 是（禁并发） | 禁传 | 允许 `repo`；`include_variables`、`include_fields`、`include_constants`、`include_cgo_exports`、`include_linkname_targets`、`skip_cross_repo_nodes` | `{"format":"json","max_bytes":52000}` |
| `"hotspots"` | 是（禁并发） | 禁传 | 允许 `repo`；`threshold` | `{"format":"json","max_bytes":52000}` |
| `"would_create_cycle"` | 否 | 禁传 | 允许 `repo`；必填 `from_id`、`to_id` | `{"format":"json","max_bytes":52000}` |
| `"impact"` | 否 | 可选 `{"file":"<repo>/..."}` 或 `{"symbol":"<repo>/...::Sym"}` | 允许 `repo`；`id`、`ids`、`path`、`kinds`、`min_score`、`max_score`、`path_prefix`（多仓带 `<repo>/`） | `{"format":"json","max_bytes":52000,"limit":40}`（常规 `30~50`，上限 `<=120`，禁 `0`） |
| `"def_use"` | 否 | 必填 `{"symbol":"<repo>/...::Sym"}` | 允许 `repo`（仅支持 7 语种的 `function`/`method`） | `{"format":"json","max_bytes":52000}` |
| `"sast"` / `"hygiene"` | 否 | 禁传 | 允许 `repo`；`language`、`severity`、`detector`、`exclude_tests`（`sast` 另有 `cwe`、`kinds_only`） | `{"format":"json","max_bytes":52000}` |
| `"todos"` | 否 | 禁传 | 允许 `repo`；`tag`、`assignee`、`has_assignee`、`ticket` | `{"format":"json","max_bytes":52000}` |
| `"race_writes"` / `"field_writers"` | 否 | 禁传 | 允许 `repo`（严格 Schema 无 `id`，勿传 `id`） | `{"format":"json","max_bytes":52000}` |
| `"contracts"` | 否 | 禁传 | 仅允许 `action`、`repo`、`project`、`ref`（禁 `scope`/`workspace`） | `{"format":"json","max_bytes":52000}`（可加 `fields`/`cursor`） |
| `"cross_repo"` | 否 | 禁传 | 允许 `repo`（边界仓过滤）；`base_kind`（单选：`"calls"`、`"implements"`、`"extends"`） | `{"format":"json","max_bytes":52000,"limit":50}`（常规 `30~60`，上限 `<=100`，禁 `0`） |
| `"untested"` | 否 | 禁传 | 禁 `repo`；`file_prefix`（多仓必带 `<repo>/`）、`min_fan_in` | `{"limit": 30}`（常规 `25~50`，上限 `<=120`，禁 `0`；禁 `format`/`max_bytes`） |
| `"architecture"` | 否 | 禁传 | 禁 `repo`；`path_prefix`（多仓带 `<repo>/`）、`resolution`、`top_communities`、`top_entry_points`、`top_hotspots`、`top_processes`（`top_*` 常规 `10~15`，`<=30`，禁 `0`） | `{"format":"json"}`（禁 `max_bytes`） |
| `"help"` | 否 | 禁传 | 传 `{}` 或省略（禁 `repo`） | 无 `output`（禁传） |

完整基准调用模板（工具：`analyze`，覆盖全部主要容器形态，直接照抄）：
- 循环依赖扫描（重型禁并发；多仓 `scope` 须含 `<repo>/`）：{"kind":"cycles","options":{"repo":"my-app","scope":"my-app/src/auth"},"output":{"format":"json","max_bytes":52000}}
- 无入边死代码扫描（重型禁并发）：{"kind":"dead_code","options":{"repo":"my-app"},"output":{"format":"json","max_bytes":52000}}
- 符号/文件综合影响评分（`limit` 在 `output`）：{"kind":"impact","target":{"symbol":"my-app/src/main.rs::main"},"options":{"repo":"my-app"},"output":{"format":"json","max_bytes":52000,"limit":40}}
- 过程内定义-使用链（必填 `target.symbol`）：{"kind":"def_use","target":{"symbol":"my-app/src/main.rs::main"},"output":{"format":"json","max_bytes":52000}}
- SAST 安全漏洞扫描：{"kind":"sast","options":{"repo":"my-app","language":"rust","severity":"error,warning"},"output":{"format":"json","max_bytes":52000}}
- 未测生产符号扫描（禁 `repo`，`file_prefix` 须含 `<repo>/`，`output` 仅 `limit`）：{"kind":"untested","options":{"file_prefix":"my-app/src/","min_fan_in":1},"output":{"limit":30}}
- 跨仓契约检查：{"kind":"contracts","options":{"action":"list","repo":"my-app"},"output":{"format":"json","max_bytes":52000}}
- 查询全部支持的 `kind` 速查目录（无 `output`）：{"kind":"help"}
