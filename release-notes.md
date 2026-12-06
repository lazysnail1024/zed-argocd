# Argo CD Zed adapter - 0.0.1-alpha.9

This standalone Zed adapter pins native [`argocd-lsp` `v0.0.1-alpha.9`](https://github.com/lazysnail1024/argocd-lsp/releases/tag/v0.0.1-alpha.9), improving read-only `textDocument/definition` navigation for unrendered Helm templates and explicitly mapped local `repositories` while preserving automatic compatibility across 370 bundled Argo CD releases (**2.0.0-3.6.1**).

Highlights from the pinned native server include broader single-line Sprig expression projection in Helm templates, on-demand chart-local `templates/` scanning for static `spec.project` -> `AppProject` definitions, and verified local file navigation for `helm.valueFiles[]` and `helm.fileParameters[].path` (including multi-source `$<ref>/<subpath>` cursor-segmented jumps) when `.argocd-ls.yaml` defines `repositories` mappings. Native analysis keeps its existing deadlines, memory limits, and edit-authority checks.

Install or upgrade using the [README instructions](https://github.com/lazysnail1024/zed-argocd/blob/main/README.md), or download `zed-argocd-0.0.1-alpha.9.zip` with `SHA256SUMS`. The adapter verifies its pinned native server from `lazysnail1024/argocd-lsp`; explicit `serverPath` or `PATH` overrides must be updated separately.

The ZIP contains precompiled WASM, snippets, and original dependency notices. `zed-adapter.json` records source identity. Native CI, real-editor acceptance, and extension-store publication remain separate claims.
