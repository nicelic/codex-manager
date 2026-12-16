二、 源码精读中枢 (`read` [7])
> 容器、标量底线与防脱敏硬锁：
> 1. 平铺门面，严禁外包 `"arguments"`；省略 `operation` 按 `target` 推断（`file`/`source`/`symbols`/`artifact`，否则 `source`），但仍须显式传 `operation`。
> 2. 已拿到完整 `<repo>/path::Symbol` ID 后优先用 `read.symbols`（常规批量 `2~6` 个，52 KB 上限内单批 `<=12` 个）或 `read.source`（单个）；短名歧义会报 `symbol shorthand "..." is ambiguous`。注意 `read.history` 不做短名解析。
> 3. 绝对禁止折叠：`read.file` / `read.source` / `read.editing_context` 必须显式保持 `"compress_bodies": false`！
> 4. **标量底线提醒**：`output.max_bytes` 只裁剪顶层数组字段（如 `omissions`/`dependents`），**绝不截断 `read.file` 的 `content` 或 `read.source` 的 `source` 标量正文**；正文控在 52 KB 内必须靠 `read.file` 的 `options.limit`（及超长单行/压缩文件时的 `options.max_chars: 49000`），超 350 行单函数改用 `read.file` 分片读取。
> 5. **高频误传警示**：7 项中**仅 `summary` 允许 `options.repo`**（`file`/`source`/`symbols` 等其余 6 项传 `repo` 直接报 `invalid_argument`）、**仅 `file` 允许 `options.new_user_task`**；`summary` 对无定义符号的文件会报 `file_not_indexed`，遇之立即改用 `read.file` 勿重试；`editing_context` 只接受 `target.file` 或 `target.symbol`（禁传 `target.symbols`）。
> 6. **防盲读与禁 0 红线**：读代码优先 `read.summary` → `read.source`/`read.symbols`；必须用 `read.file` 时首跳用常规档 `limit: 50~80`，**严禁传 `limit: 0`（会直接读至 EOF）或 `max_bytes: 0`**。
4. `read` — 源码与文件精读（平铺门面，共 7 个操作）
完整基准调用模板（工具：`read`）：
  分片精读文件原文：{"operation":"file","target":{"file":"my-app/src/main.rs"},"options":{"offset":1,"limit":60},"context":{"compress_bodies":false},"output":{"max_bytes":52000}}
  精读单个符号源码：{"operation":"source","target":{"symbol":"my-app/src/main.rs::main"},"context":{"compress_bodies":false,"context_lines":3},"output":{"format":"json","max_bytes":52000}}
  批量精读多个符号：{"operation":"symbols","target":{"symbols":["my-app/src/main.rs::main","my-app/src/lib.rs::init"]},"options":{"include_source":true},"context":{"context_lines":3},"output":{"format":"json","max_bytes":52000}}
  获取文件符号大纲：{"operation":"summary","target":{"file":"my-app/src/main.rs"},"options":{"repo":"my-app"},"output":{"format":"json","max_bytes":52000}}
  改前文件编辑上下文：{"operation":"editing_context","target":{"file":"my-app/src/main.rs"},"context":{"compress_bodies":false},"output":{"format":"json","max_bytes":52000}}
  会话符号修改历史：{"operation":"history","target":{"symbol":"my-app/src/main.rs::main"}}
  知识资产全文精读：{"operation":"artifact","target":{"artifact":"artifact::docs/schema.sql"},"output":{"format":"json"}}
`operation` 位置可选参数（全部 7 个）：
  `"file"`：按行号切片读取文件原文（支持磁盘及已安装 skill 文件，自动解码 UTF-16，附 `dependents` 与 `etag`；静态 Schema 未声明 `output.format`，按基准模板省略即可）。
  `"source"`：精读单个符号（函数/方法/类型）的完整未折叠源码与签名（读取前自动核对最新文件状态、支持 UTF-16 解码；若目标符号刚被尚未发布的挂起编辑移除，会返回结构化错误 `error_code: "symbol_not_found"` 与 `reason: "removed by pending edit"`，勿死循环重试；别名 `symbol`/`symbol_source`/`get_symbol_source` 也会路由至此，请统一写 `"source"`；配 `target.symbols` 自动转 `symbols`、配 `target.file` 自动转 `file`）。
  `"symbols"`：批量精读多个符号的签名、源码（默认注入 `include_source: true`）与 1 跳调用者/被调用者样本（仅函数/方法，`callers`/`callees` 各上限 10 条带 `_truncated` 标志；常规一次 `2~6` 个，52 KB 上限内单批 `<=12` 个；配 `target.symbol` 自动转 `source`、配 `target.file` 自动转 `file`）。读取前自动核对最新文件状态（文件待发布时标注 `source_state: "pending"` 并跳过已删符号），且默认对配置/密钥类源码执行脱敏（需明文时传 `options.allow_secrets: true`）。
  `"summary"`：获取文件内定义的所有符号结构大纲（剔除文件自身与导入节点，读取前自动核对最新文件状态，附 `dependents` 与 `etag`；无定义符号的已索引文件返回 `file_not_indexed` 引导，直接转 `read.file` 勿重试；`read` 中唯一允许域过滤器的操作）。
  `"editing_context"`：改码前单次装配目标文件的定义、导入、`called_by`（跨文件硬上限 20）与 `calls`（跨文件硬上限 20），读取前自动核对最新文件状态；仅 `compress_bodies: true` 时附加 `source_compressed`。
  `"history"`：查询当前 Gortex 会话内已修改符号的计次、变动轨迹与 `churning` 标记（修改 `>=3` 次为 `true`；查 Git 行级历史请直接用原生 `git` 命令）。
  `"artifact"`：读取 `.gortex.yaml::artifacts` 登记的非代码知识资产元数据、引用符号与正文（单文件上限 64 KiB，超出置 `content_truncated: true`）。
其他参数位置逐项说明：
  `target` 位置（严格单属性）：
    `file`、`summary`：必填 `{"file": "<repo>/path/to/file"}`。
    `source`：必填 `{"symbol": "<repo>/path::Symbol"}`（支持无歧义短名解析）。
    `symbols`：必填 `{"symbols": ["<repo>/path::Sym1", ...]}`（严禁传空数组 `[]`，逐项走短名解析；勿传逗号串以防泛型逗号误切；传单个 `{"symbol": "..."}` 会被服务端归一化为 `source`）。
    `editing_context`：必填 `{"file": "<repo>/..."}` 或 `{"symbol": "<repo>/...::Sym"}`（严禁传 `symbols`；传 `target.symbol` 会解析为所属文件，实际返回**整个文件**的编辑上下文）。
    `history`：已知目标必传 `{"symbol": "<repo>/...::Sym"}`（不走短名解析，必传 `file::Symbol` ID）；仅确需全局盘点时才省略 `target`（无 `limit`/`repo` 过滤，长会话直接裸调极易触发 40 KB 截断与落盘，省略时须配 `output: {"format":"json","max_bytes":52000}`）。
    `artifact`：必填 `{"artifact": "artifact::<path>"}`（或省略 `target` 改传 `options.path`）。
  `context` 位置：
    `"compress_bodies"`（布尔，必须显式传 `false`）：适用于 `file`、`source`、`editing_context`；绝对禁止设为 `true`。
    `"context_lines"`（整数，默认 `3`，常规 `2~5`）：适用于 `source`、`symbols`（仅 `include_source: true` 生效），在符号首尾额外附带的上下文行数。
    `"max_lines"`（整数，默认 `0`）：`file`、`source` 虽有此键，但准备读完整代码或改代码时省略不传（亦勿显式传 `0`）。
  `options` 位置（含严格的 `repo` 与 `new_user_task` 禁传边界）：
    域选择器（仅 `summary` 允许！）：`summary` 支持 `repo`（支持 `"*"`）、`project`、`scope`、`workspace`、`ref`（多仓查非当前主工程文件必传 `options.repo`；显式传 `repo`/`project`/`ref` 时 `scope` 失效）；其余 6 个操作（`file`/`source`/`symbols`/`editing_context`/`history`/`artifact`）严禁传入 `repo`/`project`/`workspace`/`scope` 等仓选键！
    `"new_user_task"`（布尔）：仅 `read.file` 合法（仅新用户问题首次调用传 `true`）；其余 6 项严禁传！
    `file` 专属：必传 `offset`（1 基起始行号，`offset > total_lines` 返回空内容不报错）+ `limit`（常规 `50~80`，中文/长行/配置收紧至 `40~60`；仅经 `summary` 确认连续区间时，52 KB 上限内普通源码 `<=350`、中文/长行 `<=200`；**严禁传 `0`，否则直接读至 EOF**）（注：服务端另兼容 `start_line`/`start` + `end_line`/`end` 且会覆盖 `offset`/`limit`，以及 `window` 对象（含可选键 `offset`、`limit`、`line`）或单独 `line`，但规范统一用 `offset` + `limit`）；可选 `allow_secrets`（布尔，读 `.env`/`.yaml`/`.yml`/`.toml`/`.ini`/`.cfg`/`.conf`/`.properties` 及 `Dockerfile`/`Makefile`/`.gitignore`/`.dockerignore` 明文及开启 `physical_evidence: true` 时必须设 `true`）、`physical_evidence`（布尔，对含敏文件按**整盘原文件**判定，即使切片未含敏感行未传 `allow_secrets: true` 亦报错；窗口/压缩/脱敏/UTF-16/`max_chars` 均令 `same_buffer_as_content: false`）、`digest`（仅 `"sha256"`，**必与 `physical_evidence: true` 同传**，单传报错）、`max_chars`（按 UTF-8 字节边界真实截断 `content`，单行超长/压缩文件兜底必传 `"max_chars": 49000` 守住 52 KB）、`if_none_match`（ETag）、`keep` / `fidelity_globs`（硬上限 8192 B、64 条、单 glob 1024 B/64 段，超限即便 `compress_bodies: false` 亦报错；无折叠原则下不传）。
    `source` 专属：`allow_secrets`（布尔，默认 `false`）、`if_none_match`。
    `symbols` 专属：`include_source`（默认 `true`，必须保持 `true`）、`allow_secrets`（布尔，默认 `false`；读 `.env`/配置类符号明文时传 `true`）、`if_none_match`。
    `summary` 专属：`max_tokens`（3.5 字节/Token，与 `max_bytes` 取更严者；按需 `<=14800`，禁传 `0`）、`if_none_match`。
    `editing_context` 专属：`max_tokens`（3.5 字节/Token；按需 `<=14800`，禁传 `0`）、`if_none_match`、`keep`（逗号串，仅 `compress_bodies: true` 生效）、`fidelity_globs`（同 `file` 规则，编辑前禁传省略）、`detail`（单选 `"full"` 或 `"brief"`，**源码死参，当前实现未读取无效果**）。
    `artifact` 专属：`path`（当省略 `target` 时使用，支持精确路径或 `/<path>` 后缀）。
  `output` 位置：
    `file`：传 `{"max_bytes": 52000}`（静态 Schema 未声明 `format`，按基准模板省略即可；若确需保证返回合法 JSON 传 `{"format": "json"}` 运行时亦兼容；注意 `max_bytes` 仅裁 `omissions`/`dependents`，不截断 `content` 正文，**严禁传 `0`**）。
    `source`、`symbols`、`summary`、`editing_context`：`{"format": "json", "max_bytes": 52000}`（**严禁传 `0` 取消上限**，`summary` 禁传 `compact: true`；注意 `source` 的 `max_bytes` 同样不截断 `source` 标量正文）。
    `artifact`：`{"format": "json"}`（静态 Schema 无 `max_bytes`，仅 `json`/`toon` 无 `gcx`；运行时传入 `max_bytes`/`fields`/`max_tokens` 仍可生效，若传亦限 `52000`/`<=14800`，禁传 `0`）。
    `history`：传 `target.symbol` 时可省略 `output` 或 `{"compact": false}`；省略 `target` 查整会话列表时建议主动传 `{"format": "json", "max_bytes": 52000}`（静态 Schema 未声明 `format`/`max_bytes` 但运行时 `format`/`fields`/`max_bytes`/`max_tokens` 仍可生效，若传亦限 `52000`/`<=14800`，禁传 `0`）。
