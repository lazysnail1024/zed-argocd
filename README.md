# zed-argocd

[![Zed adapter acceptance](https://github.com/lazysnail1024/zed-argocd/actions/workflows/ci.yml/badge.svg)](https://github.com/lazysnail1024/zed-argocd/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/lazysnail1024/zed-argocd)](https://github.com/lazysnail1024/zed-argocd/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Argo CD language support for the [Zed](https://zed.dev) editor.

`zed-argocd` is a lightweight Rust/WASM Zed extension that pairs with the native Go language server [`argocd-ls`](https://github.com/lazysnail1024/argocd-lsp) to provide offline diagnostics, schema-aware completion, hover documentation, navigation, safe refactoring, Helm chart rendering actions, and starter snippets for Argo CD YAML.

## What You Get in Zed

- **Zero-config multi-version diagnostics** across **370 bundled Argo CD releases (`2.0.0` - `3.6.1`)** covering `Application`, `AppProject`, and `ApplicationSet`—no cluster connection or project config required.
- **Cross-version incompatibility detection**: catches field combinations that never existed together in any single Argo CD release, alongside field types, required keys, and static domain rules.
- **Hover, completion, and symbols**: schema-driven field/enum completions, inline documentation, document symbols, and bounded workspace symbol search.
- **Navigation and safe edits**: jump to `AppProject` definitions and Application multi-source `$values` references, apply versioned Quick Fixes, rename private source refs, and perform verified cross-file `AppProject` renames.
- **Helm chart support**: conservative static navigation inside Helm templates plus an explicit **Render chart and check Argo CD (saved files)** code action (Helm 3 & 4).
- **Read-only explanations**: run **Explain current Argo CD analysis** or **Explain Argo CD compatibility candidates** from the code-action menu to inspect scope completeness, rename refusal reasons, and compatible Argo CD versions.

### Example Diagnostics

```yaml
apiVersion: argoproj.io/v1alpha1
kind: Application
metadata:
  name: guestbook
  namespace: argocd
spec:
  project: missing-proj
  source:
    repoURL: https://github.com/argoproj/argocd-example-apps.git
    path: guestbook
    ksonnet:                     # removed before 3.x
      environment: prod
  destination:
    server: https://kubernetes.default.svc
    namespace: guestbook
  syncPolicy:
    automated:
      enabled: true              # introduced in 3.1+
```

```text
app.yaml:12:7: error [SCHEMA_VERSION_COMBINATION] This field combination is not declared by any supported Argo CD release
app.yaml:7:12: info  [CD_PROJECT_NAMESPACE_UNBOUND] Local project candidates are available for navigation; project policy and reverse references require an explicit controlPlaneNamespace in .argocd-ls.yaml
```

### Built-in YAML Snippets

| Trigger Prefix | Resource |
| --- | --- |
| `argo-cd-application` | Argo CD `Application` manifest |
| `argo-cd-project` | Argo CD `AppProject` manifest |
| `argo-cd-applicationset` | Argo CD `ApplicationSet` with static List generator |

## Installation

### Zed Extensions

Once listed in the official [Zed Extension Registry](https://github.com/zed-industries/extensions), install **Argo CD Language Server** (`argocd-lsp`) directly from Zed's Extensions panel (**zed: extensions**).

### Precompiled Manual Install

To install or test release `0.0.1` immediately without a Rust or Go toolchain (or offline), close Zed and run one command:

**Linux / macOS:**

```sh
curl -fsSL https://raw.githubusercontent.com/lazysnail1024/zed-argocd/main/install.sh | sh
```

**Windows (PowerShell):**

```powershell
irm https://raw.githubusercontent.com/lazysnail1024/zed-argocd/main/install.ps1 | iex
```

Restart Zed and open any project containing Argo CD YAML. On first activation, the extension automatically downloads and SHA-256-verifies the matching platform binary of [`argocd-ls`](https://github.com/lazysnail1024/argocd-lsp/releases) (Linux amd64/arm64, macOS amd64/arm64, Windows amd64).

### Upgrade, Rollback, and Offline Install

- **Upgrade:** Close Zed and re-run the install command above. The installer verifies `SHA256SUMS`, preserves one previous installation for rollback, and leaves Zed's downloaded native server cache untouched.
- **Rollback (Linux / macOS):**
  ```sh
  curl -fsSL https://raw.githubusercontent.com/lazysnail1024/zed-argocd/main/install.sh | sh -s -- --rollback
  ```
- **Rollback (Windows):** Download `install.ps1` and run:
  ```powershell
  powershell -ExecutionPolicy Bypass -File ./install.ps1 -Rollback
  ```
- **Offline install:** Place the release ZIP and `SHA256SUMS` in one directory and pass `--assets-dir DIR` (`-AssetsDir DIR` on Windows).

## Zed Configuration

The extension ID is `argocd-lsp`; the language server and settings key is `argocd-ls`.

### Helm Templates

With Zed's Helm extension installed, scope Helm language associations to your actual chart paths in global `settings.json`:

```json
{
  "file_types": {
    "Helm": ["**/charts/my-chart/templates/**/*.yaml"]
  },
  "languages": {
    "Helm": {
      "language_servers": ["helm", "argocd-ls", "..."]
    }
  }
}
```

### Custom Server Binary (`serverPath`)

The adapter resolves `argocd-ls` in order:

1. Explicit absolute `lsp.argocd-ls.settings.serverPath`.
2. `argocd-ls` on Zed's worktree shell `PATH`.
3. Cached/downloaded binary for the pinned `native-server-version` from [`lazysnail1024/argocd-lsp`](https://github.com/lazysnail1024/argocd-lsp/releases), verified against `SHA256SUMS` and `version --json`.

```json
{
  "lsp": {
    "argocd-ls": {
      "settings": {
        "serverPath": "/absolute/path/to/argocd-ls"
      }
    }
  }
}
```

For `.argocd-ls.yaml` project configuration, target-version pinning, Helm profiles, and standalone CLI documentation, see [`lazysnail1024/argocd-lsp`](https://github.com/lazysnail1024/argocd-lsp).

## Ecosystem

| Repository | Role |
| --- | --- |
| [`lazysnail1024/zed-argocd`](https://github.com/lazysnail1024/zed-argocd) | Zed Rust/WASM extension, snippets, and installer (this repo) |
| [`lazysnail1024/argocd-lsp`](https://github.com/lazysnail1024/argocd-lsp) | Standalone Go language server & CLI for Argo CD |
| [`lazysnail1024/zed-argo-workflows`](https://github.com/lazysnail1024/zed-argo-workflows) | Zed Rust/WASM extension for Argo Workflows |
| [`lazysnail1024/argo-workflows-lsp`](https://github.com/lazysnail1024/argo-workflows-lsp) | Standalone Go language server & CLI for Argo Workflows |
| [`lazysnail1024/k8s-crd-toolkit`](https://github.com/lazysnail1024/k8s-crd-toolkit) | Shared Go library for YAML CST, schema queries, indexing, and edits |

## Development

Requires Rust matching [`rust-toolchain.toml`](rust-toolchain.toml) (`1.90` with target `wasm32-wasip2`, matching the official `zed-industries/extensions` build):

```sh
cargo test --locked
cargo build --locked --release --target wasm32-wasip2
cargo xtask version
cargo xtask lint-repo
```

CI additionally compiles and validates `archive.tar.gz` and `manifest.json` using the official `zed-extension` CLI with `RUSTUP_TOOLCHAIN=1.90`.

To test a local checkout in Zed, run **zed: install dev extension** and select the root of this repository. For manual GUI verification, see [tests/HOST_ACCEPTANCE.md](tests/HOST_ACCEPTANCE.md).

## License

[MIT](LICENSE). Precompiled adapter ZIPs include original Rust dependency and standard library license notices (`licenses/`).
