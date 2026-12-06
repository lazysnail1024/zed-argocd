# Argo CD Zed adapter - 0.0.1-alpha.8

This standalone Zed adapter pins native [`argocd-lsp` `v0.0.1-alpha.8`](https://github.com/lazysnail1024/argocd-lsp/releases/tag/v0.0.1-alpha.8) (built with `k8s-crd-toolkit` `v0.0.1-alpha.5`, `toolkit-design-8`), delivering faster schema compilation and lower-allocation multi-branch `auto` queries, structured `log/slog` logging, optional loopback `pprof` diagnostics, enriched `version` metadata, and automatic compatibility across 370 bundled Argo CD releases (**2.0.0-3.6.1**).

This release is published directly from the standalone [`lazysnail1024/zed-argocd`](https://github.com/lazysnail1024/zed-argocd) repository with compacted Rust adapter code and pure-Rust `xtask` packaging and verification tooling. Project navigation, static Helm-source definitions, and explicit chart rendering remain available. Native analysis keeps its existing deadlines, memory limits, and edit-authority checks.

Install or upgrade using the [README instructions](https://github.com/lazysnail1024/zed-argocd/blob/main/README.md), or download `zed-argocd-0.0.1-alpha.8.zip` with `SHA256SUMS`. The adapter verifies its pinned native server from `lazysnail1024/argocd-lsp`; explicit `serverPath` or `PATH` overrides must be updated separately.

The ZIP contains precompiled WASM, snippets, and original dependency notices. `zed-adapter.json` records source identity. Native CI, real-editor acceptance, and extension-store publication remain separate claims.
