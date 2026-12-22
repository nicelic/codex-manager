## 六、 关系网络中枢 (`relations` [11])
> 核心门禁与高危纠偏：
> 1. 改公共函数/类型签名前必先 `callers` 或 `usages`；查向下依赖唯一合法操作名为 `dependencies`（严禁自创 `callees`）；查引用用 `usages`/`references`（严禁写 `instantiations`）。
> 2. **`target.file` 必拒纠偏（`dependencies`/`dependents`）**：尽管通用描述提及文件，这几项仅接受 `target.symbol`，传 `target.file` 会直接报 `unsupported_target` 拒收！查文件依赖必须将文件节点 ID 放进 `target.symbol`。
> 3. **易错格式纠偏（`relations.import_path`）**：服务端按最后一个 `.` 拆分包名与裸符号名后再查找，**`target.symbol` 必须传裸符号名（如 `"Client"`）或包限定名（如 `"graph.Node"`）**——严禁传 `<repo>/file::Symbol`（含 `.rs::` 会被拆成无效前缀而报找不到）！
> 4. **参数与写后新鲜度纠偏**：`relations.cluster` **不支持** `min_tier` 与 `include_speculative`（仅前 7 项支持）；`relations.declaration` 支持 `json`/`toon`（无 `gcx`），且 `options.path_prefix` 存在分裂行为（`regex: false` 多仓须带 `<repo>/`，`regex: true` 为单仓相对前缀）。**若刚通过 `edit` 修改过源码且紧接查调用方/依赖/引用，须在顶层附带 `"require_fresh": true`、`"freshness_scope": "relations"` 与绝对 RFC3339 时间 `"wait_deadline"`，避免读到后台追平前的旧关系。**
> 5. **52 KB 控量与禁 0 红线**：图关系单条体积较大，首跳一律用常规档（`20~40`）配合 `exclude_tests: true` / `min_tier` 降噪；**全操作严禁传 `0`**（`usages` 传 `limit: 0` 会禁用截断返回全量，亦严禁 `max_bytes: 0`）；前 8 项显式传 `"max_bytes": 52000`。
### 9. `relations` — 符号调用、依赖与继承关系查询（平铺门面，共 11 个操作）
完整基准调用模板（工具：`relations`）：
  查调用方：{"operation":"callers","target":{"symbol":"my-app/src/mod.rs::init"},"options":{"limit":30,"exclude_tests":true},"output":{"format":"json","max_bytes":52000}}
  查向下依赖：{"operation":"dependencies","target":{"symbol":"my-app/src/mod.rs::init"},"options":{"depth":2,"limit":30},"output":{"format":"json","max_bytes":52000}}
  查全部使用点：{"operation":"usages","target":{"symbol":"my-app/src/mod.rs::Client"},"options":{"exclude_tests":true,"limit":30},"output":{"format":"json","max_bytes":52000}}
  查引用综合判定：{"operation":"references","target":{"symbol":"my-app/src/mod.rs::Client"},"options":{"exclude_tests":true,"evidence_limit":25},"output":{"format":"json"}}
  查声明点（多仓 `regex: false` 时 `path_prefix` 须含 `<repo>/`）：{"operation":"declaration","target":{"query":"validateToken("},"options":{"path_prefix":"my-app/internal/","regex":false,"limit":15},"output":{"format":"json"}}
  查导入路径（`target.symbol` 须为裸名或 `pkg.Sym`，禁传 `file::Sym`）：{"operation":"import_path","target":{"symbol":"Client"},"options":{"path":"my-app/src/handler.rs"}}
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
    `callers`、`dependencies`、`usages`、`implementations`、`overrides`、`hierarchy`、`dependents`、`cluster`：必填 `{"symbol": "<repo>/path::Symbol"}`（严禁传 `target.file`，查文件依赖须把文件节点 ID 放进 `target.symbol`）。
    `import_path`：必填 `{"symbol": "<裸符号名或pkg.Sym>"}`（门面降级为 `name`，严禁传 `<repo>/file::Symbol`！）。
    `references`：可选 `{"symbol": "<repo>/path::Symbol"}`（省略时必填 `options.name`）。
    `declaration`：必填 `{"query": "使用点代码片段"}`（门面降级为 `use_site`）。
  `options` 位置：
    域选择器：
      前 8 项（`callers`、`dependencies`、`usages`、`implementations`、`overrides`、`hierarchy`、`dependents`、`cluster`）允许 `repo`、`project`、`scope`、`workspace`、`ref`；
      后 3 项（`references`、`declaration`、`import_path`）严禁传入 `repo`/`project`/`workspace`/`scope` 等仓选键！
    置信度过滤（精确区分 `cluster`）：
      `min_tier`（可信度降序：`"lsp_resolved"` > `"lsp_dispatch"` > `"ast_resolved"` > `"ast_inferred"` > `"text_matched"`）：`callers`、`dependencies`、`usages`、`implementations`、`overrides`、`hierarchy`、`dependents`、`references`（共 8 项，**不含 `cluster`**）支持。
      `include_speculative`（布尔）：`callers`、`dependencies`、`usages`、`implementations`、`overrides`、`hierarchy`、`dependents`（共 7 项，**不含 `cluster` 与 `references`**）支持。
    `exclude_tests`（布尔）：仅 `callers`、`usages`、`references` 支持（`dependencies`、`dependents` 不支持！）。
    `callers` / `dependencies`：`depth`（默认 `2`，常规 `1~3`，`<=4`）、`limit`（默认 `50`，常规 `20~40`，52 KB 上限 `<=90`，严禁传 `0`）。
    `usages`：`context`（单选，可选值：`"parameter_type"`、`"return_type"`、`"field"`、`"value"`、`"type"`、`"attribute"`、`"generic_arg"`、`"call"`、`"import"`）、`flavor`（逗号串，含 `"component"`）、`return_usage`（单选，可选值：`"discarded"`、`"assigned"`、`"partially_ignored"`、`"returned"`、`"goroutine"`、`"deferred"`、`"argument"`、`"condition"`）、`group_by`（`"file"`）、`limit`（默认 `50`，常规 `20~40`，52 KB 上限 `<=75`，**严禁传 `0`（服务端 `0` 不设上限）**）、`max_tokens`（按需 `<=14800`，禁传 `0`）。
    `overrides`：`direction`（单选：`"children"` 默认、`"parents"`）。
    `hierarchy`：`direction`（单选：`"both"` 默认、`"up"`、`"down"`）、`depth`（默认 `5`，常规 `2~5`，上限 `<=8`，硬上限 `64` 禁顶格填）、`include_methods`（布尔）。
    `dependents`：`depth`（默认 `3`，常规 `2~3`，`<=4`）、`limit`（默认 `50`，常规 `20~40`，52 KB 上限 `<=90`，严禁传 `0`）。
    `cluster`：`radius`（默认 `2`，常规 `1~2`，`<=3`）、`limit`（默认 `50`，常规 `20~40`，52 KB 上限 `<=90`，严禁传 `0`）。
    `references`：`name`（符号名，省略 `target` 时必填）、`evidence_limit`（默认 `50`，常规 `20~40`，52 KB 上限 `<=90`，严禁传 `0`）。
    `declaration`：`kind`（逗号分隔声明节点类型）、`limit`（默认 `20`，常规 `10~25`，52 KB 上限 `<=100`，服务端硬上限 `1000` 禁日常使用，严禁传 `0`）、`regex`（布尔，默认 `false`）、`path_prefix`（`regex: false` 时多仓须带 `<repo>/` 前缀，`regex: true` 时按单仓相对前缀匹配）。
    `import_path`：必填 `path`（目标使用文件路径，多仓推荐 `<repo>/path/to/file`）。
  `output` 位置：
    前 8 项：`{"format": "json", "max_bytes": 52000}`（**严禁传 `0` 取消上限**；其中 `callers`/`dependencies`/`dependents`/`usages`/`cluster` 声明 `compact`，按规范禁传 `compact: true`）；
    `references`、`declaration`：`{"format": "json"}`（Schema 无 `max_bytes`；`declaration` 底层支持 `json`/`toon` 无 `gcx`）；
    `import_path`：不传 `output`。