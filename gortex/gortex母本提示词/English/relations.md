## VI. Relation graph hub (`relations` [11])
> Core gates and high-risk corrections:
> 1. Before changing a public function/type signature, first run `callers` or `usages`; the only valid operation for downward dependencies is `dependencies` (never invent `callees`); use `usages`/`references` for references (never write `instantiations`).
> 2. **`target.file` must be rejected (`dependencies`/`dependents`)**: although generic descriptions mention files, these operations accept only `target.symbol`; passing `target.file` returns `unsupported_target`. To inspect file dependencies, put the file node ID in `target.symbol`.
> 3. **Format correction (`relations.import_path`)**: the server splits the package name and bare symbol name at the last `.` before lookup. **`target.symbol` must be a bare symbol name (for example `"Client"`) or a package-qualified name (for example `"graph.Node"`)** — never pass `<repo>/file::Symbol` (the `.rs::` part is split into an invalid prefix and returns not found).
> 4. **Parameter and post-write freshness correction**: `relations.cluster` does **not** support `min_tier` or `include_speculative` (only the first 7 operations do); `relations.declaration` supports `json`/`toon` (no `gcx`), and `options.path_prefix` has split behavior (`regex: false` requires `<repo>/` in multi-repository mode, while `regex: true` uses a repository-relative prefix). **If source was just changed through `edit` and callers/dependencies/references are queried immediately, add top-level `"require_fresh": true`, `"freshness_scope": "relations"`, and an absolute RFC3339 `"wait_deadline"` so the query does not read stale relationships.**
> 5. **52 KB budget and zero prohibition**: relation records can be large. Use normal first-hop values (`20~40`) together with `exclude_tests: true`/`min_tier` to reduce noise; **never pass `0` for any operation** (`usages` with `limit: 0` disables truncation and returns everything; `max_bytes: 0` is also forbidden); pass `"max_bytes": 52000` explicitly for the first 8 operations.
### 9. `relations` — symbol callers, dependencies, and inheritance queries (flat facade, 11 operations)
Complete baseline templates (tool: `relations`):
  Query callers: {"operation":"callers","target":{"symbol":"my-app/src/mod.rs::init"},"options":{"limit":30,"exclude_tests":true},"output":{"format":"json","max_bytes":52000}}
  Query downward dependencies: {"operation":"dependencies","target":{"symbol":"my-app/src/mod.rs::init"},"options":{"depth":2,"limit":30},"output":{"format":"json","max_bytes":52000}}
  Query all usages: {"operation":"usages","target":{"symbol":"my-app/src/mod.rs::Client"},"options":{"exclude_tests":true,"limit":30},"output":{"format":"json","max_bytes":52000}}
  Combined reference decision: {"operation":"references","target":{"symbol":"my-app/src/mod.rs::Client"},"options":{"exclude_tests":true,"evidence_limit":25},"output":{"format":"json"}}
  Query declarations (multi-repository `regex: false` requires `path_prefix` with `<repo>/`): {"operation":"declaration","target":{"query":"validateToken("},"options":{"path_prefix":"my-app/internal/","regex":false,"limit":15},"output":{"format":"json"}}
  Query import path (`target.symbol` must be bare or `pkg.Sym`; `file::Sym` is forbidden): {"operation":"import_path","target":{"symbol":"Client"},"options":{"path":"my-app/src/handler.rs"}}
`operation` options (all 11):
  `"callers"`: query who calls the target symbol.
  `"dependencies"`: query which imports, calls, and types the target symbol (or file node ID) depends on (the only valid name; do not write `callees`).
  `"usages"`: find all locations where a symbol is used by context (parameter type, return value, field, generic, call, import, and so on) (omitting `operation` routes here by default).
  `"implementations"`: find concrete types and methods implementing an interface/abstract class.
  `"overrides"`: find overriding child methods or overridden parent methods.
  `"hierarchy"`: query the complete inheritance/override tree of a class/interface/method (upward/downward/both directions).
  `"dependents"`: multi-hop impact query (which symbols directly or indirectly depend on the target symbol; `target.file` is unsupported).
  `"cluster"`: extract a local interaction subgraph within a chosen radius around the target symbol (**does not support `min_tier`/`include_speculative`**).
  `"references"`: combine incoming edges, same-name symbols, and imported files to decide whether a symbol is used (use `options.name` for the short name of a deleted symbol).
  `"declaration"`: locate an original declaration from a code-use snippet (literal or RE2 regex).
  `"import_path"`: given a symbol to import (bare name or `pkg.Sym`) and a target file, return the correct import path and whether it is already imported.

Other parameter positions:
  `target` (strictly one property):
    `callers`, `dependencies`, `usages`, `implementations`, `overrides`, `hierarchy`, `dependents`, `cluster`: required `{"symbol":"<repo>/path::Symbol"}` (`target.file` is forbidden; for file dependencies, put the file node ID in `target.symbol`).
    `import_path`: required `{"symbol":"<bare symbol name or pkg.Sym>"}` (facade alias `name`; never pass `<repo>/file::Symbol`!).
    `references`: optional `{"symbol":"<repo>/path::Symbol"}` (when omitted, `options.name` is required).
    `declaration`: required `{"query":"code use snippet"}` (facade alias `use_site`).
  `options`:
    Domain selectors:
      The first 8 (`callers`, `dependencies`, `usages`, `implementations`, `overrides`, `hierarchy`, `dependents`, `cluster`) allow `repo`, `project`, `scope`, `workspace`, `ref`.
      The last 3 (`references`, `declaration`, `import_path`) forbid `repo`/`project`/`workspace`/`scope` and other repository selectors.
    Confidence filters (distinguish `cluster` precisely):
      `min_tier` (confidence descending: `"lsp_resolved" > "lsp_dispatch" > "ast_resolved" > "ast_inferred" > "text_matched"`): supported by `callers`, `dependencies`, `usages`, `implementations`, `overrides`, `hierarchy`, `dependents`, `references` (8 operations, **not `cluster`**).
      `include_speculative` (boolean): supported by `callers`, `dependencies`, `usages`, `implementations`, `overrides`, `hierarchy`, `dependents` (7 operations, **not `cluster` or `references`**).
    `exclude_tests` (boolean): supported only by `callers`, `usages`, `references` (`dependencies`/`dependents` do not support it!).
    `callers`/`dependencies`: `depth` (default `2`, normal `1~3`, `<=4`), `limit` (default `50`, normal `20~40`, 52 KB upper bound `<=90`, never `0`).
    `usages`: `context` (one of `"parameter_type"`, `"return_type"`, `"field"`, `"value"`, `"type"`, `"attribute"`, `"generic_arg"`, `"call"`, `"import"`), `flavor` (comma-separated, including `"component"`), `return_usage` (one of `"discarded"`, `"assigned"`, `"partially_ignored"`, `"returned"`, `"goroutine"`, `"deferred"`, `"argument"`, `"condition"`), `group_by` (`"file"`), `limit` (default `50`, normal `20~40`, 52 KB upper bound `<=75`, **never `0` (server treats 0 as unlimited)**), `max_tokens` (as needed `<=14800`, never `0`).
    `overrides`: `direction` (one of `"children"` default, `"parents"`).
    `hierarchy`: `direction` (one of `"both"` default, `"up"`, `"down"`), `depth` (default `5`, normal `2~5`, upper `<=8`, hard cap `64`, do not use the cap as daily value), `include_methods` (boolean).
    `dependents`: `depth` (default `3`, normal `2~3`, `<=4`), `limit` (default `50`, normal `20~40`, 52 KB upper bound `<=90`, never `0`).
    `cluster`: `radius` (default `2`, normal `1~2`, `<=3`), `limit` (default `50`, normal `20~40`, 52 KB upper bound `<=90`, never `0`).
    `references`: `name` (symbol name, required when `target` is omitted), `evidence_limit` (default `50`, normal `20~40`, 52 KB upper bound `<=90`, never `0`).
    `declaration`: `kind` (comma-separated declaration node types), `limit` (default `20`, normal `10~25`, 52 KB upper bound `<=100`, server hard cap `1000` should not be used in daily work, never `0`), `regex` (boolean, default `false`), `path_prefix` (`regex: false` requires the `<repo>/` prefix in multi-repository mode; `regex: true` matches a repository-relative prefix).
    `import_path`: required `path` (target use file path; multi-repository work should use `<repo>/path/to/file`).
  `output`:
    First 8: {"format":"json","max_bytes":52000} (**never pass `0` to remove the limit**; `callers`/`dependencies`/`dependents`/`usages`/`cluster` declare `compact`, and `compact: true` is forbidden).
    `references`, `declaration`: {"format":"json"} (Schema has no `max_bytes`; `declaration` supports `json`/`toon`, not `gcx`).
    `import_path`: omit `output`.
