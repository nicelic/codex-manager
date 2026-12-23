## VII. Trace hub (`trace` [7])
> Source boundaries and same-origin bug reminders:
> 1. `trace.flow`, `trace.taint`, and `trace.path` calculate from the committed base graph (they do not include unsaved edit buffers; if calling `path`/`call_chain` immediately after an `edit` write, add top-level `"require_fresh": true`, `"freshness_scope": "relations"`, and an absolute RFC3339 `"wait_deadline"`).
> 2. `trace.cfg` supports only `function`/`method` and is limited to **7 languages** (`go, python, javascript, typescript, java, rust, ruby`); do not call it for other languages.
> 3. The `trace.graph` DSL has at most 5 pipeline stages. `path=<prefix>` matches the graph storage path prefix directly (**multi-repository mode requires the `<repo>/` prefix**!).
> 4. **False `accepted_by` error warning**: when `target.file` is passed by mistake, the server error may falsely list `flow`/`path`/`taint` in `accepted_by` as supported operations — no `trace` operation accepts `target.file`; pass `symbol` or `query` strictly according to the endpoint type below.
> 5. **52 KB budget and zero prohibition**: tracing can grow through combinations. Use normal first-hop limits (`taint: 10~20`, `call_chain: 20~40`, `graph: 25~50`, `walk.token_budget: 3000~6000`); pass `"max_bytes": 52000` explicitly for the first 5 operations; never set `limit`/`max_bytes`/`token_budget`/`max_tokens` to `0`.
### 10. `trace` — cross-function path, data-flow, taint, and control-flow tracing (flat facade, 7 operations)
Complete baseline templates (tool: `trace`):
  Two-endpoint call path: {"operation":"path","target":{"symbol":"my-app/src/a.rs::fn1"},"to":{"symbol":"my-app/src/b.rs::fn2"},"options":{"max_depth":24,"k":1},"output":{"format":"json","max_bytes":52000}}
  Two-endpoint data flow: {"operation":"flow","target":{"symbol":"my-app/src/a.rs::fn1"},"to":{"symbol":"my-app/src/b.rs::fn2"},"options":{"max_depth":8,"max_paths":10},"output":{"format":"json","max_bytes":52000}}
  Taint tracing: {"operation":"taint","target":{"query":"os.Getenv"},"to":{"query":"db.Exec"},"options":{"max_depth":8,"limit":15},"output":{"format":"json","max_bytes":52000}}
  Function control-flow graph: {"operation":"cfg","target":{"symbol":"my-app/src/a.rs::fn1"},"options":{"mermaid":false},"output":{"format":"json","max_bytes":52000}}
  Call-chain expansion: {"operation":"call_chain","target":{"symbol":"my-app/src/a.rs::fn1"},"options":{"depth":4,"limit":30},"output":{"format":"json","max_bytes":52000}}
  Budget-controlled graph walk: {"operation":"walk","target":{"symbol":"my-app/src/a.rs::fn1"},"options":{"edge_kinds":"calls,references","direction":"out","max_depth":8,"token_budget":4000,"repo":"my-app"},"output":{"format":"json"}}
  Graph query DSL (multi-repository `path=` must include `<repo>/`): {"operation":"graph","options":{"query":"nodes kind=interface | traverse implements in | filter path=my-app/internal/mcp/","limit":35},"output":{"format":"json"}}
`operation` options (all 7):
  `"path"`: bidirectional BFS for the shortest/K-shortest call path from `target` to `to`; returns a structured diagnostic when unreachable (two endpoints).
  `"flow"`: traces interprocedural data-flow paths from `target` to `to` (value flow, argument passing, return destinations; two endpoints; base graph scope).
  `"taint"`: scans taint propagation paths from an input source pattern `target` to a dangerous sink pattern `to` (two endpoints; base graph scope).
  `"cfg"`: extracts an intraprocedural control-flow graph for one function/method (basic blocks, labeled edges, reaching-definition def→use chains, optional Mermaid; one endpoint; 7 languages only).
  `"call_chain"`: expands several call-chain levels and line numbers forward from the target symbol (one endpoint; omitted `operation` routes here by default).
  `"walk"`: performs a token-budgeted BFS graph walk from a start symbol using custom edge kinds and direction (one endpoint).
  `"graph"`: executes the Gortex read-only graph query DSL (no endpoints; at most 5 pipeline stages).
Other parameter positions:
  `target` and `to` (strictly one property; the whole facade forbids `target.file`):
    `path`, `flow`: required `target: {"symbol":"<start ID>"}` + `to: {"symbol":"<end ID>"}`.
    `taint`: required `target: {"query":"source pattern"}` + `to: {"query":"sink pattern"}` (use `query`; pattern syntax: bare word = case-insensitive substring of a symbol name, `exact:Foo` = exact name, `path:dir/` = path prefix, `kind:method` = node type; combine with spaces).
    `cfg`, `call_chain`, `walk`: required `target: {"symbol":"symbol ID"}`; `to` is forbidden.
    `graph`: both `target` and `to` are forbidden.
  `options`:
    Domain selectors: only `call_chain` and `walk` allow `repo`, `project`, `scope`, `workspace`, `ref`; the other 5 (`path`/`flow`/`taint`/`cfg`/`graph`) forbid `repo`/`project`/`workspace`/`scope` and other repository selectors.
    `path`: `max_depth` (default `24`, normal `12~24`), `k` (default `1`, normal `1~3`, `<=5`), `include_references` (boolean, default `true`), `max_frontier` (default `25`, do not increase casually), `min_tier`.
    `flow`: `max_depth` (default `8`, normal `4~8`), `max_paths` (default `10`, normal `5~10`, 52 KB upper bound `<=25`, never `0`), `min_tier`.
    `taint`: `max_depth` (default `8`, normal `4~8`), `limit` (default `20`, normal `10~20`, 52 KB upper bound `<=50`, never `0`), `min_tier`.
    `cfg`: `mermaid` (boolean, default `false`).
    `call_chain`: `depth` (default `4`, normal `2~4`), `limit` (default `50`, normal `20~40`, 52 KB upper bound `<=80`, never `0`), `max_tokens` (as needed `<=14800`, never `0`), `min_tier`, `include_speculative` (boolean).
    `walk`: `edge_kinds` (comma string, default `"calls"`), `direction` (one of `"out"` default, `"in"`, `"both"`), `max_depth` (default `8`, normal `4~8`), `token_budget` (default `6000`, normal `3000~6000`, 52 KB upper bound `<=14800`, never `0`), `community` (community ID or label).
    `graph`: required `query` (separate pipeline stages with `|`, at most 5 stages: `nodes` may have zero or more filters, `traverse <edge type> <direction>` accepts `out`/`in`/`both`, and `filter` must have at least one filter; filters support `kind=<kind>`, `name~<regex>`, `path=<prefix>` which requires `<repo>/` in multi-repository mode, and `lang=<lang>`), optional `limit` (default `100`, normal `25~50`, 52 KB upper bound `<=100`, server hard limit `1000` should not be used in daily work, never `0`).
  `output`:
    `path`, `flow`, `taint`, `cfg`, `call_chain`: {"format":"json","max_bytes":52000} (**never pass `0` to remove the limit**; `call_chain` forbids `compact: true`).
    `walk`, `graph`: {"format":"json"} (the Schema has no `max_bytes`).
