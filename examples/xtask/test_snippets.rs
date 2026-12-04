use crate::package::{sha256_hex, NATIVE_OWNER, NATIVE_REPO, SERVER_ID};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

fn expand_snippet_body(lines: &[Value]) -> String {
    let mut joined = lines
        .iter()
        .map(|v| v.as_str().unwrap_or(""))
        .collect::<Vec<_>>()
        .join("\n");
    joined.push('\n');

    // Expand ${N:default} placeholders and strip $0 / $N tabstops.
    let bytes = joined.as_bytes();
    let mut out = String::with_capacity(joined.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1] == b'{' {
            if let Some(close) = joined[i + 2..].find('}') {
                let inner = &joined[i + 2..i + 2 + close];
                if let Some((num, default)) = inner.split_once(':') {
                    if !num.is_empty() && num.bytes().all(|b| b.is_ascii_digit()) {
                        out.push_str(default);
                        i = i + 2 + close + 1;
                        continue;
                    }
                }
            }
        }
        if bytes[i] == b'$' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_digit() {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                i += 1;
            }
            continue;
        }
        let ch = joined[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn download_pinned_binary(root: &Path, work: &Path) -> Result<PathBuf, String> {
    let native_version = fs::read_to_string(root.join("native-server-version"))
        .map_err(|e| e.to_string())?
        .trim()
        .to_string();
    let asset = format!("{SERVER_ID}-{native_version}-linux-amd64");
    let base = format!(
        "https://github.com/{NATIVE_OWNER}/{NATIVE_REPO}/releases/download/v{native_version}"
    );
    fs::create_dir_all(work).map_err(|e| e.to_string())?;
    for name in ["SHA256SUMS", asset.as_str()] {
        let dest = work.join(name);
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
                "User-Agent: zed-argocd-ci",
                &format!("{base}/{name}"),
                "-o",
            ])
            .arg(&dest)
            .status()
            .map_err(|e| format!("Failed invoking curl for {name}: {e}"))?;
        if !status.success() {
            return Err(format!("Failed downloading {base}/{name}"));
        }
    }
    let sums = fs::read_to_string(work.join("SHA256SUMS")).map_err(|e| e.to_string())?;
    let expected: Vec<&str> = sums
        .lines()
        .filter_map(|line| {
            let (h, n) = line.split_once("  ")?;
            (n == asset).then_some(h)
        })
        .collect();
    let binary = work.join(&asset);
    let actual = sha256_hex(&fs::read(&binary).map_err(|e| e.to_string())?);
    if expected != vec![actual.as_str()] {
        return Err(format!("Pinned native SHA256 mismatch for {asset}"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&binary)
            .map_err(|e| e.to_string())?
            .permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&binary, perms).map_err(|e| e.to_string())?;
    }
    Ok(binary)
}

pub fn run(
    root: &Path,
    binary: Option<&Path>,
    download_pinned: bool,
    output: &Path,
) -> Result<(), String> {
    let out = if output.is_absolute() {
        output.to_path_buf()
    } else {
        std::env::current_dir().unwrap().join(output)
    };
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;

    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dl_tmp = std::env::temp_dir().join(format!(
        "argocd-snippets-native-{}-{stamp}",
        std::process::id()
    ));
    let resolved_bin = match (binary, download_pinned) {
        (Some(p), false) => p.to_path_buf(),
        (None, true) => download_pinned_binary(root, &dl_tmp)?,
        _ => return Err("Provide exactly one of --binary PATH or --download-pinned".into()),
    };

    let result = (|| -> Result<(), String> {
        let snippets_bytes =
            fs::read(root.join("snippets/yaml.json")).map_err(|e| e.to_string())?;
        let snippets: Value = serde_json::from_slice(&snippets_bytes).map_err(|e| e.to_string())?;
        let map = snippets
            .as_object()
            .ok_or("snippets/yaml.json must be an object")?;
        let mut inputs = Vec::new();
        for (_title, item) in map {
            let prefix = item["prefix"].as_str().unwrap_or("");
            let desc = item["description"].as_str().unwrap_or("");
            if !prefix.starts_with("argo-cd-") || !desc.contains("3.0.0") {
                return Err(format!("Unexpected snippet metadata: {prefix} / {desc}"));
            }
            let body = item["body"]
                .as_array()
                .ok_or("Snippet body must be an array")?;
            inputs.push(expand_snippet_body(body));
        }
        if inputs.len() != 3 {
            return Err(format!(
                "Expected 3 Argo CD snippets, found {}",
                inputs.len()
            ));
        }

        let input_yaml = inputs.join("---\n");
        let input_path = out.join("input.yaml");
        fs::write(&input_path, &input_yaml).map_err(|e| e.to_string())?;
        fs::write(
            out.join(".argocd-ls.yaml"),
            "schemaVersion: 1\ntargetVersion: \"3.0.0\"\ncontrolPlaneNamespace: argocd\n",
        )
        .map_err(|e| e.to_string())?;

        let cmd_args = ["check", "--root", out.to_str().unwrap(), "--format", "json"];
        let run_out = Command::new(&resolved_bin)
            .args(cmd_args)
            .output()
            .map_err(|e| format!("Failed invoking {}: {e}", resolved_bin.display()))?;
        fs::write(out.join("stdout"), &run_out.stdout).map_err(|e| e.to_string())?;
        fs::write(out.join("stderr"), &run_out.stderr).map_err(|e| e.to_string())?;

        let code = run_out.status.code().unwrap_or(-1);
        let passed = match serde_json::from_slice::<Value>(&run_out.stdout) {
            Ok(report) => {
                let no_errors = report["diagnostics"]
                    .as_array()
                    .is_some_and(|ds| !ds.iter().any(|d| d["severity"].as_i64() == Some(1)));
                code == 0
                    && report["resourcesAnalyzed"].as_i64() == Some(3)
                    && report["analysisComplete"].as_bool() == Some(true)
                    && no_errors
            }
            Err(_) => false,
        };

        let results = json!({
            "command": [resolved_bin.to_string_lossy(), "check", "--root", out.to_string_lossy(), "--format", "json"],
            "exit": code,
            "expected": {"resources": 3, "errorDiagnostics": 0, "analysisComplete": true},
            "passed": passed,
        });
        let manifest = json!({
            "binarySHA256": sha256_hex(&fs::read(&resolved_bin).map_err(|e| e.to_string())?),
            "snippetsSHA256": sha256_hex(&snippets_bytes),
            "inputSHA256": sha256_hex(input_yaml.as_bytes()),
        });
        fs::write(
            out.join("results.json"),
            format!("{}\n", serde_json::to_string_pretty(&results).unwrap()),
        )
        .map_err(|e| e.to_string())?;
        fs::write(
            out.join("manifest.json"),
            format!("{}\n", serde_json::to_string_pretty(&manifest).unwrap()),
        )
        .map_err(|e| e.to_string())?;
        println!("{}", json!({"passed": passed}));
        if passed {
            Ok(())
        } else {
            Err("Snippet validation against argocd-ls failed".into())
        }
    })();

    let _ = fs::remove_dir_all(&dl_tmp);
    result
}
