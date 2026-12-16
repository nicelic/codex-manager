## 三（续）、 语义级重构与 LSP 修复 (`refactor` [6])
### 6. `refactor` — 语义级重构与 LSP 自动修复（平铺门面，共 6 个操作；省略 `operation` 默认 `"rename"` 写盘，务必显式传 `operation`！）
> 分层与高危纠偏提醒：
> 1. **主力跨语言重构（`rename`、`delete`）与挂起编辑保护**：改前先用 `relations.callers`/`usages` 核对范围；**`refactor.delete` 的 `dry_run` 服务端默认是 `true`**（与 `rename`/`move`/`inline` 默认 `false` 不同！），高扇入符号删除建议先 `dry_run: true` 或 `cascade: "preview"` 预览，真正删除必须显式传 `"dry_run": false`！若目标文件刚被 `edit` 写入但后台索引尚未发布完成，调用 `rename` / `delete` / `inline` 会安全拒写并返回可重试错误 `symbol_edit_pending`（`delete` 亦会拦住未落库编辑新增的临时引用）；紧跟改码后调用时请在顶层附 `"require_fresh": true`、`"freshness_scope": "relations"` 与绝对 RFC3339 时间 `"wait_deadline"`（或稍等再重试）。
> 2. **受限操作（按环境与语种准入，不满足禁盲调）**：
>    - `fix_all` 与 `apply_code_action` 强依赖对应语言 LSP 就绪且**直接写盘无 `dry_run`**（行列号均为 **0-based**）；**一旦遇 `no_lsp_for`，同会话对同语言立即熔断**、改走原生编译检查 + `edit.file`，禁止重试！（且 `apply_code_action` 依赖 `change.code_actions` 提供的 `index`）。
>    - `move` 与 `inline` 当前**仅支持 Go 语言**（非 Go 仓库严禁调用，必报错）。
完整基准调用模板（工具：`refactor`）：
  全局重命名（主力）：{"operation":"rename","target":{"symbol":"my-app/src/a.rs::old_fn"},"new_name":"new_fn","dry_run":false}
  安全级联删除（主力，实删必传 `dry_run: false`）：{"operation":"delete","target":{"symbol":"my-app/src/a.rs::dead_fn"},"options":{"cascade":"apply"},"dry_run":false,"output":{"format":"json"}}
  LSP 一键自动修复（受限，需 LSP）：{"operation":"fix_all","target":{"file":"my-app/src/a.rs"},"options":{"repo":"my-app"}}
  应用单个 LSP CodeAction（受限，需 LSP）：{"operation":"apply_code_action","target":{"file":"my-app/src/a.rs"},"options":{"index":0,"start_line":10,"start_char":0,"end_line":11,"end_char":0,"repo":"my-app"}}
  搬移符号（受限，仅 Go）：{"operation":"move","target":{"symbol":"my-app/pkg/a.go::Helper"},"destination":"my-app/pkg/b.go","dry_run":false}
  内联函数（受限，仅 Go）：{"operation":"inline","target":{"symbol":"my-app/pkg/a.go::GetVal"},"options":{"delete_after":true},"dry_run":false}
`operation` 位置可选参数（全部 6 个）：
  `"rename"`（主力）：全仓拓扑协同重命名（重写定义、跨文件调用点/引用、接收器及嵌入旧名的测试函数名；带写前语法预检查，默认 `dry_run: false`）。
  `"delete"`（主力）：符号安全删除与可选级联清理（删除符号体及前导文档注释；有入边引用时默认拒绝，除非 `force: true` 或 `propagate: true`；默认 `dry_run: true`）。
  `"fix_all"`（受限）：循环收敛应用 LSP 自动修复诊断（直接写盘，无 `dry_run`，需 LSP 就绪，遇 `no_lsp_for` 即熔断）。
  `"apply_code_action"`（受限）：按 `change.code_actions` 返回的 `index` 应用单个 LSP CodeAction（直接写盘，无 `dry_run`，须复传同一 `start_line`/`start_char`/`end_line`/`end_char`/`only` 元组，遇 `no_lsp_for` 即熔断）。
  `"move"`（受限，仅 Go）：将函数/方法/类型/接口/变量/常量搬移至目标文件/包并自动重写跨包引用与导入。
  `"inline"`（受限，仅 Go）：将单语句/单表达式且至多 1 返回值的简单函数内联至所有调用点（含 `defer`/`go`/闭包/多返回值或实参有调用副作用时拒绝）。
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
    `delete` 专属：`cascade`（单选，可选值：`"off"` 默认、`"preview"`、`"apply"`，计算/删除传递孤儿闭包）、`cascade_into_tests`（布尔，默认 `false`）、`force`（布尔，默认 `false`，绕过引用检查）、`propagate`（布尔，默认 `false`，生成/执行调用点自动清理补丁）。
    `fix_all` 专属：`kinds`（默认 `"quickfix,source.organizeImports"`）、`diagnostic_timeout_ms`（默认 `5000`）、`max_actions_per_iter`（默认 `50`，常规 `20~50`，禁填过大值或 `0`）、`max_iterations`（默认 `5`，常规 `3~5`，禁传 `0`）。
    `apply_code_action` 专属：必填 `index`（整数，来自 `change.code_actions`）、可选 `start_line`/`start_char`/`end_line`/`end_char`（均 0-based）、`only`（逗号分隔 CodeAction 种类）。
    `move` 专属：`target_package`（字符串，目标目录为空新包时覆写包名）。
    `inline` 专属：`delete_after`（布尔，默认 `true`，内联后是否删除原定义）。
  `output` 位置：
    `delete` 静态声明 `{"format": "json"}`（无 `max_bytes`）；其余 5 个操作按基准模板省略 `output`。
