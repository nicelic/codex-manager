V. Architecture analysis hub (`analyze` [13 core kinds; the common capabilities are fully listed; never call `help`] — top-level must carry `"kind"`; never write `"operation"`!)

Six error-prevention red lines (`analyze` arguments split sharply by `kind`; an incorrect `target` or repository selector returns `invalid_argument`, while undeclared keys trigger `_ignored_options`):
1. The top-level discriminator is always `"kind"` (unique across the whole facade; never write `"operation"`; **you must pass a valid `kind` explicitly, never omit it or pass `"help"`** — omission invokes the server default `"help"` and returns the full English catalog, causing severe context pollution).
2. Heavy analysis must never run concurrently and must wait for warm-up (the server has one hard concurrency slot): graph algorithms or full-corpus scans marked heavy in the table (such as `cycles`, `dead_code`, and `hotspots`) are limited to concurrency = 1 (concurrency returns `expensive analysis already running`), and the daemon can report warm-up incomplete before `enrichment_complete`; always call them serially.
3. Never send `target` randomly: among the core 13, only `def_use` (required `target.symbol`) and `impact` (optional `target.file`/`target.symbol`) allow `target`; all others forbid it.
4. Never send `repo` and `output` randomly: follow the table exactly (`untested` and `architecture` forbid `repo`; `impact`/`cross_repo`/`untested` place `limit` under `output`, not `options`). In multi-repository work, `path_prefix`, `cycles.scope`, and `untested.file_prefix` must all include the leading `<repo>/`.
5. Never call `help` or probe `capabilities` blindly: call the 13 core kinds directly from the table/templates. **Never call `{"kind":"help"}`** (and never run `gortex analyze --help` in a terminal); if a known `kind` outside the table needs parameter confirmation, after an error you may call `capabilities` once for that known English `kind` with `{"domain":"analyze","operation":"<kind>","detail":"schema"}`.
6. **52 KB budget and full-scan protection**: a graph-wide scan `kind` without `limit` must first be narrowed with `scope`/`path_prefix`/`language`/`severity` and, where supported, pass `"max_bytes": 52000` explicitly in `output` (omitting it falls back to `40000`; **never pass `0`**). The `limit` for `impact`/`cross_repo`/`untested` must never be `0` (`impact` `<=0` disables paging), and `architecture` `top_*` values are normally `10~15` (`<=30`).

8. `analyze` — static graph analysis, security audit, and architecture metrics (flat facade; never wrap in `"arguments"`)
Frequent 14-kind error-proof table:

| kind | single-concurrency heavy | target | key options and repo permission | exact output shape |
| :--- | :--- | :--- | :--- | :--- |
| `"cycles"` | yes (no concurrency) | forbidden | `repo` allowed; `scope` is a path prefix (multi-repository requires `<repo>/`) | {"format":"json","max_bytes":52000} |
| `"dead_code"` | yes (no concurrency) | forbidden | `repo` allowed; `include_variables`, `include_fields`, `include_constants`, `include_cgo_exports`, `include_linkname_targets`, `skip_cross_repo_nodes` | {"format":"json","max_bytes":52000} |
| `"hotspots"` | yes (no concurrency) | forbidden | `repo` allowed; `threshold` | {"format":"json","max_bytes":52000} |
| `"would_create_cycle"` | no | forbidden | required `from_id`, `to_id` (`repo` does not narrow scope and can be omitted; runs on the workspace) | {"format":"json","max_bytes":52000} |
| `"impact"` | no | optional `{"file":"<repo>/..."}` or `{"symbol":"<repo>/...::Sym"}` | `repo` allowed; `id`, `ids`, `path`, `kinds`, `min_score`, `max_score`, `path_prefix` (multi-repository with `<repo>/`) | {"format":"json","max_bytes":52000,"limit":40} (normal `30~50`, upper `<=120`, never `0`) |
| `"def_use"` | no | required `{"symbol":"<repo>/...::Sym"}` | only 7 languages, `function`/`method` (passing `repo` does not narrow scope and can be omitted; runs on the workspace) | {"format":"json","max_bytes":52000} |
| `"sast"` / `"hygiene"` | no | forbidden | `repo` allowed; `language`, `severity`, `detector`, `exclude_tests` (`sast` also has `cwe`, `kinds_only`; if grounding is incomplete returns `grounding_withheld` and `complete: false`) | {"format":"json","max_bytes":52000} |
| `"todos"` | no | forbidden | `repo` allowed; `tag`, `assignee`, `has_assignee`, `ticket` | {"format":"json","max_bytes":52000} |
| `"race_writes"` / `"field_writers"` | no | forbidden | `repo` allowed (strict Schema has no `id`; do not pass `id`) | {"format":"json","max_bytes":52000} |
| `"contracts"` | no | forbidden | allows `action` (`list`/`check`/`validate`/`bridge`), `repo`, `project`, `ref`, `all_repos`, `include_deps`, `type`, `role`, `paginate`; `bridge` supports `query`/`symbol`/`mode` (`rank`/`impact`); forbids `scope`/`workspace` | {"format":"json","max_bytes":52000} (may add `limit`/`fields`/`cursor`) |
| `"cross_repo"` | no | forbidden | `repo` allowed (boundary-repository filter); `base_kind` (single choice: `"calls"`, `"implements"`, or `"extends"`) | {"format":"json","max_bytes":52000,"limit":50} (normal `30~60`, upper `<=100`, never `0`) |
| `"untested"` | no | forbidden | `repo` forbidden; `file_prefix` (multi-repository requires `<repo>/`), `min_fan_in` | {"limit":30} (normal `25~50`, upper `<=120`, never `0`; forbid `format`/`max_bytes`) |
| `"architecture"` | no | forbidden | `repo` forbidden; `path_prefix` (multi-repository with `<repo>/`), `resolution`, `top_communities`, `top_entry_points`, `top_hotspots`, `top_processes` (`top_*` normal `10~15`, `<=30`, never `0`) | {"format":"json"} (forbid `max_bytes`) |

Complete baseline templates (tool: `analyze`, covering the main container forms; copy directly; **never pass `kind:"help"` or omit `kind`**):
- Cycle dependency scan (heavy, no concurrency; multi-repository `scope` must contain `<repo>/`): {"kind":"cycles","options":{"repo":"my-app","scope":"my-app/src/auth"},"output":{"format":"json","max_bytes":52000}}
- Dead code with no incoming edges (heavy): {"kind":"dead_code","options":{"repo":"my-app"},"output":{"format":"json","max_bytes":52000}}
- Combined symbol/file impact score (`limit` is in `output`): {"kind":"impact","target":{"symbol":"my-app/src/main.rs::main"},"options":{"repo":"my-app"},"output":{"format":"json","max_bytes":52000,"limit":40}}
- Intra-procedural definition-use chain (required `target.symbol`): {"kind":"def_use","target":{"symbol":"my-app/src/main.rs::main"},"output":{"format":"json","max_bytes":52000}}
- SAST security scan: {"kind":"sast","options":{"repo":"my-app","language":"rust","severity":"error,warning"},"output":{"format":"json","max_bytes":52000}}
- Untested production-symbol scan (`repo` forbidden, `file_prefix` must include `<repo>/`, `output` only has `limit`): {"kind":"untested","options":{"file_prefix":"my-app/src/","min_fan_in":1},"output":{"limit":30}}
- Cross-repository contract check: {"kind":"contracts","options":{"action":"list","repo":"my-app"},"output":{"format":"json","max_bytes":52000}}
