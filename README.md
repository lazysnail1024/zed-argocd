# Argo CD extension for Zed

Standalone Zed extension (`argocd-lsp`) for Argo CD YAML and Helm templates.
This Rust/WASM adapter discovers or downloads the verified native Go language
server [`argocd-ls`](https://github.com/lazysnail1024/argocd-lsp) and starts
`argocd-ls serve --stdio`. YAML analysis and schemas live in
[`lazysnail1024/argocd-lsp`](https://github.com/lazysnail1024/argocd-lsp);
this repository contains no Go server code or native binaries.

## Install precompiled adapter

Close Zed, then run one command:

Linux / macOS:

```sh
curl -fsSL https://raw.githubusercontent.com/lazysnail1024/zed-argocd/main/install.sh | sh
```

Windows (PowerShell):

```powershell
irm https://raw.githubusercontent.com/lazysnail1024/zed-argocd/main/install.ps1 | iex
```

Restart Zed and open a project with Argo CD YAML. Re-run the same command to
upgrade. The installer verifies the release ZIP against `SHA256SUMS`, retains
one previous installation for rollback, and leaves Zed's downloaded native
server cache untouched. No Rust or Go toolchain is required.

Roll back on Linux / macOS (with Zed closed):

```sh
curl -fsSL https://raw.githubusercontent.com/lazysnail1024/zed-argocd/main/install.sh | sh -s -- --rollback
```

On Windows, download `install.ps1` and run:

```powershell
powershell -ExecutionPolicy Bypass -File ./install.ps1 -Rollback
```

For offline installation, place the release ZIP and `SHA256SUMS` in one
directory and pass `--assets-dir DIR` (`-AssetsDir DIR` on Windows).

## Server selection and Zed settings

The extension ID is `argocd-lsp`; the language server and settings key is
`argocd-ls`. YAML and Helm language modes map to `yaml` and `helm`.

The adapter selects the native server in order:

1. An explicit absolute `lsp.argocd-ls.settings.serverPath`.
2. `argocd-ls` on Zed's worktree shell `PATH`.
3. The platform binary from the exact `native-server-version` release on
   [`lazysnail1024/argocd-lsp`](https://github.com/lazysnail1024/argocd-lsp/releases),
   verified against `SHA256SUMS` and `version --json` before activation.

A verified cached server works offline. Explicit `serverPath` or `PATH`
installations keep priority on adapter upgrades and must be updated
independently.

Example `settings.json` override:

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

See [`lazysnail1024/argocd-lsp`](https://github.com/lazysnail1024/argocd-lsp)
for `.argocd-ls.yaml` project configuration, target-version settings, Helm
profiles, and standalone CLI usage.

## Develop this extension

With Rust installed via `rustup` (matching `rust-toolchain.toml`):

```sh
cargo test --locked
cargo build --locked --release --target wasm32-wasip2
cargo xtask version
cargo xtask lint-repo
```

For source development in Zed, run **Install Dev Extension** and select the
root of this repository. Cargo and package tests do not replace real Zed GUI
acceptance; see [host acceptance procedure](tests/HOST_ACCEPTANCE.md).

## License

MIT (`LICENSE`). Precompiled adapter ZIPs include original Rust dependency and
standard library notices (`licenses/`).
