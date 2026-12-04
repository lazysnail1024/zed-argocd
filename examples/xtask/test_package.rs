use crate::package::{read_bounded, sha256_hex};
use crate::{toml_min, zip_store};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn temp_dir(prefix: &str) -> Result<PathBuf, String> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("{prefix}{}-{stamp}", std::process::id()));
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    Ok(dir)
}

fn copy_tree(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if matches!(
            name_str.as_ref(),
            "target" | ".git" | "artifacts" | "__pycache__"
        ) {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        let meta = fs::symlink_metadata(&from).map_err(|e| e.to_string())?;
        if meta.is_dir() {
            copy_tree(&from, &to)?;
        } else if meta.is_file() {
            fs::copy(&from, &to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .arg("-c")
        .arg("commit.gpgsign=false")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|e| format!("git {:?} failed: {e}", args))?;
    if !out.status.success() {
        return Err(format!(
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn commit_all(root: &Path) -> Result<String, String> {
    git(root, &["add", "."])?;
    git(
        root,
        &[
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            "Zed package acceptance fixture",
        ],
    )?;
    git(root, &["rev-parse", "HEAD"])
}

fn leb(mut value: usize) -> Vec<u8> {
    let mut out = Vec::new();
    while value >= 128 {
        out.push(((value & 127) | 128) as u8);
        value >>= 7;
    }
    out.push(value as u8);
    out
}

fn custom_section(name: &str, payload: &[u8]) -> Vec<u8> {
    let mut body = leb(name.len());
    body.extend_from_slice(name.as_bytes());
    body.extend_from_slice(payload);
    let mut sec = vec![0u8];
    sec.extend_from_slice(&leb(body.len()));
    sec.extend_from_slice(&body);
    sec
}

fn find_subslice(haystack: &[u8], needle: &[u8], start: usize) -> Option<usize> {
    if needle.is_empty() || start + needle.len() > haystack.len() {
        return None;
    }
    haystack[start..]
        .windows(needle.len())
        .position(|w| w == needle)
        .map(|i| start + i)
}

fn replace_once(haystack: &[u8], needle: &[u8], replacement: &[u8]) -> Result<Vec<u8>, String> {
    let pos = find_subslice(haystack, needle, 0).ok_or("Missing expected bytes for mutation")?;
    let mut out = Vec::with_capacity(haystack.len() - needle.len() + replacement.len());
    out.extend_from_slice(&haystack[..pos]);
    out.extend_from_slice(replacement);
    out.extend_from_slice(&haystack[pos + needle.len()..]);
    Ok(out)
}

fn count_subslice(haystack: &[u8], needle: &[u8]) -> usize {
    let mut count = 0;
    let mut pos = 0;
    while let Some(idx) = find_subslice(haystack, needle, pos) {
        count += 1;
        pos = idx + needle.len();
    }
    count
}

fn verify_package(folder: &Path, source: &Path, wasm: &[u8], sha: &str) -> Result<Value, String> {
    let archives: Vec<PathBuf> = fs::read_dir(folder)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("zip"))
        .collect();
    if archives.len() != 1 {
        return Err("Expected one installable adapter ZIP".into());
    }
    let archive_path = &archives[0];
    let archive_name = archive_path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_string();

    let adapter_json_bytes =
        fs::read(folder.join("zed-adapter.json")).map_err(|e| e.to_string())?;
    let index: Value = serde_json::from_slice(&adapter_json_bytes).map_err(|e| e.to_string())?;
    let ext_text = fs::read_to_string(source.join("extension.toml")).map_err(|e| e.to_string())?;
    let extension = toml_min::parse(&ext_text)?;
    let ext_id = extension["id"].as_str().unwrap();
    let ext_ver = extension["version"].as_str().unwrap();
    let server = extension["language_servers"]
        .as_object()
        .unwrap()
        .keys()
        .next()
        .unwrap()
        .clone();
    let native_ver = fs::read_to_string(source.join("native-server-version"))
        .map_err(|e| e.to_string())?
        .trim()
        .to_string();

    if index["sourceCommit"].as_str() != Some(sha)
        || index["extensionId"].as_str() != Some(ext_id)
        || index["version"].as_str() != Some(ext_ver)
        || index["nativeServerVersion"].as_str() != Some(native_ver.as_str())
        || index["target"].as_str() != Some("wasm32-wasip2")
        || index["apiVersion"].as_str() != Some("0.7.0")
        || index["editorAcceptance"].as_str() != Some("not-executed")
    {
        return Err("zed-adapter.json metadata mismatch".into());
    }

    let sums_text = fs::read_to_string(folder.join("SHA256SUMS")).map_err(|e| e.to_string())?;
    let mut sums = BTreeMap::new();
    for line in sums_text.lines() {
        let (hash, name) = line.split_once("  ").ok_or("Malformed SHA256SUMS line")?;
        sums.insert(name.to_string(), hash.to_string());
    }
    let expected_sum_keys: BTreeSet<String> = [archive_name.clone(), "zed-adapter.json".into()]
        .into_iter()
        .collect();
    if sums.keys().cloned().collect::<BTreeSet<_>>() != expected_sum_keys {
        return Err("Unexpected SHA256SUMS entries".into());
    }
    for (name, expected) in &sums {
        let actual = sha256_hex(&fs::read(folder.join(name)).map_err(|e| e.to_string())?);
        if &actual != expected {
            return Err(format!("SHA256SUMS mismatch for {name}"));
        }
    }

    let zip_bytes = fs::read(archive_path).map_err(|e| e.to_string())?;
    let entries = zip_store::read_store(&zip_bytes)?;
    let prefix = format!("{ext_id}/");
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    for entry in &entries {
        if !entry.name.starts_with(&prefix) || entry.name.contains("..") {
            return Err(format!("Unexpected archive member: {}", entry.name));
        }
        if entry.external_attr != zip_store::UNIX_REGULAR_FILE_ATTR {
            return Err(format!("Unexpected file mode for {}", entry.name));
        }
        let rel = entry.name.strip_prefix(&prefix).unwrap().to_string();
        if !(matches!(
            rel.as_str(),
            "extension.wasm" | "extension.toml" | "LICENSE" | "MANIFEST.json"
        ) || rel.starts_with("snippets/")
            || rel.starts_with("licenses/"))
        {
            return Err(format!("Build or native source leaked into archive: {rel}"));
        }
        files.insert(rel, entry.data.clone());
    }

    let index_files = index["files"].as_object().unwrap();
    let mut expected_file_names: BTreeSet<String> = index_files.keys().cloned().collect();
    expected_file_names.insert("MANIFEST.json".into());
    if files.keys().cloned().collect::<BTreeSet<_>>() != expected_file_names {
        return Err("Archive file inventory differs from MANIFEST.json".into());
    }
    if files["MANIFEST.json"] != adapter_json_bytes {
        return Err("MANIFEST.json differs from zed-adapter.json".into());
    }
    for (name, expected) in index_files {
        if sha256_hex(&files[name]) != expected.as_str().unwrap() {
            return Err(format!("Archive payload hash mismatch for {name}"));
        }
    }
    if files["extension.wasm"] != wasm {
        return Err("Archive extension.wasm differs from compiled WASM".into());
    }

    let packed_manifest =
        toml_min::parse(std::str::from_utf8(&files["extension.toml"]).map_err(|e| e.to_string())?)?;
    if packed_manifest["id"].as_str() != Some(ext_id)
        || packed_manifest["lib"] != json!({"kind": "Rust", "version": "0.7.0"})
        || packed_manifest["language_servers"][&server]["language_ids"]
            != json!({"YAML": "yaml", "Helm": "helm"})
    {
        return Err("Packed extension.toml mismatch".into());
    }
    if files["LICENSE"] != fs::read(source.join("LICENSE")).map_err(|e| e.to_string())? {
        return Err("Packed LICENSE differs from source".into());
    }
    for snippet in packed_manifest["snippets"].as_array().unwrap() {
        let name = snippet.as_str().unwrap();
        if files[name] != fs::read(source.join(name)).map_err(|e| e.to_string())? {
            return Err(format!("Packed snippet differs: {name}"));
        }
        let parsed: Value = serde_json::from_slice(&files[name]).map_err(|e| e.to_string())?;
        if !parsed.is_object() || parsed.as_object().unwrap().is_empty() {
            return Err(format!("Empty or invalid snippet JSON: {name}"));
        }
    }

    let cargo_bin = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let meta_out = Command::new(&cargo_bin)
        .args([
            "metadata",
            "--locked",
            "--offline",
            "--format-version=1",
            "--filter-platform",
            "wasm32-wasip2",
        ])
        .current_dir(source)
        .output()
        .map_err(|e| e.to_string())?;
    if !meta_out.status.success() {
        return Err("cargo metadata failed during verification".into());
    }
    let metadata: Value = serde_json::from_slice(&meta_out.stdout).map_err(|e| e.to_string())?;
    let root_id = metadata["resolve"]["root"].as_str().unwrap();
    let mut expected_pkgs: BTreeMap<String, &Value> = BTreeMap::new();
    for p in metadata["packages"].as_array().unwrap() {
        if p["id"].as_str() != Some(root_id) {
            let key = format!(
                "{}-{}",
                p["name"].as_str().unwrap(),
                p["version"].as_str().unwrap()
            );
            expected_pkgs.insert(key, p);
        }
    }

    let notices: Value =
        serde_json::from_slice(&files["licenses/THIRD_PARTY.json"]).map_err(|e| e.to_string())?;
    let notice_arr = notices.as_array().unwrap();
    let seen_pkgs: BTreeSet<String> = notice_arr
        .iter()
        .map(|n| {
            format!(
                "{}-{}",
                n["name"].as_str().unwrap(),
                n["version"].as_str().unwrap()
            )
        })
        .collect();
    if seen_pkgs != expected_pkgs.keys().cloned().collect::<BTreeSet<_>>() {
        return Err("Dependency notice inventory is incomplete".into());
    }

    let pins: Value = serde_json::from_slice(
        &fs::read(source.join("licenses/upstream.json")).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    for notice in notice_arr {
        let key = format!(
            "{}-{}",
            notice["name"].as_str().unwrap(),
            notice["version"].as_str().unwrap()
        );
        let pkg = expected_pkgs[&key];
        let crate_dir = Path::new(pkg["manifest_path"].as_str().unwrap())
            .parent()
            .unwrap();
        if notice["license"] != pkg["license"] || notice["files"].as_object().unwrap().is_empty() {
            return Err(format!("Invalid license metadata for {key}"));
        }
        for (name, expected_hash) in notice["files"].as_object().unwrap() {
            let orig_path = if notice["source"]["kind"].as_str() == Some("upstream") {
                let vcs: Value = serde_json::from_slice(
                    &fs::read(crate_dir.join(".cargo_vcs_info.json")).map_err(|e| e.to_string())?,
                )
                .map_err(|e| e.to_string())?;
                if notice["source"]["commit"] != vcs["git"]["sha1"] {
                    return Err(format!("Upstream commit mismatch for {key}"));
                }
                source.join(pins[&key]["files"][name]["path"].as_str().unwrap())
            } else {
                let candidate = crate_dir.join(name);
                if candidate.exists() {
                    candidate
                } else {
                    crate_dir.join(pkg["license_file"].as_str().unwrap())
                }
            };
            let orig_bytes = fs::read(&orig_path).map_err(|e| e.to_string())?;
            let actual = &files[&format!("licenses/{key}/{name}")];
            if actual != &orig_bytes || sha256_hex(actual) != expected_hash.as_str().unwrap() {
                return Err(format!("License text mismatch for {key}/{name}"));
            }
        }
    }

    let rustc_bin = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let sysroot_out = Command::new(&rustc_bin)
        .args(["--print", "sysroot"])
        .current_dir(source)
        .output()
        .map_err(|e| e.to_string())?;
    let sysroot = PathBuf::from(String::from_utf8_lossy(&sysroot_out.stdout).trim());
    for name in ["Apache-2.0.txt", "MIT.txt"] {
        let orig = fs::read(sysroot.join("share/doc/rust/licenses").join(name))
            .map_err(|e| e.to_string())?;
        if files[&format!("licenses/rust/{name}")] != orig {
            return Err(format!("Rust license mismatch: {name}"));
        }
    }
    let copy_lib = fs::read(sysroot.join("share/doc/rust/COPYRIGHT-library.html"))
        .map_err(|e| e.to_string())?;
    if files["licenses/rust/COPYRIGHT-library.html"] != copy_lib {
        return Err("Rust COPYRIGHT-library.html mismatch".into());
    }

    let installed = folder.join("installed");
    zip_store::extract_store(&zip_bytes, &installed)?;
    let top: Vec<String> = fs::read_dir(&installed)
        .map_err(|e| e.to_string())?
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().to_string()))
        .collect();
    if top != vec![ext_id.to_string()] {
        return Err("Unexpected top-level extracted directory".into());
    }
    if fs::read(installed.join(ext_id).join("extension.wasm")).map_err(|e| e.to_string())? != wasm {
        return Err("Extracted extension.wasm differs".into());
    }

    Ok(json!({
        "archive": archive_name,
        "sha256": sha256_hex(&zip_bytes),
        "files": index_files.len(),
        "dependencies": notice_arr.len(),
    }))
}

pub fn run(root: &Path, wasm_path: &Path, output: &Path) -> Result<(), String> {
    let out = if output.is_absolute() {
        output.to_path_buf()
    } else {
        std::env::current_dir().unwrap().join(output)
    };
    if out.exists() {
        return Err(format!("Output already exists: {}", out.display()));
    }
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;

    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let original = read_bounded(wasm_path, 16 * 1024 * 1024)?;
    let mut cases: Vec<Value> = Vec::new();
    let mut pkg_summary: Value = Value::Null;
    let mut final_err: Option<String> = None;

    let scratch = temp_dir("zed-package-acceptance-")?;
    let result = (|| -> Result<(), String> {
        let source = scratch.join("source");
        copy_tree(root, &source)?;
        git(&source, &["init", "--quiet"])?;
        git(&source, &["config", "user.name", "Adapter acceptance"])?;
        git(
            &source,
            &["config", "user.email", "adapter-acceptance@example.invalid"],
        )?;
        git(&source, &["config", "core.autocrlf", "false"])?;
        let mut sha = commit_all(&source)?;

        let wasm = scratch.join("adapter.wasm");
        fs::write(&wasm, &original).map_err(|e| e.to_string())?;
        let manifest_path = source.join("extension.toml");
        let manifest_text = fs::read_to_string(&manifest_path).map_err(|e| e.to_string())?;
        let parsed_manifest = toml_min::parse(&manifest_text)?;
        let version = parsed_manifest["version"].as_str().unwrap().to_string();
        let ext_id = parsed_manifest["id"].as_str().unwrap().to_string();

        let mut invoke = |name: &str,
                          expected: i32,
                          message: Option<&str>,
                          tag: Option<String>,
                          commit_sha: &str|
         -> Result<PathBuf, String> {
            let destination = scratch.join(format!("result-{name}"));
            let tag_val = tag.unwrap_or_else(|| format!("v{version}"));
            let res = Command::new(&exe)
                .args([
                    "package",
                    "--wasm",
                    wasm.to_str().unwrap(),
                    "--output",
                    destination.to_str().unwrap(),
                    "--source-commit",
                    commit_sha,
                    "--tag",
                    &tag_val,
                ])
                .current_dir(&source)
                .output()
                .map_err(|e| format!("{name}: failed invoking xtask: {e}"))?;
            fs::write(out.join(format!("{name}.stdout")), &res.stdout)
                .map_err(|e| e.to_string())?;
            fs::write(out.join(format!("{name}.stderr")), &res.stderr)
                .map_err(|e| e.to_string())?;
            let stderr = String::from_utf8_lossy(&res.stderr);
            let code = res.status.code().unwrap_or(-1);
            let mut passed = code == expected && message.is_none_or(|m| stderr.contains(m));
            let mut row = json!({
                "name": name,
                "exitCode": code,
                "expectedExitCode": expected,
                "passed": passed,
            });
            if expected != 0 {
                let no_out = !destination.exists();
                passed = passed && no_out;
                row["noOutputOnFailure"] = Value::Bool(no_out);
                row["passed"] = Value::Bool(passed);
            }
            cases.push(row);
            if !passed {
                return Err(format!("{name}: exit={code}, stderr={stderr}"));
            }
            Ok(destination)
        };

        let first = invoke("real-wasm-package", 0, None, None, &sha)?;
        pkg_summary = verify_package(&first, &source, &original, &sha)?;
        let second = invoke("repeat-package", 0, None, None, &sha)?;
        let archive_name = pkg_summary["archive"].as_str().unwrap();
        for name in [archive_name, "zed-adapter.json", "SHA256SUMS"] {
            if fs::read(first.join(name)).map_err(|e| e.to_string())?
                != fs::read(second.join(name)).map_err(|e| e.to_string())?
            {
                return Err(format!("Packaging was not deterministic for {name}"));
            }
        }

        invoke(
            "wrong-source-commit",
            2,
            Some("exact clean committed source"),
            None,
            &"0".repeat(40),
        )?;
        invoke(
            "wrong-release-tag",
            2,
            Some("Release tag"),
            Some(format!("zed-v{version}")),
            &sha,
        )?;

        let cargo_path = source.join("Cargo.toml");
        let native_path = source.join("native-server-version");
        let snippets = parsed_manifest["snippets"].as_array().unwrap();
        let first_snippet = snippets[0].as_str().unwrap().to_string();
        let upstream: Value = serde_json::from_slice(
            &fs::read(source.join("licenses/upstream.json")).map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let first_pin = upstream.as_object().unwrap().values().next().unwrap();
        let legal_rel = first_pin["files"]
            .as_object()
            .unwrap()
            .values()
            .next()
            .unwrap()["path"]
            .as_str()
            .unwrap();
        let legal_path = source.join(legal_rel);
        let cargo_bytes = fs::read(&cargo_path).map_err(|e| e.to_string())?;
        let legal_bytes = fs::read(&legal_path).map_err(|e| e.to_string())?;

        let changes: Vec<(&str, PathBuf, Vec<u8>, &str)> = vec![
            (
                "wrong-extension-id",
                manifest_path.clone(),
                manifest_text
                    .replacen("id = \"", "id = \"other-", 1)
                    .into_bytes(),
                "Unexpected extension ID",
            ),
            (
                "wrong-language-id",
                manifest_path.clone(),
                manifest_text
                    .replace("Helm = \"helm\"", "Helm = \"yaml\"")
                    .into_bytes(),
                "language IDs",
            ),
            (
                "wrong-cargo-version",
                cargo_path.clone(),
                replace_once(&cargo_bytes, version.as_bytes(), b"9.9.8-alpha.1")?,
                "Cargo and extension versions",
            ),
            (
                "stale-native-pin",
                native_path.clone(),
                b"9.9.8-alpha.1\n".to_vec(),
                "WASM release metadata",
            ),
            (
                "wrong-download-capability",
                manifest_path.clone(),
                manifest_text
                    .replacen(
                        "[\"lazysnail1024\", \"argocd-lsp\",",
                        "[\"lazysnail1024\", \"zed-argocd\",",
                        1,
                    )
                    .into_bytes(),
                "download capability",
            ),
            (
                "wrong-library-api",
                manifest_path.clone(),
                format!("{manifest_text}\n[lib]\nkind=\"Rust\"\nversion=\"9.9.9\"\n").into_bytes(),
                "library declaration",
            ),
            (
                "unsafe-resource",
                manifest_path.clone(),
                manifest_text
                    .replace(&first_snippet, "../outside.json")
                    .into_bytes(),
                "Unsafe or duplicate adapter resource",
            ),
            (
                "duplicate-resource",
                manifest_path.clone(),
                manifest_text
                    .replace(
                        &format!("snippets = [\"{first_snippet}\"]"),
                        &format!("snippets = [\"{first_snippet}\", \"{first_snippet}\"]"),
                    )
                    .into_bytes(),
                "Unsafe or duplicate adapter resource",
            ),
            (
                "invalid-snippet",
                source.join(&first_snippet),
                b"[]".to_vec(),
                "Snippet resource must be a JSON object",
            ),
            (
                "tampered-original-license",
                legal_path.clone(),
                [legal_bytes.as_slice(), b"changed"].concat(),
                "upstream license checksum mismatch",
            ),
        ];

        for (name, path, replacement, expected) in changes {
            let backup = fs::read(&path).map_err(|e| e.to_string())?;
            fs::write(&path, replacement).map_err(|e| e.to_string())?;
            sha = commit_all(&source)?;
            invoke(name, 2, Some(expected), None, &sha)?;
            fs::write(&path, backup).map_err(|e| e.to_string())?;
            sha = commit_all(&source)?;
        }

        let readme = source.join("README.md");
        let readme_before = fs::read(&readme).map_err(|e| e.to_string())?;
        fs::write(
            &readme,
            [readme_before.as_slice(), b"dirty source\n"].concat(),
        )
        .map_err(|e| e.to_string())?;
        invoke(
            "dirty-adapter-source",
            2,
            Some("exact clean committed source"),
            None,
            &sha,
        )?;
        fs::write(&readme, readme_before).map_err(|e| e.to_string())?;

        let snippet_path = source.join(&first_snippet);
        let snippet_backup = fs::read(&snippet_path).map_err(|e| e.to_string())?;
        fs::remove_file(&snippet_path).map_err(|e| e.to_string())?;
        sha = commit_all(&source)?;
        invoke(
            "missing-snippet",
            2,
            Some("bounded regular file"),
            None,
            &sha,
        )?;
        fs::write(&snippet_path, snippet_backup).map_err(|e| e.to_string())?;
        sha = commit_all(&source)?;

        let api_tag = b"zed:api-version";
        let api_at =
            find_subslice(&original, api_tag, 0).ok_or("Missing zed:api-version")? + api_tag.len();
        let mut wrong_api = original.clone();
        wrong_api[api_at..api_at + 6].copy_from_slice(b"\0\0\0\x08\0\0");
        let nested = find_subslice(&original, b"\0asm", 4).ok_or("Missing nested WASM module")?;
        let mut bad_nested = original.clone();
        bad_nested[nested..nested + 4].copy_from_slice(b"BAD!");

        let native_bytes = fs::read(&native_path).map_err(|e| e.to_string())?;
        let mut release = Vec::new();
        release.extend_from_slice(ext_id.as_bytes());
        release.push(b'\n');
        release.extend_from_slice(version.as_bytes());
        release.push(b'\n');
        release.extend_from_slice(&native_bytes);
        let release_section = [b"argo:release".as_slice(), &release].concat();
        if count_subslice(&original, &release_section) != 1 {
            return Err("Expected one compiler-emitted release metadata section".into());
        }
        let wrong_ver = format!(
            "{}{}",
            if version.starts_with('9') { '8' } else { '9' },
            &version[1..]
        );
        let mut wrong_release = Vec::new();
        wrong_release.extend_from_slice(ext_id.as_bytes());
        wrong_release.push(b'\n');
        wrong_release.extend_from_slice(wrong_ver.as_bytes());
        wrong_release.push(b'\n');
        wrong_release.extend_from_slice(&native_bytes);

        let variants: Vec<(&str, Vec<u8>, &str)> = vec![
            (
                "truncated-wasm",
                original[..original.len() - 1].to_vec(),
                "WASM",
            ),
            (
                "native-bytes",
                b"not a WASM component".to_vec(),
                "wasm32-wasip2",
            ),
            (
                "core-module-instead-of-component",
                b"\0asm\x01\0\0\0".to_vec(),
                "wasm32-wasip2",
            ),
            ("invalid-nested-header", bad_nested, "nested WASM header"),
            (
                "missing-api-section",
                replace_once(&original, b"zed:api-version", b"bad:api-version")?,
                "Missing or duplicate",
            ),
            ("wrong-api-section", wrong_api, "API version differs"),
            (
                "duplicate-api-section",
                [
                    original.as_slice(),
                    &custom_section("zed:api-version", b"\0\0\0\x07\0\0"),
                ]
                .concat(),
                "Missing or duplicate",
            ),
            (
                "invalid-api-length",
                [
                    replace_once(&original, b"zed:api-version", b"bad:api-version")?.as_slice(),
                    &custom_section("zed:api-version", b"short"),
                ]
                .concat(),
                "Invalid Zed API version section",
            ),
            (
                "wrong-wasm-adapter-version",
                replace_once(
                    &original,
                    &release_section,
                    &[b"argo:release".as_slice(), &wrong_release].concat(),
                )?,
                "WASM release metadata",
            ),
            (
                "wrong-wasm-extension-id",
                replace_once(
                    &original,
                    &release_section,
                    &[b"argo:release".as_slice(), b"x", &release[1..]].concat(),
                )?,
                "WASM release metadata",
            ),
            (
                "duplicate-release-section",
                [
                    original.as_slice(),
                    &custom_section("argo:release", &release),
                ]
                .concat(),
                "Missing or duplicate",
            ),
            (
                "missing-release-section",
                replace_once(&original, b"argo:release", b"gone:release")?,
                "Missing or duplicate",
            ),
            (
                "overflowing-section-length",
                b"\0asm\x0d\0\x01\0\0\xff\xff\xff\xff\x1f".to_vec(),
                "Overflowing WASM length",
            ),
        ];

        for (name, data, expected) in variants {
            fs::write(&wasm, data).map_err(|e| e.to_string())?;
            invoke(name, 2, Some(expected), None, &sha)?;
        }
        fs::write(&wasm, &original).map_err(|e| e.to_string())?;
        Ok(())
    })();
    let _ = fs::remove_dir_all(&scratch);

    if let Err(e) = result {
        final_err = Some(e);
    }
    let passed = final_err.is_none()
        && !cases.is_empty()
        && cases.iter().all(|c| c["passed"].as_bool() == Some(true));
    let report = json!({
        "passed": passed,
        "cases": cases,
        "package": pkg_summary,
        "wasmSHA256": sha256_hex(&original),
        "error": final_err,
    });
    fs::write(
        out.join("report.json"),
        format!("{}\n", serde_json::to_string_pretty(&report).unwrap()),
    )
    .map_err(|e| e.to_string())?;
    println!(
        "{}",
        json!({"passed": passed, "cases": report["cases"].as_array().unwrap().len(), "package": report["package"], "error": report["error"]})
    );
    if passed {
        Ok(())
    } else {
        Err(final_err.unwrap_or_else(|| "test-package failed".into()))
    }
}
