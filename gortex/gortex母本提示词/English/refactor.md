## III (continued): Semantic refactoring and LSP repair (`refactor` [6])
### 6. `refactor` — semantic refactoring and LSP automatic repair (flat facade, 6 operations; omitting `operation` defaults to the `"rename"` write route, so always pass `operation` explicitly!)
> Layering and high-risk correction reminders:
> 1. **Primary cross-language refactoring (`rename`, `delete`) and pending-edit protection**: before editing, use `relations.callers`/`usages` to verify scope; **`refactor.delete` defaults to `dry_run: true` on the server** (unlike `rename`/`move`/`inline`, which default to `false`)! For a high-fan-in symbol, preview with `dry_run: true` or `cascade: "preview"`; a real deletion must explicitly pass `"dry_run": false`. If the target file was just written by `edit` but the background index has not published it yet, `rename`/`delete`/`inline` safely refuse the write and return the retryable `symbol_edit_pending` error (`delete` also blocks temporary references added by an edit that has not been committed); when calling immediately after an edit, add top-level `"require_fresh": true`, `"freshness_scope": "relations"`, and an absolute RFC3339 `"wait_deadline"` (or wait briefly and retry).
> 2. **Restricted operations (environment/language admission required; never call blindly)**:
>    - `fix_all` and `apply_code_action` require the relevant language LSP to be ready and **write directly with no `dry_run`** (line and character positions are **0-based**); **when `no_lsp_for` occurs, immediately stop trying that language in the session**, use native compilation checks + `edit.file`, and do not retry! (`apply_code_action` depends on the `index` supplied by `change.code_actions`).
>    - `move` and `inline` currently support **Go only** (never call them in a non-Go repository; they will error).
Complete baseline templates (tool: `refactor`):
  Global rename (primary): {"operation":"rename","target":{"symbol":"my-app/src/a.rs::old_fn"},"new_name":"new_fn","dry_run":false}
  Safe cascading delete (primary, real deletion must pass `dry_run: false`): {"operation":"delete","target":{"symbol":"my-app/src/a.rs::dead_fn"},"options":{"cascade":"apply"},"dry_run":false,"output":{"format":"json"}}
  One-click LSP automatic repair (restricted, LSP required): {"operation":"fix_all","target":{"file":"my-app/src/a.rs"},"options":{"repo":"my-app"}}
  Apply one LSP CodeAction (restricted, LSP required): {"operation":"apply_code_action","target":{"file":"my-app/src/a.rs"},"options":{"index":0,"start_line":10,"start_char":0,"end_line":11,"end_char":0,"repo":"my-app"}}
  Move a symbol (restricted, Go only): {"operation":"move","target":{"symbol":"my-app/pkg/a.go::Helper"},"destination":"my-app/pkg/b.go","dry_run":false}
  Inline a function (restricted, Go only): {"operation":"inline","target":{"symbol":"my-app/pkg/a.go::GetVal"},"options":{"delete_after":true},"dry_run":false}
`operation` options (all 6):
  `"rename"` (primary): rename across the whole repository topology, rewriting the definition, cross-file call sites/references, receivers, and test function names containing the old name; performs syntax validation before writing, default `dry_run: false`.
  `"delete"` (primary): safely delete a symbol and optionally clean up a cascade (delete the symbol body and leading documentation comments; reject by default when incoming references exist unless `force: true` or `propagate: true`; default `dry_run: true`).
  `"fix_all"` (restricted): repeatedly apply LSP automatic diagnostic fixes until convergence (writes directly, no `dry_run`, LSP required, stop on `no_lsp_for`).
  `"apply_code_action"` (restricted): apply one LSP CodeAction by the `index` returned by `change.code_actions` (writes directly, no `dry_run`; resend the same `start_line`/`start_char`/`end_line`/`end_char`/`only` tuple; stop on `no_lsp_for`).
  `"move"` (restricted, Go only): move a function/method/type/interface/variable/constant to a target file/package and rewrite cross-package references and imports.
  `"inline"` (restricted, Go only): inline a simple function with one statement/one expression and at most one return value at every call site (reject when it includes `defer`/`go`/closures/multiple return values or calls with side effects in arguments).
Other parameter positions:
  `target` (strictly one property):
    `rename`, `delete`, `move`, `inline`: required `{"symbol":"<repo>/path::Symbol"}`;
    `fix_all`, `apply_code_action`: required `{"file":"<repo>/path/to/file"}`.
  Top-level fields:
    `new_name` (string, required for `rename`): new symbol name.
    `destination` (string, required for `move`, facade alias `target_file`): destination file path (Go only).
    `dry_run` (boolean): `rename`/`move`/`inline` default `false`; **`delete` defaults to `true`** (explicitly pass `false` for a real delete); `fix_all`/`apply_code_action` do not accept this parameter.
  `options`:
    Domain selectors: only `fix_all` and `apply_code_action` allow `options.repo`; `rename`, `delete`, `move`, and `inline` forbid `repo`/`project`/`workspace`/`scope` and other repository selectors.
    `rename` only: `allow_parse_errors` (boolean, default `false`).
    `delete` only: `cascade` (one of `"off"` default, `"preview"`, `"apply"`, computing/deleting the orphan closure), `cascade_into_tests` (boolean, default `false`), `force` (boolean, default `false`, bypass reference checks), `propagate` (boolean, default `false`, generate/execute automatic call-site cleanup patches).
    `fix_all` only: `kinds` (default `"quickfix,source.organizeImports"`), `diagnostic_timeout_ms` (default `5000`), `max_actions_per_iter` (default `50`, normal `20~50`, do not use large values or `0`), `max_iterations` (default `5`, normal `3~5`, never `0`).
    `apply_code_action` only: required `index` (integer from `change.code_actions`), optional `start_line`/`start_char`/`end_line`/`end_char` (all 0-based), `only` (comma-separated CodeAction kinds).
    `move` only: `target_package` (string, replaces the package name when the destination directory is a new package).
    `inline` only: `delete_after` (boolean, default `true`, whether to delete the original definition after inlining).
  `output`:
    `delete` statically declares {"format":"json"} (no `max_bytes`); the other 5 operations omit `output` as shown in the baseline templates.