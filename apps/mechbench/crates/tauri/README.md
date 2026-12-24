# mechbench-tauri

Standalone Tauri v2 desktop shell (`mechbench-app`) for the Mechbench
workbench.

This binary crate owns

- native application window lifecycle and Tauri v2 command bindings delegating
  all session, timeline, catalog, `ModPack` assets, and library calls directly
  to in-process `mechbench-core::WorkbenchService`,
- raw binary IPC delivery of pre-serialized `Timeline` payloads without opening
  any local HTTP ports, and
- native OS file and folder picker dialogs (`tauri-plugin-dialog`) for loading
  local documents and mounting replay libraries.

[apps/mechbench/README.md](../../README.md) documents desktop build and bundling
commands.

## Boundaries

- **Thin desktop IPC shell**: carries no simulation logic, no duplicate session
  store, and no embedded HTTP server; all business logic stays in
  `mechbench-core` and `mechcore-engine`.
- **No direct kernel or commercial pack coupling**: depends only on
  `mechbench-core`, `mechcore-engine`, and Tauri crates; rule data is provided
  via runtime `ModPack` loading and visual assets remain optional in the web
  frontend.
- **Independent workspace**: stays isolated inside `apps/mechbench/` so desktop
  webview and OS dialog dependencies never affect the root `mechcore` CLI build.
