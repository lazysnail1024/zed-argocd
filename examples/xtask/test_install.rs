use crate::package::*;
use crate::{toml_min, zip_store};
use serde_json::{json, Value};
use std::{collections::BTreeMap, fs, path::Path, process::Command};

type Env = BTreeMap<String, String>;
type Ctx<'a> = (bool, &'a Path, &'a Env, &'a str);
const PLATS: &str = "linux-amd64 linux-arm64 darwin-amd64 darwin-arm64 windows-amd64.exe";
const DEFS: &str = "install.sh|version=|#install.ps1|[string]$Version = '|',";
const INJ_UNIX: (&str, &str) = (
    "mv \"$staged\" \"$target\"\nactivated=true",
    "false # injected activation failure\nactivated=true",
);
const INJ_WIN: (&str, &str) = (
    "    Move-Item -LiteralPath $staged -Destination $target\n    $activated = $true",
    "    throw \"injected activation failure\"\n    $activated = $true",
);

fn snapshot(dir: &Path) -> Res<Option<Env>> {
    fn walk(base: &Path, cur: &Path, m: &mut Env) -> Res {
        for p in dir_paths(cur)? {
            if p.is_dir() {
                walk(base, &p, m)?;
            } else if p.is_file() {
                let s = p.strip_prefix(base).unwrap().to_string_lossy();
                m.insert(s.replace('\\', "/"), sha256_hex(&read_bytes(&p)?));
            }
        }
        Ok(())
    }
    if !dir.exists() {
        return Ok(None);
    }
    let mut m = BTreeMap::new();
    walk(dir, dir, &mut m)?;
    Ok(Some(m))
}
fn gh_api(path: &str) -> Res<Value> {
    jparse(&cmd_out("gh", &["api", path], None)?)
}
fn pub_assets<'a>(rel: &'a Value, tag: &str) -> Res<&'a Vec<Value>> {
    chk!(rel["tag_name"] == tag && rel["draft"] == false && !rel["published_at"].as_str().unwrap_or("").is_empty() => "Missing or unpublished release {tag}");
    Ok(need!(rel["assets"].as_array() => "Missing release assets"))
}
fn dl_release(repo: &str, ver: &str, out: &Path, rep: Option<&Path>, dls: &mut Vec<Value>) -> Res {
    mkdir(out)?;
    let rn = repo.split('/').next_back().unwrap();
    let (arc, tag) = (format!("{rn}-{ver}.zip"), format!("v{ver}"));
    let base = format!("https://github.com/{repo}/releases/download/{tag}");
    let rel = gh_api(&format!("/repos/{repo}/releases/tags/{tag}"))?;
    let assets = pub_assets(&rel, &tag)?;
    for name in ["SHA256SUMS", arc.as_str()] {
        let m: Vec<_> = assets.iter().filter(|a| a["name"] == name).collect();
        chk!(m.len() == 1 && m[0]["state"] == "uploaded" => "Missing or duplicated asset: {name}");
        let dest = out.join(name);
        curl_download(&format!("{base}/{name}"), &dest, "zed-install-e2e")?;
        if let Some(r) = rep {
            let kept = r.join("downloads").join(ver);
            mkdir(&kept)?;
            fs::copy(&dest, kept.join(name)).map_err(io_err)?;
        }
        dls.push(json!({"releaseID": rel["id"], "tag": rel["tag_name"], "assetID": m[0]["id"], "url": format!("{base}/{name}"), "sha256": sha256_hex(&read_bytes(&dest)?)}));
    }
    check_sum(out, &arc, &format!("Published SHA256SUMS mismatch: {arc}"))
}
fn find_older(repo: &str, cur: &str) -> Option<String> {
    let rels = gh_api(&format!("/repos/{repo}/releases?per_page=30")).ok()?;
    let name = repo.split('/').next_back()?;
    let ok = |a: &Value, n: &str| a["state"] == "uploaded" && a["name"] == n;
    rels.as_array()?.iter().find_map(|r| {
        let tag = r["tag_name"].as_str()?;
        let ver = tag.strip_prefix('v').filter(|&v| v != cur)?;
        let arr = pub_assets(r, tag).ok()?;
        let z = format!("{name}-{ver}.zip");
        let got = arr.iter().any(|a| ok(a, "SHA256SUMS")) && arr.iter().any(|a| ok(a, &z));
        got.then(|| ver.into())
    })
}

pub fn run(root: &Path, commit: &str, assets_dir: Option<&Path>, report_dir: Option<&Path>) -> Res {
    chk!(is_hex_sha40(commit) => "Expected 40-char lowercase hex --source-commit");
    let ext = toml_min::parse(&read_str(&root.join("extension.toml"))?)?;
    let (id, ver) = (js(&ext["id"]), js(&ext["version"]));
    let repo = js(&ext["repository"]).trim_start_matches("https://github.com/");
    let archive = format!("{}-{ver}.zip", repo.split('/').next_back().unwrap());
    let nat_s = read_str(&root.join("native-server-version"))?;
    let nat = nat_s.trim();
    let mode = ["published-release", "candidate-assets"][assets_dir.is_some() as usize];
    if let Some(r) = report_dir {
        mkdir(r)?;
        let init = json!({"passed": false, "status": "running", "sourceCommit": commit});
        write_json(&r.join("report.json"), &init)?;
    }
    let (mut cases, mut downloads, mut native_id) = (Vec::new(), Vec::new(), Value::Null);
    let run_res = (|| -> Res {
        let (scr_name, a_flag, rb_flag, v_flag) = if cfg!(windows) {
            ("install.ps1", "-AssetsDir", "-Rollback", "-Version")
        } else {
            ("install.sh", "--assets-dir", "--rollback", "--version")
        };
        let script = root.join(scr_name);
        let check_id = |dir: &Path, exp_v: &str| -> Res {
            let mf = jparse(&read_bytes(&dir.join("MANIFEST.json"))?)?;
            chk!(mf["extensionId"] == id && mf["version"] == exp_v && fs::metadata(dir.join("extension.wasm")).is_ok_and(|m| m.len() > 1000) && dir.join("extension.toml").is_file() => "Installed extension files invalid");
            chk!(exp_v != ver || (mf["sourceCommit"] == commit && mf["nativeServerVersion"] == nat) => "Installed source/native mismatch");
            chk!(jo(&mf["files"]).iter().all(|(n, h)| { let p = dir.join(n); p.is_file() && read_bytes(&p).is_ok_and(|b| sha256_hex(&b) == js(h)) }) => "Installed payload differs");
            Ok(())
        };
        chk!(DEFS.split('#').all(|s| { let p: Vec<_> = s.split('|').collect(); read_str(&root.join(p[0])).is_ok_and(|t| t.lines().filter_map(|l| l.trim().strip_prefix(p[1])?.strip_suffix(p[2])).collect::<Vec<_>>() == [ver]) }) => "Installer default differs from source adapter version");
        if assets_dir.is_none() {
            let tag = format!("v{nat}");
            let ep = format!("/repos/{NATIVE_OWNER}/{NATIVE_REPO}/releases/tags/{tag}");
            let native = gh_api(&ep)?;
            let assets = pub_assets(&native, &tag)?;
            chk!(PLATS.split(' ').map(|p| format!("argocd-ls-{nat}-{p}")).chain(["SHA256SUMS".into()]).all(|name| { let m: Vec<_> = assets.iter().filter(|a| a["name"] == name).collect(); m.len() == 1 && m[0]["state"] == "uploaded" && m[0]["size"].as_i64().unwrap_or(0) > 0 }) => "Missing native release asset");
            native_id = native["id"].clone();
        }
        let tmp = TempDir::new("zed-alpha-file-install-")?;
        let home = tmp.0.join("User Home With Spaces");
        let xdg = tmp.0.join("XDG Data With Spaces");
        let local = tmp.0.join("Local App Data With Spaces");
        mkdir(&home)?;
        let installed = match std::env::consts::OS {
            "windows" => local.join("Zed/extensions/installed"),
            "macos" => home.join("Library/Application Support/Zed/extensions/installed"),
            _ => xdg.join("zed/extensions/installed"),
        };
        let target = installed.join(id);
        let state_dir = installed.parent().unwrap().join(".alpha-installer");
        let prev = state_dir.join(format!("{id}.previous"));
        let mut env: Env = std::env::vars().collect();
        env.insert("HOME".into(), home.to_string_lossy().into());
        env.insert("XDG_DATA_HOME".into(), xdg.to_string_lossy().into());
        env.insert("LOCALAPPDATA".into(), local.to_string_lossy().into());
        let mut run_ex = |lbl: &str, opts: &[String], (exp, scr, e, host): Ctx| -> Res<String> {
            let mut cmd = Command::new(if cfg!(windows) { host } else { "sh" });
            if cfg!(windows) {
                cmd.args("-NoProfile -NonInteractive -ExecutionPolicy Bypass -File".split(' '));
            }
            cmd.arg(scr).args(opts).env_clear().envs(e);
            let out = cmd.output().map_err(|r| format!("{lbl}: {r}"))?;
            let code = out.status.code().unwrap_or(-1);
            let stdout = String::from_utf8_lossy(&out.stdout);
            let stderr = String::from_utf8_lossy(&out.stderr);
            let comb = format!("{stdout}{stderr}");
            let tail = &comb[comb.char_indices().rev().nth(799).map_or(0, |(i, _)| i)..];
            let ok = (code == 0) == exp;
            cases.push(json!({"case": lbl, "exitCode": code, "expectedSuccess": exp, "passed": ok, "output": tail}));
            if let Some(r) = report_dir {
                write_bytes(&r.join(format!("{lbl}.stdout")), stdout.as_bytes())?;
                write_bytes(&r.join(format!("{lbl}.stderr")), stderr.as_bytes())?;
            }
            chk!(ok => "{lbl}: exit={code}\n{stdout}\n{stderr}");
            let pfx = format!(".{id}.install.");
            chk!(!state_dir.exists() || !dir_paths(&state_dir)?.iter().any(|p| fname(p).starts_with(&pfx)) => "{lbl}: staging not cleaned");
            chk!(dir_paths(&installed)?.iter().map(|p| fname(p)).collect::<Vec<_>>() == [id] => "{lbl}: unexpected entries in installed dir");
            Ok(stdout.into_owned())
        };
        let a_opt = |d: &Path| [a_flag.into(), d.to_string_lossy().into()];
        let rb = [rb_flag.into()];
        let md = |d: &Path| fs::metadata(d.join("extension.wasm")).unwrap();
        macro_rules! step {
            (ok $l:expr => $o:expr) => { run_ex($l, $o, (true, &script, &env, "powershell.exe"))? };
            (fail $l:expr => $o:expr) => { run_ex($l, $o, (false, &script, &env, "powershell.exe"))? };
            (ex $l:expr => $o:expr => $ok:expr => $s:expr => $e:expr => $h:expr) => { run_ex($l, $o, ($ok, $s, $e, $h))? };
            (eq $a:expr, $b:expr => $m:expr) => { chk!(&snapshot(&target)? == $a && &snapshot(&prev)? == $b => $m) };
        }
        let assets = tmp.0.join("actual release assets");
        if let Some(cand) = assets_dir {
            mkdir(&assets)?;
            for n in ["SHA256SUMS", archive.as_str()] {
                fs::copy(cand.join(n), assets.join(n)).map_err(io_err)?;
            }
            step!(ok "initial-offline-install" => &a_opt(&assets));
        } else {
            step!(ok "online-real-release" => &[]);
            dl_release(repo, ver, &assets, report_dir, &mut downloads)?;
        }
        check_id(&target, ver)?;
        let orig = snapshot(&target)?;
        chk!(orig.is_some() && !prev.exists() => "Unexpected initial install state");
        let mt0 = md(&target).modified().unwrap();
        step!(fail "no-backup-rollback-refused" => &rb);
        chk!(snapshot(&target)? == orig => "Failed rollback mutated installed directory");
        let out = step!(ok "idempotent-reinstall" => &a_opt(&assets));
        chk!(out.contains("Already installed") && snapshot(&target)? == orig && !prev.exists() && md(&target).modified().unwrap() == mt0 => "Idempotence failed: {out}");
        if let Some(ov) = assets_dir.map_or_else(|| find_older(repo, ver), |_| None) {
            let od = tmp.0.join("older real release assets");
            dl_release(repo, &ov, &od, report_dir, &mut downloads)?;
            let mut opts = vec![v_flag.into(), ov.clone()];
            opts.extend(a_opt(&od));
            step!(ok "install-real-older-release" => &opts);
            check_id(&target, &ov)?;
        } else {
            write_bytes(&target.join("old-adapter-marker.txt"), "previous install\n")?;
        }
        let old = snapshot(&target)?;
        step!(ok "upgrade-and-retain-backup" => &a_opt(&assets));
        step!(eq &orig, &old => "Upgrade/backup state mismatch");
        step!(ok "explicit-rollback" => &rb);
        step!(eq &old, &orig => "Rollback state mismatch");
        step!(ok "rollback-is-reversible" => &rb);
        step!(eq &orig, &old => "Reversible rollback state mismatch");
        let ozip = read_bytes(&assets.join(&archive))?;
        let mf_n = format!("{id}/MANIFEST.json");
        let old_id = format!("\"extensionId\": \"{id}\"");
        let mut ents = BTreeMap::new();
        for zip_store::ZipEntry(n, _, mut d) in zip_store::read_store(&ozip)? {
            if n == mf_n {
                let s = String::from_utf8(d).map_err(io_err)?;
                let r = s.replace(&old_id, "\"extensionId\": \"wrong-lsp\"");
                d = r.into_bytes();
            }
            ents.insert(n, d);
        }
        let bad_id = zip_store::write_deterministic(&ents)?;
        let sums_o = read_str(&assets.join("SHA256SUMS"))?;
        let sum_for = |b: &[u8]| Some(format!("{}  {archive}\n", sha256_hex(b)));
        macro_rules! tcase {
            ($l:expr => $dn:expr => $z:expr => $s:expr) => {{ let dir = tmp.0.join($dn); copy_tree(&assets, &dir, &[])?; if let Some(zb) = $z { write_bytes(&dir.join(&archive), zb)?; } if let Some(sb) = $s { write_bytes(&dir.join("SHA256SUMS"), sb)?; } step!(fail $l => &a_opt(&dir)); step!(eq &orig, &old => "Rejected install mutated active or backup tree"); }};
        }
        tcase!("reject-mismatched-checksum" => "bad checksum" => None::<Vec<u8>> => Some(sums_o.replace(&sha256_hex(&ozip), &"0".repeat(64))));
        tcase!("reject-corrupt-download" => "corrupt downloaded archive" => Some([&ozip[..], b"corrupt!"].concat()) => None::<String>);
        tcase!("reject-invalid-zip-even-when-hash-matches" => "invalid zip with matching checksum" => Some(b"invalid zip".to_vec()) => sum_for(b"invalid zip"));
        tcase!("reject-wrong-adapter-identity" => "wrong identity with matching checksum" => Some(bad_id.clone()) => sum_for(&bad_id));
        let inj = tmp.0.join(scr_name);
        let body = read_str(&script)?.replace("\r\n", "\n");
        let (anc, mut_s) = if cfg!(windows) { INJ_WIN } else { INJ_UNIX };
        chk!(body.matches(anc).count() == 1 => "Activation fault injection lost its target");
        write_bytes(&inj, body.replace(anc, mut_s))?;
        write_bytes(&target.join("need-replacement.txt"), "mutated\n")?;
        let bf = snapshot(&target)?;
        step!(ex "recover-after-activation-failure" => &a_opt(&assets) => false => &inj => &env => "powershell.exe");
        step!(eq &bf, &old => "Activation failure did not restore prior state");
        step!(ok "repair-after-failure" => &a_opt(&assets));
        step!(eq &orig, &bf => "Repair after failure state mismatch");
        fs::rename(&target, tmp.0.join("active-before-interruption")).map_err(io_err)?;
        step!(ok "recover-missing-active-directory" => &a_opt(&assets));
        step!(eq &orig, &bf => "Recovery of missing active directory failed");
        if cfg!(windows) {
            step!(ex "powershell-7-compatibility" => &a_opt(&assets) => true => &script => &env => "pwsh");
        }
        if cfg!(target_os = "linux") {
            let mut fb = env.clone();
            fb.remove("XDG_DATA_HOME");
            step!(ex "linux-home-default" => &a_opt(&assets) => true => &script => &fb => "powershell.exe");
            let p = home.join(".local/share/zed/extensions/installed").join(id);
            check_id(&p, ver)?;
        }
        Ok(())
    })();
    let passed = run_res.is_ok();
    let rep = json!({"repository": repo, "nativeRepository": format!("{NATIVE_OWNER}/{NATIVE_REPO}"), "mode": mode, "version": ver, "platform": std::env::consts::OS, "installerDefaultsMatchSource": true, "scope": "filesystem-only; Zed GUI not launched", "cases": cases, "passed": passed, "sourceCommit": commit, "nativeVersion": nat, "nativeReleaseID": native_id, "downloads": downloads, "error": run_res.as_ref().err()});
    if let Some(r) = report_dir {
        write_json(&r.join("report.json"), &rep)?;
    }
    run_res?;
    let (n, os) = (ja(&rep["cases"]).len(), std::env::consts::OS);
    println!("PASS {repo} ({mode}): {n} isolated filesystem acceptance cases on {os}");
    Ok(())
}
