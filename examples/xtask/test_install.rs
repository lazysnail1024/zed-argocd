use crate::package::{is_hex_sha40, sha256_hex, NATIVE_OWNER, NATIVE_REPO};
use crate::{toml_min, zip_store};
use serde_json::{json, Value};
use std::collections::BTreeMap;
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

fn copy_dir_all(src: &Path, dst: &Path) -> Result<(), String> {
    fs::create_dir_all(dst).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(src).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir_all(&from, &to)?;
        } else {
            fs::copy(&from, &to).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

fn snapshot_tree(folder: &Path) -> Result<Option<BTreeMap<String, String>>, String> {
    if !folder.exists() {
        return Ok(None);
    }
    let mut map = BTreeMap::new();
    fn walk(base: &Path, cur: &Path, map: &mut BTreeMap<String, String>) -> Result<(), String> {
        for entry in fs::read_dir(cur).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let path = entry.path();
            if path.is_dir() {
                walk(base, &path, map)?;
            } else if path.is_file() {
                let rel = path
                    .strip_prefix(base)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                map.insert(
                    rel,
                    sha256_hex(&fs::read(&path).map_err(|e| e.to_string())?),
                );
            }
        }
        Ok(())
    }
    walk(folder, folder, &mut map)?;
    Ok(Some(map))
}

fn check_identity(
    folder: &Path,
    id: &str,
    version: &str,
    source_version: &str,
    expected_source: &str,
    native_version: &str,
) -> Result<(), String> {
    let manifest: Value =
        serde_json::from_slice(&fs::read(folder.join("MANIFEST.json")).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
    if manifest["extensionId"].as_str() != Some(id) || manifest["version"].as_str() != Some(version)
    {
        return Err("Installed MANIFEST.json extensionId/version mismatch".into());
    }
    if fs::metadata(folder.join("extension.wasm"))
        .map_err(|e| e.to_string())?
        .len()
        <= 1000
    {
        return Err("Installed extension.wasm is unexpectedly small".into());
    }
    if !folder.join("extension.toml").is_file() {
        return Err("Installed extension.toml is missing".into());
    }
    if version == source_version {
        if manifest["sourceCommit"].as_str() != Some(expected_source) {
            return Err("Installed adapter source differs from expected commit".into());
        }
        if manifest["nativeServerVersion"].as_str() != Some(native_version) {
            return Err("Installed adapter native pin differs".into());
        }
    }
    for (name, digest) in manifest["files"].as_object().unwrap() {
        let p = folder.join(name);
        if !p.is_file()
            || sha256_hex(&fs::read(&p).map_err(|e| e.to_string())?) != digest.as_str().unwrap()
        {
            return Err(format!("Installed payload differs: {name}"));
        }
    }
    Ok(())
}

fn check_installer_defaults(root: &Path, version: &str) -> Result<(), String> {
    let sh = fs::read_to_string(root.join("install.sh")).map_err(|e| e.to_string())?;
    let sh_versions: Vec<&str> = sh
        .lines()
        .filter_map(|l| l.strip_prefix("version="))
        .collect();
    if sh_versions != vec![version] {
        return Err("Shell installer default differs from source adapter version".into());
    }
    let ps1 = fs::read_to_string(root.join("install.ps1")).map_err(|e| e.to_string())?;
    let ps1_versions: Vec<&str> = ps1
        .lines()
        .filter_map(|l| {
            let trimmed = l.trim();
            let rest = trimmed.strip_prefix("[string]$Version = '")?;
            rest.strip_suffix("',")
        })
        .collect();
    if ps1_versions != vec![version] {
        return Err("PowerShell installer default differs from source adapter version".into());
    }
    Ok(())
}

fn gh_api_json(path: &str) -> Result<Value, String> {
    let out = Command::new("gh")
        .args(["api", path])
        .output()
        .map_err(|e| format!("gh api {path} failed: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "gh api {path} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    serde_json::from_slice(&out.stdout).map_err(|e| e.to_string())
}

fn download_release(
    repo: &str,
    version: &str,
    output: &Path,
    report_dir: Option<&Path>,
    downloads: &mut Vec<Value>,
) -> Result<String, String> {
    fs::create_dir_all(output).map_err(|e| e.to_string())?;
    let repo_name = repo.split('/').next_back().unwrap();
    let archive_name = format!("{repo_name}-{version}.zip");
    let tag = format!("v{version}");
    let base = format!("https://github.com/{repo}/releases/download/{tag}");
    let release = gh_api_json(&format!("/repos/{repo}/releases/tags/{tag}"))?;
    if release["tag_name"].as_str() != Some(tag.as_str())
        || release["draft"].as_bool() != Some(false)
        || release["published_at"].as_str().unwrap_or("").is_empty()
    {
        return Err("Wrong or unpublished adapter release".into());
    }
    let assets = release["assets"]
        .as_array()
        .ok_or("Missing release assets")?;
    for asset in ["SHA256SUMS", archive_name.as_str()] {
        let matches: Vec<&Value> = assets
            .iter()
            .filter(|a| a["name"].as_str() == Some(asset))
            .collect();
        if matches.len() != 1 || matches[0]["state"].as_str() != Some("uploaded") {
            return Err(format!("Missing or duplicated release asset: {asset}"));
        }
        let dest = output.join(asset);
        let status = Command::new("curl")
            .args([
                "-fLsS",
                "--retry",
                "3",
                "--connect-timeout",
                "15",
                "--max-time",
                "120",
                "-H",
                "User-Agent: zed-install-e2e",
                &format!("{base}/{asset}"),
                "-o",
            ])
            .arg(&dest)
            .status()
            .map_err(|e| e.to_string())?;
        if !status.success() {
            return Err(format!("Failed downloading {base}/{asset}"));
        }
        if let Some(rep) = report_dir {
            let retained = rep.join("downloads").join(version);
            fs::create_dir_all(&retained).map_err(|e| e.to_string())?;
            fs::copy(&dest, retained.join(asset)).map_err(|e| e.to_string())?;
        }
        downloads.push(json!({
            "releaseID": release["id"],
            "tag": release["tag_name"],
            "assetID": matches[0]["id"],
            "url": format!("{base}/{asset}"),
            "sha256": sha256_hex(&fs::read(&dest).map_err(|e| e.to_string())?),
        }));
    }
    let digest = sha256_hex(&fs::read(output.join(&archive_name)).map_err(|e| e.to_string())?);
    let sums = fs::read_to_string(output.join("SHA256SUMS")).map_err(|e| e.to_string())?;
    let expected_line = format!("{digest}  {archive_name}");
    if sums.lines().filter(|l| *l == expected_line).count() != 1 {
        return Err(format!("Published SHA256SUMS mismatch: {archive_name}"));
    }
    Ok(archive_name)
}

fn find_older_release(repo: &str, current_version: &str) -> Option<String> {
    let releases = gh_api_json(&format!("/repos/{repo}/releases?per_page=30")).ok()?;
    let repo_name = repo.split('/').next_back()?;
    for release in releases.as_array()? {
        let tag = release["tag_name"].as_str()?;
        if release["draft"].as_bool() == Some(false)
            && !release["published_at"].as_str().unwrap_or("").is_empty()
            && tag.starts_with('v')
            && tag != format!("v{current_version}")
        {
            let ver = tag.trim_start_matches('v');
            let expected_archive = format!("{repo_name}-{ver}.zip");
            let names: Vec<&str> = release["assets"]
                .as_array()?
                .iter()
                .filter(|a| a["state"].as_str() == Some("uploaded"))
                .filter_map(|a| a["name"].as_str())
                .collect();
            if names.contains(&"SHA256SUMS") && names.contains(&expected_archive.as_str()) {
                return Some(ver.to_string());
            }
        }
    }
    None
}

pub fn run(
    root: &Path,
    source_commit: &str,
    assets_dir: Option<&Path>,
    report_dir: Option<&Path>,
) -> Result<(), String> {
    if !is_hex_sha40(source_commit) {
        return Err("Expected 40-char lowercase hex --source-commit".into());
    }
    let ext = toml_min::parse(
        &fs::read_to_string(root.join("extension.toml")).map_err(|e| e.to_string())?,
    )?;
    let id = ext["id"].as_str().unwrap().to_string();
    let version = ext["version"].as_str().unwrap().to_string();
    let repo = ext["repository"]
        .as_str()
        .unwrap()
        .trim_start_matches("https://github.com/")
        .to_string();
    let repo_name = repo.split('/').next_back().unwrap().to_string();
    let archive_name = format!("{repo_name}-{version}.zip");
    let native_version = fs::read_to_string(root.join("native-server-version"))
        .map_err(|e| e.to_string())?
        .trim()
        .to_string();
    let is_windows = cfg!(windows);
    let script = root.join(if is_windows {
        "install.ps1"
    } else {
        "install.sh"
    });
    let mode = if assets_dir.is_some() {
        "candidate-assets"
    } else {
        "published-release"
    };

    if let Some(rep) = report_dir {
        fs::create_dir_all(rep).map_err(|e| e.to_string())?;
        fs::write(
            rep.join("report.json"),
            format!(
                "{}\n",
                serde_json::to_string_pretty(&json!({
                    "passed": false,
                    "status": "running",
                    "sourceCommit": source_commit,
                }))
                .unwrap()
            ),
        )
        .map_err(|e| e.to_string())?;
    }

    let mut cases: Vec<Value> = Vec::new();
    let mut downloads: Vec<Value> = Vec::new();
    let mut native_release_id: Value = Value::Null;

    let run_result = (|| -> Result<(), String> {
        check_installer_defaults(root, &version)?;

        if assets_dir.is_none() {
            let native_repo = format!("{NATIVE_OWNER}/{NATIVE_REPO}");
            let native = gh_api_json(&format!(
                "/repos/{native_repo}/releases/tags/v{native_version}"
            ))?;
            if native["tag_name"].as_str() != Some(format!("v{native_version}").as_str())
                || native["draft"].as_bool() != Some(false)
                || native["published_at"].as_str().unwrap_or("").is_empty()
            {
                return Err("Native release is missing or unpublished".into());
            }
            let assets = native["assets"].as_array().ok_or("Missing native assets")?;
            let mut required = vec!["SHA256SUMS".to_string()];
            for platform in [
                "linux-amd64",
                "linux-arm64",
                "darwin-amd64",
                "darwin-arm64",
                "windows-amd64",
            ] {
                let suffix = if platform.starts_with("windows-") {
                    ".exe"
                } else {
                    ""
                };
                required.push(format!("argocd-ls-{native_version}-{platform}{suffix}"));
            }
            for name in &required {
                let matches: Vec<&Value> = assets
                    .iter()
                    .filter(|a| a["name"].as_str() == Some(name.as_str()))
                    .collect();
                if matches.len() != 1
                    || matches[0]["state"].as_str() != Some("uploaded")
                    || matches[0]["size"].as_i64().unwrap_or(0) <= 0
                {
                    return Err(format!("Missing native platform asset: {name}"));
                }
            }
            native_release_id = native["id"].clone();
        }

        let tmp = temp_dir("zed-alpha-file-install-")?;
        let inner = (|| -> Result<(), String> {
            let home = tmp.join("User Home With Spaces");
            fs::create_dir_all(&home).map_err(|e| e.to_string())?;
            let xdg_data = tmp.join("XDG Data With Spaces");
            let local_app = tmp.join("Local App Data With Spaces");
            let installed = if is_windows {
                local_app.join("Zed").join("extensions").join("installed")
            } else if cfg!(target_os = "macos") {
                home.join("Library/Application Support/Zed/extensions/installed")
            } else {
                xdg_data.join("zed/extensions/installed")
            };
            let target = installed.join(&id);
            let state_dir = installed.parent().unwrap().join(".alpha-installer");
            let previous = state_dir.join(format!("{id}.previous"));

            let base_env: BTreeMap<String, String> = {
                let mut m: BTreeMap<String, String> = std::env::vars().collect();
                m.insert("HOME".into(), home.to_string_lossy().to_string());
                m.insert(
                    "XDG_DATA_HOME".into(),
                    xdg_data.to_string_lossy().to_string(),
                );
                m.insert(
                    "LOCALAPPDATA".into(),
                    local_app.to_string_lossy().to_string(),
                );
                m
            };

            let mut run_case = |label: &str,
                                options: &[String],
                                expected_success: bool,
                                script_path: &Path,
                                proc_env: &BTreeMap<String, String>,
                                windows_host: &str|
             -> Result<String, String> {
                let mut cmd = if is_windows {
                    let mut c = Command::new(windows_host);
                    c.args([
                        "-NoProfile",
                        "-NonInteractive",
                        "-ExecutionPolicy",
                        "Bypass",
                        "-File",
                    ]);
                    c.arg(script_path);
                    c.args(options);
                    c
                } else {
                    let mut c = Command::new("sh");
                    c.arg(script_path);
                    c.args(options);
                    c
                };
                cmd.env_clear();
                for (k, v) in proc_env {
                    cmd.env(k, v);
                }
                let out = cmd
                    .output()
                    .map_err(|e| format!("{label}: failed running installer: {e}"))?;
                let code = out.status.code().unwrap_or(-1);
                let stdout = String::from_utf8_lossy(&out.stdout).to_string();
                let stderr = String::from_utf8_lossy(&out.stderr).to_string();
                let combined = format!("{stdout}{stderr}");
                let tail: String = combined
                    .chars()
                    .rev()
                    .take(800)
                    .collect::<String>()
                    .chars()
                    .rev()
                    .collect();
                let ok = (code == 0) == expected_success;
                cases.push(json!({
                    "case": label,
                    "exitCode": code,
                    "expectedSuccess": expected_success,
                    "passed": ok,
                    "output": tail,
                }));
                if let Some(rep) = report_dir {
                    fs::write(rep.join(format!("{label}.stdout")), &stdout)
                        .map_err(|e| e.to_string())?;
                    fs::write(rep.join(format!("{label}.stderr")), &stderr)
                        .map_err(|e| e.to_string())?;
                }
                if !ok {
                    return Err(format!("{label}: exit={code}\n{stdout}\n{stderr}"));
                }
                if state_dir.exists() {
                    let stage_prefix = format!(".{id}.install.");
                    for entry in fs::read_dir(&state_dir).map_err(|e| e.to_string())? {
                        let name = entry.map_err(|e| e.to_string())?.file_name();
                        if name.to_string_lossy().starts_with(&stage_prefix) {
                            return Err(format!("{label}: staging directory was not cleaned"));
                        }
                    }
                }
                let mut entries: Vec<String> = fs::read_dir(&installed)
                    .map_err(|e| e.to_string())?
                    .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().to_string()))
                    .collect();
                entries.sort();
                if entries != vec![id.clone()] {
                    return Err(format!(
                        "{label}: unexpected entries in installed dir: {:?}",
                        entries
                    ));
                }
                Ok(stdout)
            };

            let assets_opts = |dir: &Path| -> Vec<String> {
                vec![
                    if is_windows {
                        "-AssetsDir".into()
                    } else {
                        "--assets-dir".into()
                    },
                    dir.to_string_lossy().to_string(),
                ]
            };
            let rollback_opts: Vec<String> = vec![if is_windows {
                "-Rollback".into()
            } else {
                "--rollback".into()
            }];

            let assets = tmp.join("actual release assets");
            if let Some(cand) = assets_dir {
                fs::create_dir_all(&assets).map_err(|e| e.to_string())?;
                for name in ["SHA256SUMS", archive_name.as_str()] {
                    fs::copy(cand.join(name), assets.join(name)).map_err(|e| e.to_string())?;
                }
                run_case(
                    "initial-offline-install",
                    &assets_opts(&assets),
                    true,
                    &script,
                    &base_env,
                    "powershell.exe",
                )?;
            } else {
                run_case(
                    "online-real-release",
                    &[],
                    true,
                    &script,
                    &base_env,
                    "powershell.exe",
                )?;
                download_release(&repo, &version, &assets, report_dir, &mut downloads)?;
            }

            check_identity(
                &target,
                &id,
                &version,
                &version,
                source_commit,
                &native_version,
            )?;
            let original = snapshot_tree(&target)?;
            if original.is_none() || previous.exists() {
                return Err("Unexpected initial install state".into());
            }
            let original_mtime = fs::metadata(target.join("extension.wasm"))
                .map_err(|e| e.to_string())?
                .modified()
                .map_err(|e| e.to_string())?;

            run_case(
                "no-backup-rollback-refused",
                &rollback_opts,
                false,
                &script,
                &base_env,
                "powershell.exe",
            )?;
            if snapshot_tree(&target)? != original {
                return Err("Failed rollback mutated installed directory".into());
            }

            let idemp_out = run_case(
                "idempotent-reinstall",
                &assets_opts(&assets),
                true,
                &script,
                &base_env,
                "powershell.exe",
            )?;
            if !idemp_out.contains("Already installed")
                || snapshot_tree(&target)? != original
                || previous.exists()
            {
                return Err(format!("Idempotence check failed: {idemp_out}"));
            }
            let after_mtime = fs::metadata(target.join("extension.wasm"))
                .map_err(|e| e.to_string())?
                .modified()
                .map_err(|e| e.to_string())?;
            if after_mtime != original_mtime {
                return Err("Idempotent reinstall modified extension.wasm timestamp".into());
            }

            let older = if assets_dir.is_none() {
                find_older_release(&repo, &version)
            } else {
                None
            };
            if let Some(older_ver) = older {
                let older_assets = tmp.join("older real release assets");
                download_release(&repo, &older_ver, &older_assets, report_dir, &mut downloads)?;
                let mut opts = vec![
                    if is_windows {
                        "-Version".into()
                    } else {
                        "--version".into()
                    },
                    older_ver.clone(),
                ];
                opts.extend(assets_opts(&older_assets));
                run_case(
                    "install-real-older-release",
                    &opts,
                    true,
                    &script,
                    &base_env,
                    "powershell.exe",
                )?;
                check_identity(
                    &target,
                    &id,
                    &older_ver,
                    &version,
                    source_commit,
                    &native_version,
                )?;
            } else {
                fs::write(target.join("old-adapter-marker.txt"), "previous install\n")
                    .map_err(|e| e.to_string())?;
            }
            let old = snapshot_tree(&target)?;
            run_case(
                "upgrade-and-retain-backup",
                &assets_opts(&assets),
                true,
                &script,
                &base_env,
                "powershell.exe",
            )?;
            if snapshot_tree(&target)? != original || snapshot_tree(&previous)? != old {
                return Err("Upgrade/backup state mismatch".into());
            }
            run_case(
                "explicit-rollback",
                &rollback_opts,
                true,
                &script,
                &base_env,
                "powershell.exe",
            )?;
            if snapshot_tree(&target)? != old || snapshot_tree(&previous)? != original {
                return Err("Rollback state mismatch".into());
            }
            run_case(
                "rollback-is-reversible",
                &rollback_opts,
                true,
                &script,
                &base_env,
                "powershell.exe",
            )?;
            if snapshot_tree(&target)? != original || snapshot_tree(&previous)? != old {
                return Err("Reversible rollback state mismatch".into());
            }

            let check_unchanged = || -> Result<(), String> {
                if snapshot_tree(&target)? != original || snapshot_tree(&previous)? != old {
                    return Err("Rejected install mutated active or backup tree".into());
                }
                Ok(())
            };

            // 1. Mismatched checksum
            let bad_hash = tmp.join("bad checksum");
            copy_dir_all(&assets, &bad_hash)?;
            let orig_hash =
                sha256_hex(&fs::read(assets.join(&archive_name)).map_err(|e| e.to_string())?);
            let sums_text =
                fs::read_to_string(bad_hash.join("SHA256SUMS")).map_err(|e| e.to_string())?;
            fs::write(
                bad_hash.join("SHA256SUMS"),
                sums_text.replace(&orig_hash, &"0".repeat(64)),
            )
            .map_err(|e| e.to_string())?;
            run_case(
                "reject-mismatched-checksum",
                &assets_opts(&bad_hash),
                false,
                &script,
                &base_env,
                "powershell.exe",
            )?;
            check_unchanged()?;

            // 2. Corrupt downloaded archive
            let bad_zip = tmp.join("corrupt downloaded archive");
            copy_dir_all(&assets, &bad_zip)?;
            let mut corrupted = fs::read(bad_zip.join(&archive_name)).map_err(|e| e.to_string())?;
            corrupted.extend_from_slice(b"corrupt!");
            fs::write(bad_zip.join(&archive_name), corrupted).map_err(|e| e.to_string())?;
            run_case(
                "reject-corrupt-download",
                &assets_opts(&bad_zip),
                false,
                &script,
                &base_env,
                "powershell.exe",
            )?;
            check_unchanged()?;

            // 3. Invalid ZIP with matching checksum
            let bad_payload = tmp.join("invalid zip with matching checksum");
            copy_dir_all(&assets, &bad_payload)?;
            fs::write(bad_payload.join(&archive_name), b"invalid zip")
                .map_err(|e| e.to_string())?;
            let bad_sum = sha256_hex(b"invalid zip");
            fs::write(
                bad_payload.join("SHA256SUMS"),
                format!("{bad_sum}  {archive_name}\n"),
            )
            .map_err(|e| e.to_string())?;
            run_case(
                "reject-invalid-zip-even-when-hash-matches",
                &assets_opts(&bad_payload),
                false,
                &script,
                &base_env,
                "powershell.exe",
            )?;
            check_unchanged()?;

            // 4. Wrong adapter identity with matching checksum
            let bad_identity = tmp.join("wrong identity with matching checksum");
            copy_dir_all(&assets, &bad_identity)?;
            let orig_zip = fs::read(bad_identity.join(&archive_name)).map_err(|e| e.to_string())?;
            let mut mutated_entries = BTreeMap::new();
            for entry in zip_store::read_store(&orig_zip)? {
                let data = if entry.name == format!("{id}/MANIFEST.json") {
                    let s = String::from_utf8(entry.data).map_err(|e| e.to_string())?;
                    s.replace(
                        &format!("\"extensionId\": \"{id}\""),
                        "\"extensionId\": \"wrong-lsp\"",
                    )
                    .into_bytes()
                } else {
                    entry.data
                };
                mutated_entries.insert(entry.name, data);
            }
            let mutated_zip = zip_store::write_deterministic(&mutated_entries)?;
            fs::write(bad_identity.join(&archive_name), &mutated_zip).map_err(|e| e.to_string())?;
            fs::write(
                bad_identity.join("SHA256SUMS"),
                format!("{}  {archive_name}\n", sha256_hex(&mutated_zip)),
            )
            .map_err(|e| e.to_string())?;
            run_case(
                "reject-wrong-adapter-identity",
                &assets_opts(&bad_identity),
                false,
                &script,
                &base_env,
                "powershell.exe",
            )?;
            check_unchanged()?;

            // 5. Activation fault injection and recovery
            let injected = tmp.join(script.file_name().unwrap());
            let contents = fs::read_to_string(&script)
                .map_err(|e| e.to_string())?
                .replace("\r\n", "\n");
            let (anchor, mutation) = if is_windows {
                (
                    "    Move-Item -LiteralPath $staged -Destination $target\n    $activated = $true",
                    "    throw \"injected activation failure\"\n    $activated = $true",
                )
            } else {
                (
                    "mv \"$staged\" \"$target\"\nactivated=true",
                    "false # injected activation failure\nactivated=true",
                )
            };
            if contents.matches(anchor).count() != 1 {
                return Err("Activation fault injection lost its target".into());
            }
            fs::write(&injected, contents.replace(anchor, mutation)).map_err(|e| e.to_string())?;
            fs::write(target.join("need-replacement.txt"), "mutated\n")
                .map_err(|e| e.to_string())?;
            let before_failure = snapshot_tree(&target)?;
            run_case(
                "recover-after-activation-failure",
                &assets_opts(&assets),
                false,
                &injected,
                &base_env,
                "powershell.exe",
            )?;
            if snapshot_tree(&target)? != before_failure || snapshot_tree(&previous)? != old {
                return Err("Activation failure did not restore prior state".into());
            }
            run_case(
                "repair-after-failure",
                &assets_opts(&assets),
                true,
                &script,
                &base_env,
                "powershell.exe",
            )?;
            if snapshot_tree(&target)? != original || snapshot_tree(&previous)? != before_failure {
                return Err("Repair after failure state mismatch".into());
            }

            // 6. Hard interruption leaves only previous backup
            fs::rename(&target, tmp.join("active-before-interruption"))
                .map_err(|e| e.to_string())?;
            run_case(
                "recover-missing-active-directory",
                &assets_opts(&assets),
                true,
                &script,
                &base_env,
                "powershell.exe",
            )?;
            if snapshot_tree(&target)? != original || snapshot_tree(&previous)? != before_failure {
                return Err("Recovery of missing active directory failed".into());
            }

            if is_windows {
                run_case(
                    "powershell-7-compatibility",
                    &assets_opts(&assets),
                    true,
                    &script,
                    &base_env,
                    "pwsh",
                )?;
            }

            if cfg!(target_os = "linux") {
                let mut fallback = base_env.clone();
                fallback.remove("XDG_DATA_HOME");
                run_case(
                    "linux-home-default",
                    &assets_opts(&assets),
                    true,
                    &script,
                    &fallback,
                    "powershell.exe",
                )?;
                check_identity(
                    &home.join(".local/share/zed/extensions/installed").join(&id),
                    &id,
                    &version,
                    &version,
                    source_commit,
                    &native_version,
                )?;
            }

            Ok(())
        })();
        let _ = fs::remove_dir_all(&tmp);
        inner
    })();

    let passed = run_result.is_ok();
    let report = json!({
        "repository": repo,
        "nativeRepository": format!("{NATIVE_OWNER}/{NATIVE_REPO}"),
        "mode": mode,
        "version": version,
        "platform": std::env::consts::OS,
        "installerDefaultsMatchSource": true,
        "scope": "filesystem-only; Zed GUI not launched",
        "cases": cases,
        "passed": passed,
        "sourceCommit": source_commit,
        "nativeVersion": native_version,
        "nativeReleaseID": native_release_id,
        "downloads": downloads,
        "error": run_result.as_ref().err(),
    });
    if let Some(rep) = report_dir {
        fs::create_dir_all(rep).map_err(|e| e.to_string())?;
        fs::write(
            rep.join("report.json"),
            format!("{}\n", serde_json::to_string_pretty(&report).unwrap()),
        )
        .map_err(|e| e.to_string())?;
    }
    if passed {
        println!(
            "PASS {repo} ({mode}): {} isolated filesystem acceptance cases on {}",
            report["cases"].as_array().unwrap().len(),
            std::env::consts::OS
        );
        Ok(())
    } else {
        run_result
    }
}
