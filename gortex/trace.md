## 七、 链路追踪中枢 (`trace` [7])
> 源码关键边界与同源 Bug 提醒：
> 1. `trace.flow`、`trace.taint` 与 `trace.path` 均基于已提交的基图计算（不含未保存编辑缓冲；若刚完成 `edit` 写盘后立刻调用 `path`/`call_chain`，建议在顶层附带 `"require_fresh": true`、`"freshness_scope": "relations"` 与绝对 RFC3339 时间 `"wait_deadline"`）。
> 2. `trace.cfg` 仅支持 `function`/`method` 且限定 **7 种语言**（`go, python, javascript, typescript, java, rust, ruby`），其余语言勿调。
> 3. `trace.graph` DSL 最多 5 个管道阶段，`path=<prefix>` 直接按图谱存储路径前缀匹配（**多仓模式下必须带 `<repo>/` 前缀**！）。
> 4. **报错 `accepted_by` 误报警示**：误传 `target.file` 时，服务端报错提示中 `accepted_by` 可能误报 `flow`/`path`/`taint` 为可用操作——全 `trace` 门面均不接受 `target.file`，务必严格按下方端点类型传 `symbol` 或 `query`。
> 5. **52 KB 控量与禁 0 红线**：链路追踪易组合膨胀，首跳一律用常规档（`taint: 10~20`、`call_chain: 20~40`、`graph: 25~50`、`walk.token_budget: 3000~6000`）；前 5 项显式传 `"max_bytes": 52000`；全门面严禁将 `limit`/`max_bytes`/`token_budget`/`max_tokens` 设为 `0`。
### 10. `trace` — 跨函数路径、数据流、污点与控制流追踪（平铺门面，共 7 个操作）
完整基准调用模板（工具：`trace`）：
  双端点调用路径：{"operation":"path","target":{"symbol":"my-app/src/a.rs::fn1"},"to":{"symbol":"my-app/src/b.rs::fn2"},"options":{"max_depth":24,"k":1},"output":{"format":"json","max_bytes":52000}}
  双端点数据流：{"operation":"flow","target":{"symbol":"my-app/src/a.rs::fn1"},"to":{"symbol":"my-app/src/b.rs::fn2"},"options":{"max_depth":8,"max_paths":10},"output":{"format":"json","max_bytes":52000}}
  污点追踪：{"operation":"taint","target":{"query":"os.Getenv"},"to":{"query":"db.Exec"},"options":{"max_depth":8,"limit":15},"output":{"format":"json","max_bytes":52000}}
  函数控制流图：{"operation":"cfg","target":{"symbol":"my-app/src/a.rs::fn1"},"options":{"mermaid":false},"output":{"format":"json","max_bytes":52000}}
  调用链展开：{"operation":"call_chain","target":{"symbol":"my-app/src/a.rs::fn1"},"options":{"depth":4,"limit":30},"output":{"format":"json","max_bytes":52000}}
  预算可控图游走：{"operation":"walk","target":{"symbol":"my-app/src/a.rs::fn1"},"options":{"edge_kinds":"calls,references","direction":"out","max_depth":8,"token_budget":4000,"repo":"my-app"},"output":{"format":"json"}}
  图查询 DSL（多仓 `path=` 须含 `<repo>/`）：{"operation":"graph","options":{"query":"nodes kind=interface | traverse implements in | filter path=my-app/internal/mcp/","limit":35},"output":{"format":"json"}}
`operation` 位置可选参数（全部 7 个）：
  `"path"`：双向 BFS 查找起点 `target` 到终点 `to` 的最短/K-最短调用路径，不可达时返回结构化诊断（双端点）。
  `"flow"`：追踪起点 `target` 到终点 `to` 的过程间数据流路径（值流动/实参传入/返回去向；双端点；基图范围）。
  `"taint"`：从输入源模式 `target` 到危险汇点模式 `to` 的污点传播路径扫描（双端点；基图范围）。
  `"cfg"`：提取单个函数/方法的过程内控制流图（基本块、标签边、到达定义 def→use 链，可选 Mermaid；单端点；仅支持 7 语种）。
  `"call_chain"`：以目标符号为根向前展开多层调用链与行号（单端点；省略 `operation` 默认路由至此）。
  `"walk"`：按自定义边类型和方向从起点符号执行 Token 预算受控的 BFS 图游走（单端点）。
  `"graph"`：执行 Gortex 只读图查询管道 DSL（无端点；最多 5 个管道阶段）。
其他参数位置逐项说明：
  `target` 与 `to` 位置（严格单属性，全门面禁 `target.file`）：
    `path`、`flow`：必填 `target: {"symbol": "起点ID"}` + `to: {"symbol": "终点ID"}`。
    `taint`：必填 `target: {"query": "源模式"}` + `to: {"query": "汇模式"}`（用 `query`；模式语法：裸词=符号名大小写不敏感子串、`exact:Foo`=精确名、`path:dir/`=路径前缀、`kind:method`=节点类型，空格组合）。
    `cfg`、`call_chain`、`walk`：必填 `target: {"symbol": "符号ID"}`，严禁传 `to`。
    `graph`：严禁传 `target` 与 `to`。
  `options` 位置：
    域选择器：仅 `call_chain` 与 `walk` 允许 `repo`、`project`、`scope`、`workspace`、`ref`；其余 5 项（`path`/`flow`/`taint`/`cfg`/`graph`）严禁传入 `repo`/`project`/`workspace`/`scope` 等仓选键！
    `path`：`max_depth`（默认 `24`，常规 `12~24`）、`k`（默认 `1`，常规 `1~3`，`<=5`）、`include_references`（布尔，默认 `true`）、`max_frontier`（默认 `25`，禁调大）、`min_tier`。
    `flow`：`max_depth`（默认 `8`，常规 `4~8`）、`max_paths`（默认 `10`，常规 `5~10`，52 KB 上限 `<=25`，禁传 `0`）、`min_tier`。
    `taint`：`max_depth`（默认 `8`，常规 `4~8`）、`limit`（默认 `20`，常规 `10~20`，52 KB 上限 `<=50`，严禁传 `0`）、`min_tier`。
    `cfg`：`mermaid`（布尔，默认 `false`）。
    `call_chain`：`depth`（默认 `4`，常规 `2~4`）、`limit`（默认 `50`，常规 `20~40`，52 KB 上限 `<=80`，严禁传 `0`）、`max_tokens`（按需 `<=14800`，禁传 `0`）、`min_tier`、`include_speculative`（布尔）。
    `walk`：`edge_kinds`（逗号串，默认 `"calls"`）、`direction`（单选：`"out"` 默认、`"in"`、`"both"`）、`max_depth`（默认 `8`，常规 `4~8`）、`token_budget`（默认 `6000`，常规 `3000~6000`，52 KB 上限 `<=14800`，严禁传 `0`）、`community`（社区 ID 或 Label）。
    `graph`：必填 `query`（管道阶段用 `|` 分隔，上限 5 阶段：`nodes` 后可附 0 个或多个筛选条件、`traverse <边类型> <方向>` 中方向可选 `out`/`in`/`both`、`filter` 后必附 1 个或多个筛选条件；筛选条件支持 `kind=<kind>`、`name~<regex>`、`path=<prefix>` 多仓须带 `<repo>/`、`lang=<lang>`）、可选 `limit`（默认 `100`，常规 `25~50`，52 KB 上限 `<=100`，服务端硬上限 `1000` 禁日常使用，严禁传 `0`）。
  `output` 位置：
    `path`、`flow`、`taint`、`cfg`、`call_chain`：`{"format": "json", "max_bytes": 52000}`（**严禁传 `0` 取消上限**；`call_chain` 严禁传 `compact: true`）。
    `walk`、`graph`：`{"format": "json"}`（Schema 无 `max_bytes`）。
