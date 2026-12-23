## VIII. Session unlock (`session`) and introspection (`capabilities`)
### 11. `session` — session modes and workflow unlock (cold facade, 2 operations, no default `operation`; top-level `output` and repository selectors are forbidden!)
Complete baseline templates and operation notes (tool: `session`, used to remove mode locks and workflow phase locks):
  Switch planning/editing mode (to resolve `tool_blocked_by_mode`): {"operation":"planning_mode","arguments":{"mode":"editing"}}
  Workflow phase control (to resolve `tool_out_of_phase`; three phases advance in order (reconnaissance → implementation → verification); `action` is one of `"start"`, `"advance"`, `"status"`, `"stop"`): {"operation":"workflow","arguments":{"action":"status"}}

### 12. `capabilities` — facade schema fallback introspection (flat introspection, no `operation` header; **never probe at startup or issue an empty `summary`**; call once only after strict reading of the relevant document still produces a parameter validation error, and do not repeat the same `domain+operation` lookup in one session)
Complete baseline template (tool: `capabilities`, errors only):
  Query the exact input schema for one failing operation: {"domain":"edit","operation":"batch","detail":"schema"}
Parameter notes: `domain` (facade name, required), `operation` (the concrete `operation` or the `kind` of `analyze`, required), `detail` (always `"schema"` to return the exact `input_schema` and `request_shape`; do not pass `"summary"` or `"operations"`).
---
> Summary (general closed loop): `workspace.repos` identifies the repository prefix → `search` (narrow with path/language and normal limits) locates the target → `read` (start with `summary`/`source`/`symbols`, then use paged `file` reads when needed and keep them within 52 KB) reads it closely → `relations` checks impact → `edit`/`refactor` performs a stable edit → native compile/test/`git` closes the loop.
