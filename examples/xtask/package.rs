use crate::{toml_min, zip_store};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub const EXTENSION_ID: &str = "argocd-lsp";
pub const SERVER_ID: &str = "argocd-ls";
pub const NATIVE_OWNER: &str = "lazysnail1024";
pub const NATIVE_REPO: &str = "argocd-lsp";

pub fn sha256_hex(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn read_bounded(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let meta = fs::symlink_metadata(path)
        .map_err(|_| format!("Expected a bounded regular file: {}", path.display()))?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() || meta.len() as usize > limit {
        return Err(format!(
            "Expected a bounded regular file: {}",
            path.display()
        ));
    }
    let mut file = fs::File::open(path)
        .map_err(|_| format!("Expected a bounded regular file: {}", path.display()))?;
    let mut buf = Vec::new();
    file.by_ref()
        .take((limit + 1) as u64)
        .read_to_end(&mut buf)
        .map_err(|e| format!("Failed reading {}: {e}", path.display()))?;
    if buf.len() > limit {
        return Err(format!("File exceeds its size limit: {}", path.display()));
    }
    Ok(buf)
}

pub fn is_valid_version(v: &str) -> bool {
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (v, None),
    };
    let nums: Vec<&str> = core.split('.').collect();
    if nums.len() != 3 || !nums.iter().all(|s| is_nonneg_decimal(s)) {
        return false;
    }
    if let Some(p) = pre {
        let parts: Vec<&str> = p.split('.').collect();
        if parts.len() != 2 {
            return false;
        }
        if !matches!(parts[0], "alpha" | "beta" | "rc") {
            return false;
        }
        if !is_nonneg_decimal(parts[1]) {
            return false;
        }
    }
    true
}

fn is_nonneg_decimal(s: &str) -> bool {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    !(s.len() > 1 && s.starts_with('0'))
}

pub fn is_hex_sha40(s: &str) -> bool {
    s.len() == 40
        && s.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub struct Identity {
    pub cargo: Value,
    pub manifest: Value,
    pub version: String,
    pub native: String,
}

pub fn identity(root: &Path, tag: Option<&str>) -> Result<Identity, String> {
    let cargo_bytes = read_bounded(&root.join("Cargo.toml"), 32 * 1024 * 1024)?;
    let cargo_text = String::from_utf8(cargo_bytes).map_err(|_| "Cargo.toml is not UTF-8")?;
    let cargo = toml_min::parse(&cargo_text)?;

    let manifest_bytes = read_bounded(&root.join("extension.toml"), 32 * 1024 * 1024)?;
    let manifest_text =
        String::from_utf8(manifest_bytes).map_err(|_| "extension.toml is not UTF-8")?;
    let manifest = toml_min::parse(&manifest_text)?;

    let version = manifest
        .get("version")
        .and_then(Value::as_str)
        .ok_or("Missing adapter version in extension.toml")?
        .to_string();
    let native_bytes = read_bounded(&root.join("native-server-version"), 32 * 1024 * 1024)?;
    let native = String::from_utf8(native_bytes)
        .map_err(|_| "native-server-version is not UTF-8")?
        .trim()
        .to_string();

    if !is_valid_version(&version) || !is_valid_version(&native) {
        return Err("Invalid adapter or native release version".into());
    }
    let cargo_version = cargo
        .get("package")
        .and_then(|p| p.get("version"))
        .and_then(Value::as_str)
        .unwrap_or("");
    if cargo_version != version {
        return Err("Adapter Cargo and extension versions must match".into());
    }
    if manifest.get("id").and_then(Value::as_str) != Some(EXTENSION_ID)
        || manifest.get("schema_version").and_then(Value::as_i64) != Some(1)
    {
        return Err("Unexpected extension ID or manifest schema version".into());
    }
    let servers = manifest
        .get("language_servers")
        .and_then(Value::as_object)
        .ok_or("Unexpected language server ID")?;
    if servers.len() != 1 || !servers.contains_key(SERVER_ID) {
        return Err("Unexpected language server ID".into());
    }
    let server = &servers[SERVER_ID];
    let expected_langs = json!(["YAML", "Helm"]);
    let expected_ids = json!({"YAML": "yaml", "Helm": "helm"});
    if server.get("languages") != Some(&expected_langs)
        || server.get("language_ids") != Some(&expected_ids)
    {
        return Err("YAML and Helm language IDs must match the native LSP protocol".into());
    }

    let repo = manifest
        .get("repository")
        .and_then(Value::as_str)
        .unwrap_or("");
    let cargo_repo = cargo
        .get("package")
        .and_then(|p| p.get("repository"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let repo_path = repo.strip_prefix("https://github.com/");
    let valid_repo = match repo_path {
        Some(rest) => {
            let parts: Vec<&str> = rest.trim_end_matches('/').split('/').collect();
            parts.len() == 2
                && repo == cargo_repo
                && parts.iter().all(|part| {
                    !part.is_empty()
                        && part.bytes().all(|b| {
                            b.is_ascii_alphanumeric() || b == b'_' || b == b'.' || b == b'-'
                        })
                })
        }
        None => false,
    };
    if !valid_repo {
        return Err("Adapter repository must match its Cargo package".into());
    }

    let capabilities = manifest
        .get("capabilities")
        .and_then(Value::as_array)
        .ok_or("Required Zed process or download capability is missing")?;
    let required_exec = json!({
        "kind": "process:exec",
        "command": "*",
        "args": ["version", "--json"],
    });
    let required_dl = json!({
        "kind": "download_file",
        "host": "github.com",
        "path": [NATIVE_OWNER, NATIVE_REPO, "releases", "download", "**"],
    });
    if !capabilities.contains(&required_exec) || !capabilities.contains(&required_dl) {
        return Err("Required Zed process or download capability is missing".into());
    }
    if let Some(t) = tag {
        if t != format!("v{version}") {
            return Err("Release tag must match v plus the adapter version".into());
        }
    }

    Ok(Identity {
        cargo,
        manifest,
        version,
        native,
    })
}

pub fn wasm_identity(data: &[u8]) -> Result<(String, Vec<String>), String> {
    if data.len() <= 8 || &data[..8] != b"\0asm\x0d\0\x01\0" {
        return Err("Expected a wasm32-wasip2 component".into());
    }

    fn leb(value: &[u8], mut offset: usize) -> Result<(usize, usize), String> {
        let mut result: usize = 0;
        for shift in (0..35).step_by(7) {
            if offset >= value.len() {
                return Err("Truncated WASM length".into());
            }
            let byte = value[offset];
            offset += 1;
            if shift == 28 && (byte & 0xf0) != 0 {
                return Err("Overflowing WASM length".into());
            }
            result |= ((byte & 127) as usize) << shift;
            if byte < 128 {
                return Ok((result, offset));
            }
        }
        Err("Invalid WASM length".into())
    }

    fn walk(
        value: &[u8],
        depth: usize,
        api_sections: &mut Vec<Vec<u8>>,
        rel_sections: &mut Vec<Vec<u8>>,
    ) -> Result<(), String> {
        if depth > 16 {
            return Err("Excessive nested WASM components".into());
        }
        if value.len() < 8
            || &value[..4] != b"\0asm"
            || (&value[4..8] != b"\x01\0\0\0" && &value[4..8] != b"\x0d\0\x01\0")
        {
            return Err("Invalid nested WASM header".into());
        }
        let is_component = &value[4..8] == b"\x0d\0\x01\0";
        let max_section = if is_component { 11 } else { 13 };
        let mut pos = 8;
        while pos < value.len() {
            let section = value[pos];
            let (size, next) = leb(value, pos + 1)?;
            let end = next.checked_add(size).ok_or("Invalid WASM section")?;
            if end > value.len() || section > max_section {
                return Err("Invalid WASM section".into());
            }
            let payload = &value[next..end];
            if section == 0 {
                let (name_len, start) = leb(payload, 0)?;
                let name_end = start
                    .checked_add(name_len)
                    .ok_or("Invalid WASM custom section")?;
                if name_end > payload.len() {
                    return Err("Invalid WASM custom section".into());
                }
                let name = std::str::from_utf8(&payload[start..name_end])
                    .map_err(|_| "Invalid WASM custom section name")?;
                if name == "zed:api-version" {
                    api_sections.push(payload[name_end..].to_vec());
                } else if name == "argo:release" {
                    rel_sections.push(payload[name_end..].to_vec());
                }
            } else if is_component && (section == 1 || section == 4) {
                walk(payload, depth + 1, api_sections, rel_sections)?;
            }
            pos = end;
        }
        Ok(())
    }

    let mut api_sections = Vec::new();
    let mut rel_sections = Vec::new();
    walk(data, 0, &mut api_sections, &mut rel_sections)?;
    if api_sections.len() != 1 || rel_sections.len() != 1 {
        return Err("Missing or duplicate Zed API or release metadata section".into());
    }
    let ver = &api_sections[0];
    if ver.len() != 6 {
        return Err("Invalid Zed API version section".into());
    }
    let api = format!(
        "{}.{}.{}",
        u16::from_be_bytes([ver[0], ver[1]]),
        u16::from_be_bytes([ver[2], ver[3]]),
        u16::from_be_bytes([ver[4], ver[5]]),
    );
    let release_text =
        std::str::from_utf8(&rel_sections[0]).map_err(|_| "Invalid adapter release metadata")?;
    let release: Vec<String> = release_text.lines().map(ToString::to_string).collect();
    if release.len() != 3 {
        return Err("Invalid adapter release metadata".into());
    }
    Ok((api, release))
}

pub fn dependency_notices(root: &Path) -> Result<BTreeMap<String, Vec<u8>>, String> {
    let cargo_bin = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let output = Command::new(&cargo_bin)
        .args([
            "metadata",
            "--locked",
            "--offline",
            "--format-version=1",
            "--filter-platform",
            "wasm32-wasip2",
            "--manifest-path",
        ])
        .arg(root.join("Cargo.toml"))
        .current_dir(root)
        .output()
        .map_err(|e| format!("Failed running cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    let metadata: Value = serde_json::from_slice(&output.stdout)
        .map_err(|e| format!("Invalid cargo metadata: {e}"))?;
    let root_id = metadata["resolve"]["root"]
        .as_str()
        .ok_or("Missing root package in cargo metadata")?;

    let upstream_bytes = read_bounded(&root.join("licenses/upstream.json"), 32 * 1024 * 1024)?;
    let upstream_notices: Value = serde_json::from_slice(&upstream_bytes)
        .map_err(|e| format!("Invalid licenses/upstream.json: {e}"))?;

    let mut raw_pkgs: Vec<&Value> = metadata["packages"]
        .as_array()
        .ok_or("Missing packages in cargo metadata")?
        .iter()
        .filter(|p| p["id"].as_str() != Some(root_id))
        .collect();
    raw_pkgs.sort_by(|a, b| {
        let ka = (
            a["name"].as_str().unwrap_or(""),
            a["version"].as_str().unwrap_or(""),
        );
        let kb = (
            b["name"].as_str().unwrap_or(""),
            b["version"].as_str().unwrap_or(""),
        );
        ka.cmp(&kb)
    });

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut packages: Vec<Value> = Vec::new();

    for pkg in raw_pkgs {
        let pkg_name = pkg["name"].as_str().ok_or("Package missing name")?;
        let pkg_ver = pkg["version"].as_str().ok_or("Package missing version")?;
        let manifest_path = pkg["manifest_path"]
            .as_str()
            .ok_or("Package missing manifest_path")?;
        let folder = Path::new(manifest_path)
            .parent()
            .ok_or("Invalid manifest_path")?;

        let mut found: BTreeMap<String, Vec<u8>> = BTreeMap::new();
        let mut entries: Vec<PathBuf> = fs::read_dir(folder)
            .map_err(|e| format!("Cannot list {}: {e}", folder.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .collect();
        entries.sort();
        for path in entries {
            if path.is_file() {
                let name = path.file_name().unwrap().to_string_lossy().to_string();
                let upper = name.to_ascii_uppercase();
                if upper.starts_with("LICENSE")
                    || upper.starts_with("LICENCE")
                    || upper.starts_with("NOTICE")
                    || upper.starts_with("COPYING")
                    || upper.starts_with("COPYRIGHT")
                    || upper.starts_with("PATENTS")
                {
                    found.insert(name, read_bounded(&path, 32 * 1024 * 1024)?);
                }
            }
        }
        if let Some(lf) = pkg["license_file"].as_str() {
            let path = folder.join(lf);
            let name = path
                .file_name()
                .ok_or("Invalid license_file")?
                .to_string_lossy()
                .to_string();
            found.insert(name, read_bounded(&path, 32 * 1024 * 1024)?);
        }

        let key = format!("{pkg_name}-{pkg_ver}");
        let origin = if found.is_empty() {
            let pin = upstream_notices
                .get(&key)
                .ok_or_else(|| format!("Missing original license text for {pkg_name}"))?;
            let vcs_bytes = read_bounded(&folder.join(".cargo_vcs_info.json"), 32 * 1024 * 1024)?;
            let vcs: Value = serde_json::from_slice(&vcs_bytes)
                .map_err(|e| format!("Invalid .cargo_vcs_info.json: {e}"))?;
            if pin.get("repository") != pkg.get("repository")
                || pin.get("commit") != vcs.get("git").and_then(|g| g.get("sha1"))
                || pin.get("pathInVcs") != vcs.get("path_in_vcs")
            {
                return Err("Upstream license source differs from the locked crate".into());
            }
            let pin_files = pin
                .get("files")
                .and_then(Value::as_object)
                .ok_or("Upstream license inventory is empty")?;
            for (name, source) in pin_files {
                let rel = source["path"]
                    .as_str()
                    .ok_or("Unsafe upstream license path")?;
                let rel_path = Path::new(rel);
                let parts: Vec<String> = rel_path
                    .components()
                    .map(|c| match c {
                        Component::Normal(s) => Ok(s.to_string_lossy().to_string()),
                        _ => Err("Unsafe upstream license path".to_string()),
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                if parts.len() < 3 || parts[0] != "licenses" || parts[1] != "upstream" {
                    return Err("Unsafe upstream license path".into());
                }
                let val = read_bounded(&root.join(rel_path), 32 * 1024 * 1024)?;
                let expected_sha = source["sha256"]
                    .as_str()
                    .ok_or("Pinned upstream license checksum mismatch")?;
                if sha256_hex(&val) != expected_sha {
                    return Err("Pinned upstream license checksum mismatch".into());
                }
                found.insert(name.clone(), val);
            }
            if found.is_empty() {
                return Err("Upstream license inventory is empty".into());
            }
            let mut obj = pin.as_object().cloned().unwrap_or_default();
            obj.insert("kind".into(), Value::String("upstream".into()));
            Value::Object(obj)
        } else {
            json!({"kind": "crate"})
        };

        let prefix = format!("licenses/{key}/");
        let mut digest_map = Map::new();
        for (name, value) in &found {
            digest_map.insert(name.clone(), Value::String(sha256_hex(value)));
            files.insert(format!("{prefix}{name}"), value.clone());
        }
        packages.push(json!({
            "files": Value::Object(digest_map),
            "license": pkg.get("license").cloned().unwrap_or(Value::Null),
            "name": pkg_name,
            "source": origin,
            "version": pkg_ver,
        }));
    }

    let rustc_bin = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let sysroot_out = Command::new(&rustc_bin)
        .args(["--print", "sysroot"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("Failed running rustc --print sysroot: {e}"))?;
    if !sysroot_out.status.success() {
        return Err("rustc --print sysroot failed".into());
    }
    let sysroot = PathBuf::from(String::from_utf8_lossy(&sysroot_out.stdout).trim());
    let legal_root = sysroot.join("share/doc/rust");
    if let Ok(read) = fs::read_dir(&legal_root) {
        let mut paths: Vec<PathBuf> = read.filter_map(|e| e.ok().map(|e| e.path())).collect();
        paths.sort();
        for path in paths {
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if name.starts_with("COPYRIGHT") && name.ends_with(".html") {
                files.insert(
                    format!("licenses/rust/{name}"),
                    read_bounded(&path, 32 * 1024 * 1024)?,
                );
            }
        }
    }
    if let Ok(read) = fs::read_dir(legal_root.join("licenses")) {
        let mut paths: Vec<PathBuf> = read.filter_map(|e| e.ok().map(|e| e.path())).collect();
        paths.sort();
        for path in paths {
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if name.ends_with(".txt") {
                files.insert(
                    format!("licenses/rust/{name}"),
                    read_bounded(&path, 32 * 1024 * 1024)?,
                );
            }
        }
    }
    for req in ["Apache-2.0.txt", "MIT.txt", "COPYRIGHT-library.html"] {
        if !files.contains_key(&format!("licenses/rust/{req}")) {
            return Err(format!(
                "Rust standard library license text is missing: {req}"
            ));
        }
    }

    let third_party = format!("{}\n", serde_json::to_string_pretty(&packages).unwrap());
    files.insert("licenses/THIRD_PARTY.json".into(), third_party.into_bytes());
    Ok(files)
}

pub fn clean_source(root: &Path, commit: &str) -> Result<(), String> {
    let head_out = Command::new("git")
        .args(["rev-parse", "HEAD"])
        .current_dir(root)
        .output()
        .map_err(|e| format!("git rev-parse HEAD failed: {e}"))?;
    let head = String::from_utf8_lossy(&head_out.stdout).trim().to_string();
    let status_out = Command::new("git")
        .args(["status", "--porcelain", "--untracked-files=all", "--", "."])
        .current_dir(root)
        .output()
        .map_err(|e| format!("git status failed: {e}"))?;
    if !head_out.status.success()
        || !status_out.status.success()
        || head != commit
        || !status_out.stdout.is_empty()
        || !is_hex_sha40(commit)
    {
        return Err("Adapter release requires the exact clean committed source".into());
    }
    Ok(())
}

pub fn package_adapter(
    root: &Path,
    wasm: &Path,
    output: &Path,
    commit: &str,
    tag: Option<&str>,
) -> Result<Value, String> {
    let id = identity(root, tag)?;
    clean_source(root, commit)?;
    let data = read_bounded(wasm, 16 * 1024 * 1024)?;
    let (api, release) = wasm_identity(&data)?;

    let dep = id
        .cargo
        .get("dependencies")
        .and_then(|d| d.get("zed_extension_api"))
        .ok_or("Missing zed_extension_api dependency")?;
    let expected_api = dep
        .as_str()
        .or_else(|| dep.get("version").and_then(Value::as_str))
        .ok_or("Invalid zed_extension_api dependency")?;
    if !expected_api.starts_with('=') || api != &expected_api[1..] {
        return Err("WASM API version differs from the pinned dependency".into());
    }
    let expected_release = vec![
        EXTENSION_ID.to_string(),
        id.version.clone(),
        id.native.clone(),
    ];
    if release != expected_release {
        return Err(
            "WASM release metadata differs from the extension ID, version, or native pin".into(),
        );
    }
    if fs::symlink_metadata(output).is_ok() {
        return Err("Output must not already exist".into());
    }

    let mut manifest_text = String::from_utf8(read_bounded(
        &root.join("extension.toml"),
        32 * 1024 * 1024,
    )?)
    .map_err(|_| "extension.toml is not UTF-8")?;
    let expected_lib = json!({"kind": "Rust", "version": api});
    if let Some(lib) = id.manifest.get("lib") {
        if lib != &expected_lib {
            return Err("Extension library declaration differs from the compiled WASM API".into());
        }
    } else {
        manifest_text.push_str(&format!("\n[lib]\nkind = \"Rust\"\nversion = \"{api}\"\n"));
    }

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    files.insert("extension.toml".into(), manifest_text.into_bytes());
    files.insert("extension.wasm".into(), data);
    files.insert(
        "LICENSE".into(),
        read_bounded(&root.join("LICENSE"), 32 * 1024 * 1024)?,
    );

    let snippets = id
        .manifest
        .get("snippets")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or("Adapter manifest has no snippet resources")?;
    for item in snippets {
        let name = item
            .as_str()
            .ok_or("Unsafe or duplicate adapter resource path")?;
        if name.starts_with('/')
            || name.contains("..")
            || name.contains('\\')
            || name.contains(':')
            || name.contains("//")
            || !name.starts_with("snippets/")
            || !name.ends_with(".json")
            || files.contains_key(name)
        {
            return Err("Unsafe or duplicate adapter resource path".into());
        }
        let val = read_bounded(&root.join(name), 32 * 1024 * 1024)?;
        let parsed: Value =
            serde_json::from_slice(&val).map_err(|_| "Snippet resource must be a JSON object")?;
        if !parsed.is_object() {
            return Err("Snippet resource must be a JSON object".into());
        }
        files.insert(name.to_string(), val);
    }

    for (k, v) in dependency_notices(root)? {
        files.insert(k, v);
    }

    let mut file_hashes = Map::new();
    for (name, val) in &files {
        file_hashes.insert(name.clone(), Value::String(sha256_hex(val)));
    }
    let record = json!({
        "apiVersion": api,
        "editorAcceptance": "not-executed",
        "extensionId": EXTENSION_ID,
        "files": Value::Object(file_hashes),
        "kind": "zed-adapter",
        "nativeServerVersion": id.native,
        "schemaVersion": 1,
        "sourceCommit": commit,
        "target": "wasm32-wasip2",
        "version": id.version,
    });
    let encoded = format!("{}\n", serde_json::to_string_pretty(&record).unwrap()).into_bytes();
    files.insert("MANIFEST.json".into(), encoded.clone());

    let pkg_name = id.cargo["package"]["name"]
        .as_str()
        .ok_or("Missing package.name in Cargo.toml")?;
    let archive_name = format!("{pkg_name}-{}.zip", id.version);
    let mut prefixed = BTreeMap::new();
    for (name, val) in &files {
        prefixed.insert(format!("{EXTENSION_ID}/{name}"), val.clone());
    }
    let zip_bytes = zip_store::write_deterministic(&prefixed)?;

    let parent = output.parent().ok_or("Invalid output path")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let stage_root = parent.join(format!(".zed-package-{}-{stamp}", std::process::id()));
    let stage = stage_root.join("release");
    fs::create_dir_all(&stage).map_err(|e| e.to_string())?;

    let res = (|| -> Result<Value, String> {
        let archive_path = stage.join(&archive_name);
        fs::write(&archive_path, &zip_bytes).map_err(|e| e.to_string())?;
        fs::write(stage.join("zed-adapter.json"), &encoded).map_err(|e| e.to_string())?;

        let mut sums = BTreeMap::new();
        sums.insert(archive_name.clone(), sha256_hex(&zip_bytes));
        sums.insert("zed-adapter.json".to_string(), sha256_hex(&encoded));
        let mut sums_text = String::new();
        for (name, hash) in &sums {
            sums_text.push_str(&format!("{hash}  {name}\n"));
        }
        fs::write(stage.join("SHA256SUMS"), sums_text).map_err(|e| e.to_string())?;
        clean_source(root, commit)?;
        fs::rename(&stage, output).map_err(|e| format!("Failed activating output: {e}"))?;

        let mut out_val = record.as_object().cloned().unwrap();
        out_val.insert(
            "archive".into(),
            Value::String(output.join(&archive_name).to_string_lossy().to_string()),
        );
        Ok(Value::Object(out_val))
    })();

    let _ = fs::remove_dir_all(&stage_root);
    res
}
