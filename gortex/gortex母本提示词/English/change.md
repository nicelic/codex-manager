IV. Change impact checks and write receipts (`change` [8, use as needed, not after every edit])

Selection and layering gates (core principle):
- Keep responsibilities separate from native tools (do not force a `change` loop): after routine code edits, run compilation, type checks, tests, and diff checks with host commands (`cargo check` / `cargo test` / `go test` / `pytest` / `npm test` / `git diff` / `git status`); do not force `change.detect` / `change.diagnostics` / `change.tests` after every edit!
- Layered use as needed:
  - **Primary (graph-specific value, use as needed)**: ① before changing a public function/core structure, assess layered blast radius and dynamic-dispatch boundaries (`impact`); ② before changing a signature, statically verify call-site/implementation breakage and return-value use (`verify`); ③ when a whole-repository test run is too slow, statically backtrack tests affected by changed symbols (`tests`); ④ before a multi-file refactor, order edits by dependency topology (`edit_plan`).
  - **Timeout emergency**: when a write times out and you need `disk_status` and `graph_status`, query `receipt` (normally reread the file or use native `git diff`).
  - **Secondary (external prerequisites, native replacement preferred for daily work)**: `detect` (whole tracked repository `git diff` → symbol mapping only; use native `git diff` for daily checks), `diagnostics` (requires an online LSP; use native compilation checks daily), and `code_actions` (only to obtain the LSP repair-action `index` for `refactor.apply_code_action`).

Five red lines to prevent parameter errors (follow actual container boundaries; never mix by intuition):
1. Always pass `operation` explicitly: omitting it defaults to `"contract"` (not `"detect"`); always pass `operation`.
2. Match `target` and `source` to the table: `impact`/`tests`/`edit_plan` use `target` (`tests`/`edit_plan` forbid `file`; `impact` prefers `symbol`/`symbols`, and `file` is limited to source files); `verify`/`receipt`/`detect`/`diagnostics`/`code_actions` use `source` (`receipt` uses key `path`, not `file`; **`detect` supports only a whole-repository `git diff`, never pass `target`/`target.file`, and never loop per file with concurrent calls**).
3. Do not blindly retry the error's `data.accepted_by`: on `unsupported_target` from `tests` and similar operations, its `target.file` entry can be an over-broad server error hint; correct from this table instead of swapping operations by that hint.
4. Do not stuff `options.repo` or `output` in the wrong place: only `detect`/`diagnostics`/`code_actions` allow `options.repo` (`impact`/`verify` do not have an `options` container at all; `tests`/`edit_plan`/`receipt` forbid `repo`); only `impact` declares `output.format` and `output.max_bytes` in static Schema (its `limit`/`offset`/`summary_only` are also inside `output`); `tests`/`edit_plan`/`verify`/`receipt`/`diagnostics`/`code_actions` omit `output` according to the baseline templates; `detect` declares only `{"summary_only": false}` in `output`.
5. Break immediately when the environment prerequisite fails: on `no_lsp_for` from `diagnostics`/`code_actions`, stop using that language in the session and use native compilation checks; on `file_not_indexed` for a non-code file (`.toml`/`.json`/`.yaml`/`.md`) from `impact`, stop and do not retry or reindex.
6. **52 KB budget and zero prohibition**: `impact` explicitly passes `"max_bytes": 52000` and normally uses `limit 30~50` (52 KB upper bound `<=120`, **never `0`; server `<=0` disables paging**); `detect` normally uses `limit 30~50` (52 KB upper bound `<=120`, never `0`); `tests`/`edit_plan` use `depth 2~3` (`<=4`).

7. `change` — pre-change impact analysis, selective tests, and write receipts (flat facade, 8 operations; never wrap in `"arguments"`)

Core 7-operation error-proof table (match the parameter containers exactly):

| operation | layer | address container (mutually exclusive) | options and repo | output |
| :--- | :--- | :--- | :--- | :--- |
| `"impact"` | primary | `target` (one of: {"file":"<repo>/..."}, {"symbol":"<repo>/...::Sym"}, or {"symbols":["..."]}; prefer symbols, `file` only for source) | no `options` (forbidden) | {"format":"json","max_bytes":52000,"limit":40,"summary_only":false} |
| `"verify"` | primary | `source: {"changes":[{"symbol_id":"<repo>/...::Sym","new_signature":"..."}]}` | no `options` (forbidden) | omit according to baseline |
| `"tests"` | primary | `target` (one of `{"symbol":"<repo>/...::Sym"}` or `{"symbols":["..."]}`; `file` forbidden) | `{"depth": 3}` (normal `2~3`, `<=4`; `repo` forbidden) | omit according to baseline |
| `"edit_plan"` | primary | `target` (one of `{"symbol":"<repo>/...::Sym"}` or `{"symbols":["..."]}`; `file` forbidden) | `{"depth": 3}` (normal `2~3`, `<=4`; `repo` forbidden) | omit according to baseline |
| `"receipt"` | emergency | `source: {"path":"<repo>/..."}` or omit and use `options` | optional `options` keys: `transaction_id`, `mutation_id`, `receipt` (`repo` forbidden) | no `output` (omit) |
| `"detect"` | secondary | `source: {"scope":"unstaged"}` (`scope` one of `"unstaged"` default, `"staged"`, `"all"`, `"compare"`; **`target` forbidden**) | optional `options` keys: `repo`, `base_ref` (default `"main"`), `limit` (normal `30~50`, `<=120`, never `0`), `offset`, `answer_deadline` (RFC3339) | {"summary_only":false} (omit `format`/`max_bytes` as in baseline) |
| `"diagnostics"` | secondary | `source: {"file":"<repo>/..."}` | optional `options` keys: `repo`, `project`, `wait`, `timeout_ms` | no `output` (omit) |
| `"code_actions"` | secondary | `source: {"file":"<repo>/..."}` | optional `options` keys: `repo`, `project`, `start_line`, `start_char`, `end_line`, `end_char`, `only` (all 0-based) | no `output` (omit) |

Complete baseline templates (tool: `change`, copy exactly to avoid errors):
- Primary (check blast radius before editing): {"operation":"impact","target":{"symbol":"my-app/src/main.rs::main"},"output":{"format":"json","max_bytes":52000,"limit":40,"summary_only":false}}
- Primary (check signature breakage): {"operation":"verify","source":{"changes":[{"symbol_id":"my-app/src/main.rs::main","new_signature":"fn main(ctx: Ctx)"}]}}
- Primary (select tests by symbol in a large repository): {"operation":"tests","target":{"symbols":["my-app/src/main.rs::main"]},"options":{"depth":3}}
- Primary (order cross-file edits): {"operation":"edit_plan","target":{"symbols":["my-app/src/main.rs::main"]},"options":{"depth":3}}
- Emergency (check disk and graph receipt after write timeout): {"operation":"receipt","options":{"transaction_id":"batch-..."}} or {"operation":"receipt","source":{"path":"my-app/src/main.rs"}} or {"operation":"receipt","options":{"mutation_id":"mut-01"}}
- Secondary (only whole-repository Git change mapping; prefer native `git diff` daily): {"operation":"detect","source":{"scope":"unstaged"},"options":{"repo":"my-app","limit":40},"output":{"summary_only":false}}
- Secondary (only when the LSP is confirmed configured; prefer native compilation checks daily): {"operation":"diagnostics","source":{"file":"my-app/src/main.rs"},"options":{"repo":"my-app","wait":false}}
- Secondary (get LSP repair action `index` for `refactor.apply_code_action`): {"operation":"code_actions","source":{"file":"my-app/src/main.rs"},"options":{"repo":"my-app","start_line":10,"start_char":0,"end_line":11,"end_char":0}}

`operation`-specific notes (all 8):
- `"impact"`: assess the pre-change blast radius of a target symbol or source file (`d=1` must break, `d=2` may be affected, `d=3` needs tests; includes affected execution flows/communities, `test_files`, and unresolved dynamic-dispatch boundaries `lower_bound`/`boundaries`; for a file without code symbols returns `file_not_indexed` and stop, do not retry).
- `"verify"`: before changing a public interface/function signature, statically verify which call sites and interface implementations would break and classify counts by how return values are consumed (`return_usage`).
- `"tests"`: statically walk the call graph to list test files, test functions, and run commands affected by changed symbols. If the static call chain is incomplete, adds `inferred_candidates` and `inferred_run_commands` based on naming or command entry (neither proves runtime coverage; native tests still provide actual verification).
- `"edit_plan"`: order file edits by dependency topology (definition `order=0` → interface implementation/member `order=1` → cross-file callers `order=2` → final `test_after`; returns `edit_order` and `test_after`); use before cross-file editing/refactoring and consumes unpublished local updates with request-level `require_fresh` support.
- `"receipt"`: after a write timeout or stream interruption, use `options.transaction_id` (for `edit.batch`), `source.path`, `options.mutation_id`, or `options.receipt` to query read-only `disk_status` and `graph_status` (when all are omitted, returns recent records; receipts remain for 30 minutes).
- `"detect"`: inventory working-tree changes from a whole-repository `git diff` and map them to affected symbols and blast radius (no single-file `target.file` filter, unavailable outside Git or for untracked new files; multi-repository work requires `options.repo`; `options.answer_deadline` can prevent a large-repository diff from blocking until timeout).
- `"diagnostics"`: read the latest LSP diagnostics for a target file (requires the matching language LSP; otherwise returns `no_lsp_for` and you must break to native compilation checks for the session).
- `"code_actions"`: read available LSP CodeActions for a 0-based line/column range (such as `quickfix` or `source.organizeImports`) and their `index` values, for reuse by `refactor.apply_code_action` with the same coordinates and `only` tuple (requires LSP; break immediately on `no_lsp_for`).
