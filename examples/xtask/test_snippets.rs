use crate::package::*;
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::Command;

fn expand_body(lines: &[Value]) -> String {
    let ls: Vec<_> = lines.iter().filter_map(Value::as_str).collect();
    let (text, mut out) = (format!("{}\n", ls.join("\n")), String::new());
    let mut s = text.as_str();
    while let Some(c) = s.chars().next() {
        if let Some((d, tl)) = s.strip_prefix("${").and_then(|r| {
            let (hd, tl) = r.split_once('}')?;
            let (n, d) = hd.split_once(':')?;
            (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())).then_some((d, tl))
        }) {
            out.push_str(d);
            s = tl;
        } else if s.starts_with('$') && s[1..].starts_with(|c: char| c.is_ascii_digit()) {
            s = s[1..].trim_start_matches(|c: char| c.is_ascii_digit());
        } else {
            out.push(c);
            s = &s[c.len_utf8()..];
        }
    }
    out
}
fn download_pinned(root: &Path, work: &Path) -> Res<PathBuf> {
    let ver_s = read_str(&root.join("native-server-version"))?;
    let ver = ver_s.trim();
    let asset = format!("{SERVER_ID}-{ver}-linux-amd64");
    let base = format!("https://github.com/{NATIVE_OWNER}/{NATIVE_REPO}/releases/download/v{ver}");
    for n in ["SHA256SUMS", asset.as_str()] {
        curl_download(&format!("{base}/{n}"), &work.join(n), "zed-argocd-ci")?;
    }
    let msg = format!("Pinned native SHA256 mismatch for {asset}");
    check_sum(work, &asset, &msg)?;
    let bin = work.join(&asset);
    #[cfg(unix)]
    std::fs::set_permissions(
        &bin,
        <std::fs::Permissions as std::os::unix::fs::PermissionsExt>::from_mode(0o755),
    )
    .map_err(io_err)?;
    Ok(bin)
}
pub fn run(root: &Path, bin: Option<&Path>, dl_pin: bool, output: &Path) -> Res {
    let out = std::env::current_dir().unwrap().join(output);
    mkdir(&out)?;
    let dl_tmp = TempDir::new("argocd-snippets-native-")?;
    let bin = match (bin, dl_pin) {
        (Some(p), false) => p.to_path_buf(),
        (None, true) => download_pinned(root, &dl_tmp.0)?,
        _ => return Err("Provide exactly one of --binary PATH or --download-pinned".into()),
    };
    let raw = read_bytes(&root.join("snippets/yaml.json"))?;
    let snips = jparse(&raw)?;
    let mut inputs = Vec::new();
    for item in need!(snips.as_object() => "snippets/yaml.json must be an object").values() {
        let pfx = item["prefix"].as_str().unwrap_or("");
        let desc = item["description"].as_str().unwrap_or("");
        chk!(pfx.starts_with("argo-cd-") && desc.contains("3.0.0") => "Unexpected snippet metadata: {pfx} / {desc}");
        let body = need!(item["body"].as_array() => "Snippet body must be an array");
        inputs.push(expand_body(body));
    }
    chk!(inputs.len() == 3 => "Expected 3 Argo CD snippets, found {}", inputs.len());
    let yaml = inputs.join("---\n");
    write_bytes(&out.join("input.yaml"), &yaml)?;
    let cfg = "schemaVersion: 1\ntargetVersion: \"3.0.0\"\ncontrolPlaneNamespace: argocd\n";
    write_bytes(&out.join(".argocd-ls.yaml"), cfg)?;
    let out_s = out.to_str().unwrap();
    let args = ["check", "--root", out_s, "--format", "json"];
    let run = Command::new(&bin).args(args).output().map_err(io_err)?;
    write_bytes(&out.join("stdout"), &run.stdout)?;
    write_bytes(&out.join("stderr"), &run.stderr)?;
    let code = run.status.code().unwrap_or(-1);
    let j = jparse(&run.stdout).unwrap_or(Value::Null);
    let ok_d = j["diagnostics"]
        .as_array()
        .is_some_and(|a| a.iter().all(|d| d["severity"] != 1));
    let passed = code == 0 && j["resourcesAnalyzed"] == 3 && j["analysisComplete"] == true && ok_d;
    let mut cmd = vec![bin.to_string_lossy().into_owned()];
    cmd.extend(args.map(str::to_owned));
    let exp = json!({"resources": 3, "errorDiagnostics": 0, "analysisComplete": true});
    let rj = json!({"command": cmd, "exit": code, "expected": exp, "passed": passed});
    write_json(&out.join("results.json"), &rj)?;
    let m = json!({"binarySHA256": sha256_hex(&read_bytes(&bin)?), "snippetsSHA256": sha256_hex(&raw), "inputSHA256": sha256_hex(yaml.as_bytes())});
    write_json(&out.join("manifest.json"), &m)?;
    println!("{}", json!({"passed": passed}));
    chk!(passed => "Snippet validation against argocd-ls failed");
    Ok(())
}
