## 三、 修改与重构中枢 (`edit` [4] / `refactor` [主力 2 + 受限 4])
### 5. `edit` — 代码与文件修改（平铺门面，共 4 个操作；省略 `operation` 默认 `"file"` 写盘，务必显式传 `operation`！）


> 键名防串记与源码陷阱铁律：
> 1. 单发 `edit.file` / `edit.symbol`：顶层用 `match` + `replacement` + `target`（严禁写 `old_string`/`old_source`）；CRLF/LF 行尾自动容错（触发时返回 `eol_normalized: true`）。
> 2. 批量 `edit.batch`：`changes[]` 内须显式写 `op` 并用 `old_string`/`new_string`（`edit_file`）或 `old_source`/`new_source`（`edit_symbol`）；省略 `op` 仅按字段自动推断 `edit_file`/`edit_symbol`，`move_file`/`delete_file` 省略必报错；严禁写 `match`/`replacement`/`target`/`null`！
> 3. **Schema 键位修正**：`guard` 仅在 `edit.file` 声明 `expected_occurrences`；`base_sha` 在 `edit.file`/`edit.write`/`edit.symbol` 的严格 Schema 中位于 `options`（非 `guard`；`edit.write` Schema 无 `guard` 容器）。
> 4. 遇 `tool_blocked_by_mode` 先调用 `session`，入参 {"operation":"planning_mode","arguments":{"mode":"editing"}} 解锁（若遇工作流阶段锁 `tool_out_of_phase` 则调 `session.workflow` 推进或停止），禁连闪重试；UTF-16 源码文件拒改（涵盖 `edit.file`/`symbol`/`write` 覆写/`batch`）。
> 5. **改前原文、写后时序与熔断红线**：未读原文禁盲改 · 已读未变禁重读（读配置文件带 `allow_secrets: true`）；`match` 取 `3~8` 行唯一锚点（多处匹配扩至 `8~12` 行，严禁整文件贴入 `edit.file`）。**写操作默认仅等落盘及本文件视图就绪即快速返回（`ack_mode: "local"`），跨文件调用关系会在后台延迟数秒追平；若改后紧接查 `relations` / `change.impact` 或发起 `refactor.rename`/`delete`，须在后续调用顶层附 `"require_fresh": true`、`"freshness_scope": "relations"` 与绝对 RFC3339 时间 `"wait_deadline"`。** `edit.batch` 同子任务连续失败第 1 次查参数/重读对齐，第 2 次 `>=4` 项拆 `2~3` 项（原本 `2~3` 项或 `invalid_argument` 直切 `edit.file`/`symbol`），第 3 次永久转单发收口；流式超时按返回的 `transaction_id`（或预传 ID）调 `batch(status_only: true)` / `change.receipt(options.transaction_id)` 核实，或直接 `read.file`/`git diff` 核对磁盘。
完整基准调用模板（工具：`edit`）：
  单文件单点替换（含跨文件并发首选）：
    {"operation":"file","target":{"file":"my-app/src/a.rs"},"match":"old_call()","replacement":"new_call()","guard":{"expected_occurrences":1},"dry_run":false}
  原子/同文件多处批量修改：
    {"operation":"batch","changes":[{"op":"edit_file","path":"my-app/src/a.rs","old_string":"sig_v1","new_string":"sig_v2"},{"op":"edit_symbol","id":"my-app/src/b.rs::caller","old_source":"sig_v1()","new_source":"sig_v2(ctx)"}],"dry_run":false,"options":{"transaction_id":"tx-sig-01"}}
  按符号单点替换：
    {"operation":"symbol","target":{"symbol":"my-app/src/b.rs::calc"},"match":"x + 1","replacement":"x + 2","dry_run":false}
  新建文件或整文件覆写：
    {"operation":"write","target":{"file":"my-app/src/new_mod.rs"},"content":"pub fn ready() -> bool { true }\n","dry_run":false}
`operation` 位置可选参数（全部 4 个）：
  `"file"`：单文件字符串精准替换（或 `replace_all: true` 全量替换）；带写前语法预检查与 `dry_run` unified-diff 预览，并独享 `guard.expected_occurrences`，单点修改及跨不同文件独立修改首选。
  `"batch"`：跨文件强原子事务或同文件 `>= 2` 处叠加修改（支持 `edit_file`、`edit_symbol`、`move_file`、`delete_file` 混合，失败全回滚，带持久化事务回执）；内部无写前语法预检查，源码改后优先跑原生编译/类型检查（仅确认已配 LSP 时可选 `change.diagnostics`）。
  `"symbol"`：限定在单个符号源码体内精准替换 1 处（支持基于未发布缓冲直接定位并写盘；支持 `dry_run` unified-diff 预览；无写前语法预检查、`guard`、`replace_all` 与 `allow_parse_errors`）。
  `"write"`：新建文件或整文件全量覆写（带写前语法预检查）。
其他参数位置逐项说明：
  `target` 位置（严格单属性）：
    `file`、`write`：必填 `{"file": "<repo>/path/to/file"}`；
    `symbol`：必填 `{"symbol": "<repo>/path::Symbol"}`；
    `batch`：严禁传入 `target`！
  顶层编辑载荷位置：
    `match`（字符串，`file`/`symbol` 必填）：精确待替换原文片段（3~8 行唯一锚点；报多处匹配如 `matches N locations` / `appears multiple times` 时立即扩窗至 8~12 行）。
    `replacement`（字符串，`file`/`symbol` 必填）：替换后新文本。
    `content`（字符串，`write` 必填）：完整文件内容。
    `changes`（对象数组，`batch` 执行必填，仅查 `status_only` 时省略）：防超时策略推荐 2~6 项、单批上限 8 项且 `< 4 KB`，严禁含 `null` 元素，4 种合法 `op`（均须显式写 `op`；省略仅按字段推断 `edit_file`/`edit_symbol`，`move_file`/`delete_file` 省略必报错）：
      `{"op":"edit_file","path":"<repo>/...","old_string":"...","new_string":"...","replace_all":false}`（`replace_all` 可选，默认 `false`）
      `{"op":"edit_symbol","id":"<repo>/...::fn","old_source":"...","new_source":"..."}`
      `{"op":"move_file","source":"<repo>/...","destination":"<repo>/...","expected_sha256":"..."}`（`expected_sha256` 可选）
      `{"op":"delete_file","path":"<repo>/...","expected_sha256":"..."}`（`expected_sha256` 可选）
    `dry_run`（布尔）：`file`/`symbol`/`write`/`batch` 默认 `false`（建议实写均显式传 `false`）。注：`file`/`symbol`/`write` 的 `dry_run: true` 均返回 unified-diff 预览；`batch` 的 `dry_run: true` 仅返回依赖序计划与路径生命周期校验，**不检查磁盘内容里的 `old_string`/`old_source` 是否匹配**。
  `guard` 位置（严格 Schema 仅 `file` 声明）：
    `expected_occurrences`（整数，仅 `file`）：期望匹配次数（可配 `replace_all: true` 断言全量替换数；0 禁用）。
  `options` 位置（全 4 项严禁传 `repo`/`project`/`workspace`/`scope` 等仓选键！）：
    `file` 专属：`base_sha`（Git Blob SHA-1 漂移守卫）、`replace_all`（布尔，默认 `false`）、`allow_parse_errors`（布尔，跳过写前语法预检查）、`mutation_id`（幂等键）、`physical_evidence`（布尔，返回落盘后重读 SHA-256；**严禁与 `dry_run: true` 同传**，且对含敏感值的配置文件会直接拒绝，写工具无 `allow_secrets` 参数可放行）、`digest`（仅 `"sha256"`，须配 `physical_evidence: true`）。
    `symbol` 专属：`base_sha`、`mutation_id`、`physical_evidence`（同 `file`）、`digest`（严禁传 `allow_parse_errors`/`replace_all`/`guard`）。
    `write` 专属：`base_sha`、`allow_parse_errors`、`mutation_id`、`physical_evidence`（同 `file`）、`digest`。
    `batch` 专属：`options.transaction_id`（可选幂等事务 ID；省略时服务端也会自动生成并在成功响应或超时提示中返回，仅需防范整条回复彻底丢失时提前自传）、`options.status_only`（布尔，只读查事务状态时设为 `true` 并省略 `changes`，须配 `options.transaction_id`）；顶层可选 `"commit_evidence": "v1"`（按需，仅首次真实写盘成功时随响应附带文件 SHA-256 与顺序替换字节偏移证据）。
  `output` 位置：
    `batch`：推荐省略 `output`（或传 `{"compact": false}`）；绝对严禁传 `"output": null` 或 `compact: true`。
    `file`/`symbol`/`write`：按基准模板省略 `output`（静态 Schema 未声明 `format`，无需主动传入）。
