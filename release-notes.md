# Argo CD Zed adapter - 0.0.1

First stable `major.minor.patch` release (`0.0.1`) prepared for the Zed Extension Registry (`id = "argocd-lsp"`, `schema_version = 1`, `zed_extension_api = 0.7.0`), aligned with the official Rust `1.90` (`wasm32-wasip2`) toolchain and verified against the official `zed-extension` CLI (`archive.tar.gz` and `manifest.json`).

This adapter pins native [`argocd-lsp` `v0.0.1`](https://github.com/lazysnail1024/argocd-lsp/releases/tag/v0.0.1) (built with `k8s-crd-toolkit` `v0.0.1`, `toolkit-design-8`), providing zero-config multi-version diagnostics across 370 bundled Argo CD releases (**2.0.0-3.6.1**), hover documentation, schema-aware completions, safe edits, explicit Helm chart rendering, read-only `textDocument/definition` navigation for unrendered Helm templates and `.argocd-ls.yaml` mapped local `repositories`, and formal-verification-hardened concurrency, proof-gating, and render-cache safety. Native analysis keeps its existing deadlines, memory limits, and edit-authority checks.

Install or upgrade using the [README instructions](https://github.com/lazysnail1024/zed-argocd/blob/main/README.md), or download `zed-argocd-0.0.1.zip` with `SHA256SUMS`. The adapter verifies its pinned native server from `lazysnail1024/argocd-lsp`; explicit `serverPath` or `PATH` overrides must be updated separately.

The ZIP contains precompiled WASM, snippets, and original dependency notices. `zed-adapter.json` records source identity. Native CI, real-editor acceptance, and Zed Extension Registry listing remain separate boundaries until the upstream `zed-industries/extensions` pull request is merged.
