use crate::package::*;
use crate::{toml_min, zip_store};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::{fs, process::Command};

fn commit_all(root: &Path) -> Res<String> {
    git(root, &["add", "."])?;
    git(root, &["commit", "-q", "--allow-empty", "-m", "fixture"])?;
    git(root, &["rev-parse", "HEAD"])
}
fn csec(name: &str, pay: &[u8]) -> Vec<u8> {
    let leb = |mut v: usize| {
        let mut o = Vec::new();
        while v >= 128 {
            o.push(((v & 127) | 128) as u8);
            v >>= 7;
        }
        o.push(v as u8);
        o
    };
    let b = [&leb(name.len())[..], name.as_bytes(), pay].concat();
    [&[0u8][..], &leb(b.len()), &b].concat()
}
fn find_sub(h: &[u8], n: &[u8], st: usize) -> Option<usize> {
    Some(st + h.get(st..)?.windows(n.len().max(1)).position(|w| w == n)?)
}
fn rep1(hay: &[u8], ndl: &[u8], repl: &[u8]) -> Res<Vec<u8>> {
    let i = need!(find_sub(hay, ndl, 0) => "Missing expected bytes");
    Ok([&hay[..i], repl, &hay[i + ndl.len()..]].concat())
}
fn pkey(v: &Value) -> String {
    format!("{}-{}", js(&v["name"]), js(&v["version"]))
}

fn verify_package(dir: &Path, src: &Path, wasm: &[u8], sha: &str) -> Res<Value> {
    let ps = dir_paths(dir)?;
    let is_z = |p: &&PathBuf| p.extension() == Some("zip".as_ref());
    let zips: Vec<_> = ps.iter().filter(is_z).collect();
    chk!(zips.len() == 1 => "Expected one installable adapter ZIP");
    let (arc, idx_b) = (fname(zips[0]), read_bytes(&dir.join("zed-adapter.json"))?);
    let idx = jparse(&idx_b)?;
    let ext = toml_min::parse(&read_str(&src.join("extension.toml"))?)?;
    let (ext_id, ext_ver) = (js(&ext["id"]), js(&ext["version"]));
    let srv = jo(&ext["language_servers"]).keys().next().unwrap();
    let nat = read_str(&src.join("native-server-version"))?;
    chk!(idx["sourceCommit"] == sha && idx["extensionId"] == ext_id && idx["version"] == ext_ver && idx["nativeServerVersion"] == nat.trim() && idx["target"] == "wasm32-wasip2" && idx["apiVersion"] == "0.7.0" && idx["editorAcceptance"] == "not-executed" => "zed-adapter.json metadata mismatch");
    let mut exp_s = [arc.as_str(), "zed-adapter.json"];
    exp_s.sort();
    let sums_s = read_str(&dir.join("SHA256SUMS"))?;
    chk!(sums_s.lines().count() == 2 && exp_s.iter().zip(sums_s.lines()).all(|(n, l)| read_bytes(&dir.join(n)).is_ok_and(|b| l == format!("{}  {n}", sha256_hex(&b)))) => "Unexpected or mismatched SHA256SUMS");
    let (zip_b, pfx) = (read_bytes(zips[0])?, format!("{ext_id}/"));
    let (inst, mut files) = (dir.join("installed"), BTreeMap::new());
    mkdir(&inst)?;
    for zip_store::ZipEntry(name, attr, data) in zip_store::read_store(&zip_b)? {
        chk!(!name.starts_with('/') && !name.contains("..") && !name.contains('\\') && !name.contains(':') => "Unsafe ZIP path: {name}");
        let rel = need!(name.strip_prefix(&pfx) => "Unexpected member: {name}");
        chk!(attr == zip_store::UNIX_REGULAR_FILE_ATTR => "Unexpected file mode for {name}");
        chk!(matches!(rel, "extension.wasm" | "extension.toml" | "LICENSE" | "MANIFEST.json") || rel.starts_with("snippets/") || rel.starts_with("licenses/") => "Build or native source leaked into archive: {rel}");
        let t = inst.join(&name);
        t.parent().map_or(Ok(()), mkdir)?;
        write_bytes(&t, &data)?;
        files.insert(rel.to_string(), data);
    }
    let idx_f = jo(&idx["files"]);
    chk!(files.len() == idx_f.len() + 1 && !idx_f.contains_key("MANIFEST.json") && files.contains_key("MANIFEST.json") && idx_f.keys().all(|k| files.contains_key(k)) => "Archive inventory differs");
    chk!(files["MANIFEST.json"] == idx_b && files["extension.wasm"] == wasm => "Archive manifest or wasm differs");
    chk!(idx_f.iter().all(|(n, h)| sha256_hex(&files[n]) == js(h)) => "Archive payload hash mismatch");
    let packed = toml_min::parse(std::str::from_utf8(&files["extension.toml"]).map_err(io_err)?)?;
    chk!(packed["id"] == ext_id && packed["lib"] == json!({"kind": "Rust", "version": "0.7.0"}) && packed["language_servers"][srv]["language_ids"] == json!({"YAML": "yaml", "Helm": "helm"}) => "Packed extension.toml mismatch");
    chk!(files["LICENSE"] == read_bytes(&src.join("LICENSE"))? => "Packed LICENSE differs");
    chk!(ja(&packed["snippets"]).iter().all(|s| { let n = js(s); read_bytes(&src.join(n)).is_ok_and(|b| files[n] == b) && jparse(&files[n]).is_ok_and(|v| v.as_object().is_some_and(|m| !m.is_empty())) }) => "Invalid snippet");
    let pkgs = dep_packages(src)?;
    let exp_p: BTreeMap<_, _> = pkgs.iter().map(|p| (pkey(p), p)).collect();
    let notices = jparse(&files["licenses/THIRD_PARTY.json"])?;
    let arr = ja(&notices);
    chk!(arr.iter().map(pkey).collect::<BTreeSet<_>>() == exp_p.keys().cloned().collect() => "Dependency notice inventory is incomplete");
    let pins = jparse(&read_bytes(&src.join("licenses/upstream.json"))?)?;
    for n in arr {
        let (key, nf, pkg) = (pkey(n), jo(&n["files"]), exp_p[&pkey(n)]);
        let cdir = Path::new(js(&pkg["manifest_path"])).parent().unwrap();
        chk!(n["license"] == pkg["license"] && !nf.is_empty() => "Invalid license metadata: {key}");
        for (name, h) in nf {
            let orig = if n["source"]["kind"] == "upstream" {
                let vcs = jparse(&read_bytes(&cdir.join(".cargo_vcs_info.json"))?)?;
                chk!(n["source"]["commit"] == vcs["git"]["sha1"] => "Upstream commit mismatch: {key}");
                src.join(js(&pins[&key]["files"][name]["path"]))
            } else {
                let lf = || cdir.join(js(&pkg["license_file"]));
                let c = cdir.join(name);
                if c.exists() {
                    c
                } else {
                    lf()
                }
            };
            let act = &files[&format!("licenses/{key}/{name}")];
            chk!(act == &read_bytes(&orig)? && sha256_hex(act) == js(h) => "License text mismatch: {key}/{name}");
        }
    }
    let doc = rustc_sysroot(src)?.join("share/doc/rust");
    chk!("licenses/Apache-2.0.txt licenses/MIT.txt COPYRIGHT-library.html".split(' ').all(|r| read_bytes(&doc.join(r)).is_ok_and(|b| files[&format!("licenses/rust/{}", r.rsplit('/').next().unwrap())] == b)) => "Rust license mismatch");
    chk!(dir_paths(&inst)?.iter().map(|p| fname(p)).collect::<Vec<_>>() == [ext_id] && read_bytes(&inst.join(ext_id).join("extension.wasm"))? == wasm => "Extracted archive failed");
    let out = json!({"archive": arc, "sha256": sha256_hex(&zip_b), "files": idx_f.len(), "dependencies": arr.len()});
    Ok(out)
}

pub fn run(root: &Path, wasm_path: &Path, output: &Path) -> Res {
    let out = std::env::current_dir().unwrap().join(output);
    chk!(!out.exists() => "Output already exists: {}", out.display());
    mkdir(&out)?;
    let orig = read_bounded(wasm_path, 16 * 1024 * 1024)?;
    let (mut cases, mut summary) = (Vec::new(), Value::Null);
    let err = (|| -> Res {
        let (exe, scratch) = (std::env::current_exe().map_err(io_err)?, TempDir::new("zed-package-acceptance-")?);
        let src = scratch.0.join("source");
        copy_tree(root, &src, &["target", ".git", "artifacts", "__pycache__"])?;
        for l in "init --quiet|config user.name Adapter|config user.email a@example.invalid|config core.autocrlf false".split('|') {
            git(&src, &l.split(' ').collect::<Vec<_>>())?;
        }
        let (sha, wasm) = (commit_all(&src)?, scratch.0.join("adapter.wasm"));
        write_bytes(&wasm, &orig)?;
        let mf_p = src.join("extension.toml");
        let mf_txt = read_str(&mf_p)?;
        let mf = toml_min::parse(&mf_txt)?;
        let (ver, ext_id) = (js(&mf["version"]), js(&mf["id"]));
        let mut invoke = |name: &str, exp: i32, msg: Option<&str>, tag: Option<&str>, c: &str| -> Res<PathBuf> {
            let (dst, def) = (scratch.0.join(format!("result-{name}")), format!("v{ver}"));
            let mut cmd = Command::new(&exe);
            cmd.args(["package", "--wasm"]).arg(&wasm).arg("--output").arg(&dst);
            let res = cmd.args(["--source-commit", c, "--tag", tag.unwrap_or(&def)]).current_dir(&src).output().map_err(io_err)?;
            write_bytes(&out.join(format!("{name}.stdout")), &res.stdout)?;
            write_bytes(&out.join(format!("{name}.stderr")), &res.stderr)?;
            let (err, code) = (String::from_utf8_lossy(&res.stderr), res.status.code().unwrap_or(-1));
            let no_out = exp == 0 || !dst.exists();
            let ok = code == exp && msg.is_none_or(|m| err.contains(m)) && no_out;
            let mut row = json!({"name": name, "exitCode": code, "expectedExitCode": exp, "passed": ok});
            if exp != 0 { row["noOutputOnFailure"] = json!(no_out); }
            cases.push(row);
            chk!(ok => "{name}: exit={code}, stderr={err}");
            Ok(dst)
        };
        macro_rules! case {
            (run $n:expr => $e:expr => $m:expr => $t:expr => $c:expr) => { invoke($n, $e, $m, $t, $c)? };
            (src $n:expr => $p:expr => $d:expr => $m:expr) => {{ match $d { Some(b) => write_bytes($p, b)?, None => fs::remove_file($p).map_err(io_err)? } let s = commit_all(&src)?; invoke($n, 2, Some($m), None, &s)?; git(&src, &["reset", "--hard", &sha])?; }};
            (wasm $n:expr => $d:expr => $m:expr) => {{ write_bytes(&wasm, $d)?; invoke($n, 2, Some($m), None, &sha)?; }};
        }
        let first = case!(run "real-wasm-package" => 0 => None => None => &sha);
        summary = verify_package(&first, &src, &orig, &sha)?;
        let second = case!(run "repeat-package" => 0 => None => None => &sha);
        chk!([js(&summary["archive"]), "zed-adapter.json", "SHA256SUMS"].iter().all(|n| read_bytes(&first.join(n)).ok() == read_bytes(&second.join(n)).ok()) => "Not deterministic");
        case!(run "wrong-source-commit" => 2 => Some("exact clean committed source") => None => &"0".repeat(40));
        case!(run "wrong-release-tag" => 2 => Some("Release tag") => Some(&format!("zed-v{ver}")) => &sha);
        let snip = js(&mf["snippets"][0]);
        let up = jparse(&read_bytes(&src.join("licenses/upstream.json"))?)?;
        let lrel = js(&jo(&jo(&up).values().next().unwrap()["files"]).values().next().unwrap()["path"]);
        let (cargo_p, nat_p) = (src.join("Cargo.toml"), src.join("native-server-version"));
        let (snip_p, legal_p) = (src.join(snip), src.join(lrel));
        let rep = |a: &str, b: &str| Some(mf_txt.replacen(a, b, 1).into_bytes());
        case!(src "wrong-extension-id" => &mf_p => rep("id = \"", "id = \"other-") => "Unexpected extension ID");
        case!(src "wrong-language-id" => &mf_p => rep("Helm = \"helm\"", "Helm = \"yaml\"") => "language IDs");
        case!(src "wrong-cargo-version" => &cargo_p => Some(rep1(&read_bytes(&cargo_p)?, ver.as_bytes(), b"9.9.8-alpha.1")?) => "Cargo and extension versions");
        case!(src "stale-native-pin" => &nat_p => Some(b"9.9.8-alpha.1\n".to_vec()) => "WASM release metadata");
        case!(src "wrong-download-capability" => &mf_p => rep("[\"lazysnail1024\", \"argocd-lsp\",", "[\"lazysnail1024\", \"zed-argocd\",") => "download capability");
        case!(src "wrong-library-api" => &mf_p => Some(format!("{mf_txt}\n[lib]\nkind=\"Rust\"\nversion=\"9.9.9\"\n").into_bytes()) => "library declaration");
        case!(src "unsafe-resource" => &mf_p => rep(snip, "../outside.json") => "Unsafe or duplicate adapter resource");
        case!(src "duplicate-resource" => &mf_p => rep(&format!("snippets = [\"{snip}\"]"), &format!("snippets = [\"{snip}\", \"{snip}\"]")) => "Unsafe or duplicate adapter resource");
        case!(src "invalid-snippet" => &snip_p => Some(b"[]".to_vec()) => "Snippet resource must be a JSON object");
        case!(src "tampered-original-license" => &legal_p => Some([&read_bytes(&legal_p)?[..], b"changed"].concat()) => "upstream license checksum mismatch");
        case!(src "missing-snippet" => &snip_p => None::<&[u8]> => "bounded regular file");
        let readme = src.join("README.md");
        let rb = read_bytes(&readme)?;
        write_bytes(&readme, [&rb[..], b"dirty source\n"].concat())?;
        case!(run "dirty-adapter-source" => 2 => Some("exact clean committed source") => None => &sha);
        write_bytes(&readme, rb)?;
        let patch = |pos: usize, b: &[u8]| { let mut v = orig.clone(); v[pos..pos + b.len()].copy_from_slice(b); v };
        let bad_api = patch(need!(find_sub(&orig, b"zed:api-version", 0) => "Missing zed:api-version") + 15, b"\0\0\0\x08\0\0");
        let bad_nest = patch(need!(find_sub(&orig, b"\0asm", 4) => "Missing nested WASM module"), b"BAD!");
        let nat_b = read_bytes(&nat_p)?;
        let rel = [ext_id.as_bytes(), b"\n", ver.as_bytes(), b"\n", &nat_b].concat();
        let rel_sec = [b"argo:release".as_slice(), &rel].concat();
        let hit = need!(find_sub(&orig, &rel_sec, 0) => "Missing release section");
        chk!(find_sub(&orig, &rel_sec, hit + rel_sec.len()).is_none() => "Duplicate release section");
        let lead = if ver.starts_with('9') { '8' } else { '9' };
        let hdr = format!("argo:release{ext_id}\n{lead}{}\n", &ver[1..]);
        let (wrel, wid) = ([hdr.as_bytes(), &nat_b].concat(), [b"argo:release".as_slice(), b"x", &rel[1..]].concat());
        let no_api = rep1(&orig, b"zed:api-version", b"bad:api-version")?;
        case!(wasm "truncated-wasm" => &orig[..orig.len() - 1] => "WASM");
        case!(wasm "native-bytes" => b"not a WASM component" => "wasm32-wasip2");
        case!(wasm "core-module-instead-of-component" => b"\0asm\x01\0\0\0" => "wasm32-wasip2");
        case!(wasm "invalid-nested-header" => &bad_nest => "nested WASM header");
        case!(wasm "missing-api-section" => &no_api => "Missing or duplicate");
        case!(wasm "wrong-api-section" => &bad_api => "API version differs");
        case!(wasm "duplicate-api-section" => [&orig[..], &csec("zed:api-version", b"\0\0\0\x07\0\0")].concat() => "Missing or duplicate");
        case!(wasm "invalid-api-length" => [&no_api[..], &csec("zed:api-version", b"short")].concat() => "Invalid Zed API version section");
        case!(wasm "wrong-wasm-adapter-version" => rep1(&orig, &rel_sec, &wrel)? => "WASM release metadata");
        case!(wasm "wrong-wasm-extension-id" => rep1(&orig, &rel_sec, &wid)? => "WASM release metadata");
        case!(wasm "duplicate-release-section" => [&orig[..], &csec("argo:release", &rel)].concat() => "Missing or duplicate");
        case!(wasm "missing-release-section" => rep1(&orig, b"argo:release", b"gone:release")? => "Missing or duplicate");
        case!(wasm "overflowing-section-length" => b"\0asm\x0d\0\x01\0\0\xff\xff\xff\xff\x1f" => "Overflowing WASM length");
        write_bytes(&wasm, &orig)
    })().err();
    let ok = err.is_none() && !cases.is_empty() && cases.iter().all(|c| c["passed"] == json!(true));
    let rep = json!({"passed": ok, "cases": cases, "package": summary, "wasmSHA256": sha256_hex(&orig), "error": err});
    write_json(&out.join("report.json"), &rep)?;
    let out_j = json!({"passed": ok, "cases": ja(&rep["cases"]).len(), "package": rep["package"], "error": rep["error"]});
    println!("{out_j}");
    chk!(ok => "{}", err.unwrap_or_else(|| "test-package failed".into()));
    Ok(())
}
