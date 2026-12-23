## III. Edit and refactor hub (`edit` [4] / `refactor` [2 primary + 4 restricted])
### 5. `edit` — code and file editing (flat facade, 4 operations; omitting `operation` defaults to the `"file"` write route, so always pass `operation` explicitly!)


> Strict rules for key names and source-code traps:
> 1. A single `edit.file` / `edit.symbol` call uses top-level `match` + `replacement` + `target` (never write `old_string`/`old_source`); CRLF/LF line endings are normalized automatically (response includes `eol_normalized: true` when triggered).
> 2. For `edit.batch`, each item in `changes[]` must explicitly carry `op` and use `old_string`/`new_string` (`edit_file`) or `old_source`/`new_source` (`edit_symbol`); omitting `op` is inferred only for `edit_file`/`edit_symbol` by their fields, while omitting it for `move_file`/`delete_file` errors; never write `match`/`replacement`/`target`/`null`!
> 3. **Schema key correction**: `guard` declares `expected_occurrences` only for `edit.file`; in the strict Schemas for `edit.file`/`edit.write`/`edit.symbol`, `base_sha` belongs under `options` (not `guard`; `edit.write` has no `guard` container).
> 4. On `tool_blocked_by_mode`, call `session` first with {"operation":"planning_mode","arguments":{"mode":"editing"}} to unlock. If `tool_out_of_phase` occurs, call `session.workflow` to advance or stop. Do not flash-retry. UTF-16 source files must not be edited (this covers `edit.file`/`symbol`/`write` overwrites and `batch`).
> 5. **Pre-read, post-write timing, and circuit-breaker rules**: never edit unread source; do not reread unchanged content (read configuration files with `allow_secrets: true`); use a unique `3~8`-line `match` anchor (expand to `8~12` lines after multiple matches; never paste a whole file into `edit.file`). **By default a write waits only for disk persistence and this file view, then returns quickly (`ack_mode: "local"`); cross-file call relations catch up in the background after a few seconds. If you immediately query `relations`/`change.impact` or call `refactor.rename`/`delete` after an edit, add top-level `"require_fresh": true`, `"freshness_scope": "relations"`, and an absolute RFC3339 `"wait_deadline"` to the later call.** If the same `edit.batch` subtask fails once, inspect parameters/reread alignment; on the second failure split a batch of `>=4` items into `2~3` items (for an original `2~3` items or an `invalid_argument`, switch directly to `edit.file`/`symbol`); after the third failure permanently finish with single-operation calls. For a streaming timeout, use the returned (or pre-supplied) `transaction_id` with `batch(status_only: true)` / `change.receipt(options.transaction_id)`, or verify disk with `read.file`/`git diff`.
Complete baseline templates (tool: `edit`):
  Single-file single-point replacement (preferred for independent edits across files):
    {"operation":"file","target":{"file":"my-app/src/a.rs"},"match":"old_call()","replacement":"new_call()","guard":{"expected_occurrences":1},"dry_run":false}
  Atomic/same-file multi-point batch edit:
    {"operation":"batch","changes":[{"op":"edit_file","path":"my-app/src/a.rs","old_string":"sig_v1","new_string":"sig_v2"},{"op":"edit_symbol","id":"my-app/src/b.rs::caller","old_source":"sig_v1()","new_source":"sig_v2(ctx)"}],"dry_run":false,"options":{"transaction_id":"tx-sig-01"}}
  Single-point symbol replacement:
    {"operation":"symbol","target":{"symbol":"my-app/src/b.rs::calc"},"match":"x + 1","replacement":"x + 2","dry_run":false}
  Create or fully overwrite a file:
    {"operation":"write","target":{"file":"my-app/src/new_mod.rs"},"content":"pub fn ready() -> bool { true }\n","dry_run":false}
`operation` options (all 4):
  `"file"`: precise string replacement in one file (or full replacement with `replace_all: true`); includes pre-write syntax checking and a `dry_run` unified-diff preview, and exclusively supports `guard.expected_occurrences`. Preferred for one point and independent edits in different files.
  `"batch"`: atomic cross-file transaction or >=2 combined edits in one file (supports mixed `edit_file`, `edit_symbol`, `move_file`, and `delete_file`, rolls back everything on failure, and carries a persistent transaction receipt); no pre-write syntax check, so run native compilation/type checks after source edits (use `change.diagnostics` only when the relevant LSP is known to be configured).
  `"symbol"`: precise replacement of one occurrence inside one symbol body (can locate and write against an unpublished buffer; supports a `dry_run` unified-diff preview; no pre-write syntax check, `guard`, `replace_all`, or `allow_parse_errors`).
  `"write"`: create a new file or fully overwrite a file (with pre-write syntax checking).
Other parameter positions:
  `target` (strictly one property):
    `file`, `write`: required {"file":"<repo>/path/to/file"};
    `symbol`: required {"symbol":"<repo>/path::Symbol"};
    `batch`: `target` is forbidden!
  Top-level edit payload:
    `match` (string, required for `file`/`symbol`): exact original fragment to replace (unique `3~8`-line anchor; when multiple matches such as `matches N locations` / `appears multiple times` are reported, immediately expand to `8~12` lines).
    `replacement` (string, required for `file`/`symbol`): replacement text.
    `content` (string, required for `write`): complete file content.
    `changes` (object array, required for `batch` execution, omitted only for `status_only`): recommended 2~6 items, maximum 8 items and <4 KB for timeout control; never include `null` elements. Four legal `op` kinds (all must write `op` explicitly; omission is inferred only for `edit_file`/`edit_symbol` and errors for `move_file`/`delete_file`):
      {"op":"edit_file","path":"<repo>/...","old_string":"...","new_string":"...","replace_all":false} (`replace_all` optional, default `false`)
      {"op":"edit_symbol","id":"<repo>/...::fn","old_source":"...","new_source":"..."}
      {"op":"move_file","source":"<repo>/...","destination":"<repo>/...","expected_sha256":"..."} (`expected_sha256` optional)
      {"op":"delete_file","path":"<repo>/...","expected_sha256":"..."} (`expected_sha256` optional)
    `dry_run` (boolean): default `false` for `file`/`symbol`/`write`/`batch` (real writes should pass explicit `false`). `dry_run: true` for `file`/`symbol`/`write` returns a unified-diff preview; for `batch` it only returns the dependency order plan and path lifecycle validation, and **does not check whether disk `old_string`/`old_source` matches**.
  `guard` (strict Schema only declares it for `file`):
    `expected_occurrences` (integer, only `file`): expected match count (with `replace_all: true` it can assert the full replacement count; `0` disables the assertion).
  `options` (all 4 operations forbid repository selectors such as `repo`/`project`/`workspace`/`scope`):
    `file` only: `base_sha` (Git Blob SHA-1 drift guard), `replace_all` (boolean, default `false`), `allow_parse_errors` (boolean, skip pre-write syntax checking), `mutation_id` (idempotency key), `physical_evidence` (boolean, reread SHA-256 after writing; **never pair with `dry_run: true`**, and sensitive configuration files are rejected directly because the write tool has no `allow_secrets` override), `digest` (only `"sha256"`, requires `physical_evidence: true`).
    `symbol` only: `base_sha`, `mutation_id`, `physical_evidence` (same as `file`), `digest` (never pass `allow_parse_errors`/`replace_all`/`guard`).
    `write` only: `base_sha`, `allow_parse_errors`, `mutation_id`, `physical_evidence` (same as `file`), `digest`.
    `batch` only: `options.transaction_id` (optional idempotent transaction ID; the server generates one when omitted and returns it on success or timeout; pre-supply one only when you need protection against losing the entire response), `options.status_only` (boolean, read-only transaction status; set `true`, omit `changes`, and include `options.transaction_id`); optional top-level `"commit_evidence": "v1"` (as needed, attached only after the first successful real write with per-file SHA-256 and ordered replacement byte offsets).
  `output`:
    `batch`: omit `output` (or pass {"compact":false}); absolutely never pass `"output": null` or `compact: true`.
    `file`/`symbol`/`write`: omit `output` as in the baseline templates (static Schema does not declare `format`).
