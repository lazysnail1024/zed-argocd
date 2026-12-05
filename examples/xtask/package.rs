use crate::{toml_min, zip_store};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{fs, io::Read, process::Command, time::UNIX_EPOCH};

pub type Res<T = ()> = Result<T, String>;
pub const EXT_ID: &str = "argocd-lsp";
pub const SERVER_ID: &str = "argocd-ls";
pub const NATIVE_OWNER: &str = "lazysnail1024";
pub const NATIVE_REPO: &str = "argocd-lsp";
const MAX_TEXT: usize = 32 * 1024 * 1024;
static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub struct TempDir(pub PathBuf);
impl TempDir {
    pub fn new(prefix: &str) -> Res<Self> {
        let t = UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let n = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let d = std::env::temp_dir().join(format!("{prefix}{}-{t}-{n}", std::process::id()));
        mkdir(&d)?;
        Ok(Self(d))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub fn io_err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub fn js(v: &Value) -> &str {
    v.as_str().unwrap()
}
pub fn ja(v: &Value) -> &[Value] {
    v.as_array().unwrap()
}
pub fn jo(v: &Value) -> &Map<String, Value> {
    v.as_object().unwrap()
}
pub fn jparse(b: &[u8]) -> Res<Value> {
    serde_json::from_slice(b).map_err(io_err)
}
pub fn jpretty(v: &Value) -> Vec<u8> {
    format!("{}\n", serde_json::to_string_pretty(v).unwrap()).into_bytes()
}
pub fn fname(p: &Path) -> String {
    p.file_name().unwrap().to_string_lossy().into()
}
pub fn sha256_hex(b: &[u8]) -> String {
    format!("{:x}", Sha256::digest(b))
}
pub fn mkdir(p: &Path) -> Res {
    fs::create_dir_all(p).map_err(io_err)
}
pub fn read_bytes(p: &Path) -> Res<Vec<u8>> {
    fs::read(p).map_err(io_err)
}
pub fn read_str(p: &Path) -> Res<String> {
    fs::read_to_string(p).map_err(io_err)
}
pub fn write_bytes(p: &Path, d: impl AsRef<[u8]>) -> Res {
    fs::write(p, d).map_err(io_err)
}
pub fn write_json(p: &Path, v: &Value) -> Res {
    write_bytes(p, jpretty(v))
}
pub fn dir_paths(dir: &Path) -> Res<Vec<PathBuf>> {
    let rd = fs::read_dir(dir).map_err(io_err)?;
    let mut ps: Vec<_> = rd.filter_map(|e| Some(e.ok()?.path())).collect();
    ps.sort();
    Ok(ps)
}
pub fn copy_tree(src: &Path, dst: &Path, skip: &[&str]) -> Res {
    mkdir(dst)?;
    for p in dir_paths(src)? {
        let (nm, m) = (fname(&p), fs::symlink_metadata(&p).map_err(io_err)?);
        match (skip.contains(&nm.as_str()), m.is_dir(), m.is_file()) {
            (false, true, _) => copy_tree(&p, &dst.join(&nm), skip)?,
            (false, _, true) => _ = fs::copy(&p, dst.join(&nm)).map_err(io_err)?,
            _ => {}
        }
    }
    Ok(())
}
pub fn cmd_out(bin: &str, args: &[&str], dir: Option<&Path>) -> Res<Vec<u8>> {
    let mut c = Command::new(bin);
    c.args(args);
    let _ = dir.map(|d| c.current_dir(d));
    let out = c.output().map_err(|e| format!("{bin} failed: {e}"))?;
    chk!(out.status.success() => "{bin} failed: {}", String::from_utf8_lossy(&out.stderr));
    Ok(out.stdout)
}
pub fn git(root: &Path, args: &[&str]) -> Res<String> {
    let all = [&["-c", "commit.gpgsign=false"], args].concat();
    let out = cmd_out("git", &all, Some(root))?;
    let s = String::from_utf8_lossy(&out);
    Ok(s.trim_end_matches(['\r', '\n']).into())
}
pub fn dep_packages(root: &Path) -> Res<Vec<Value>> {
    let bin = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let fl = "metadata --locked --offline --format-version=1 --filter-platform wasm32-wasip2 --manifest-path";
    let (mf, mut a) = (root.join("Cargo.toml"), fl.split(' ').collect::<Vec<_>>());
    a.push(mf.to_str().unwrap());
    let meta = jparse(&cmd_out(&bin, &a, Some(root))?)?;
    let rid = need!(meta["resolve"]["root"].as_str() => "Missing root package");
    let mut pkgs = ja(&meta["packages"]).to_vec();
    pkgs.retain(|p| p["id"] != rid);
    pkgs.sort_by_key(|p| (js(&p["name"]).to_owned(), js(&p["version"]).to_owned()));
    Ok(pkgs)
}
pub fn rustc_sysroot(root: &Path) -> Res<PathBuf> {
    let bin = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let out = cmd_out(&bin, &["--print", "sysroot"], Some(root))?;
    Ok(PathBuf::from(String::from_utf8_lossy(&out).trim()))
}
pub fn curl_download(url: &str, dest: &Path, ua: &str) -> Res {
    let (hdr, dst) = (format!("User-Agent: {ua}"), dest.to_str().unwrap());
    let fl = "-fLsS --retry 3 --connect-timeout 15 --max-time 120 -H";
    let mut a: Vec<_> = fl.split(' ').collect();
    a.extend([hdr.as_str(), url, "-o", dst]);
    chk!(cmd_out("curl", &a, None).is_ok() => "Failed downloading {url}");
    Ok(())
}
pub fn check_sum(dir: &Path, name: &str, msg: &str) -> Res {
    let sums = read_str(&dir.join("SHA256SUMS"))?;
    let exp = format!("{}  {name}", sha256_hex(&read_bytes(&dir.join(name))?));
    chk!(sums.lines().filter(|l| l.split_once("  ").is_some_and(|(_, n)| n == name)).collect::<Vec<_>>() == [exp.as_str()] => "{msg}");
    Ok(())
}
pub fn read_bounded(path: &Path, limit: usize) -> Res<Vec<u8>> {
    let bad = || format!("Expected a bounded regular file: {}", path.display());
    let m = fs::symlink_metadata(path).map_err(|_| bad())?;
    chk!(!m.file_type().is_symlink() && m.file_type().is_file() && m.len() as usize <= limit => "{}", bad());
    let (mut buf, f) = (Vec::new(), fs::File::open(path).map_err(|_| bad())?);
    let mut t = f.take((limit + 1) as u64);
    t.read_to_end(&mut buf).map_err(io_err)?;
    chk!(buf.len() <= limit => "File exceeds its size limit: {}", path.display());
    Ok(buf)
}
fn read_utf8(p: &Path, label: &str) -> Res<String> {
    String::from_utf8(read_bounded(p, MAX_TEXT)?).map_err(|_| format!("{label} is not UTF-8"))
}
pub fn is_hex_sha40(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
pub struct Identity(pub Value, pub Value, pub String, pub String);

pub fn identity(root: &Path, tag: Option<&str>) -> Res<Identity> {
    let dig = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let dec = |s: &str| dig(s) && (s == "0" || !s.starts_with('0'));
    let ok_p = |p: &str| matches!(p.split_once('.'), Some(("alpha" | "beta" | "rc", n)) if dec(n));
    let ok_v = |v: &str| {
        let (c, pre) = v.split_once('-').map_or((v, None), |(c, p)| (c, Some(p)));
        c.split('.').count() == 3 && c.split('.').all(dec) && pre.is_none_or(ok_p)
    };
    let cargo = toml_min::parse(&read_utf8(&root.join("Cargo.toml"), "Cargo.toml")?)?;
    let mf = toml_min::parse(&read_utf8(&root.join("extension.toml"), "extension.toml")?)?;
    let ver = need!(mf["version"].as_str() => "Missing adapter version").to_owned();
    let nat = read_utf8(&root.join("native-server-version"), "native-server-version")?;
    let nat = nat.trim();
    chk!(ok_v(&ver) && ok_v(nat) => "Invalid adapter or native release version");
    chk!(cargo["package"]["version"] == ver => "Adapter Cargo and extension versions must match");
    chk!(mf["id"] == EXT_ID && mf["schema_version"] == 1 => "Unexpected extension ID or manifest schema version");
    chk!(mf["language_servers"].as_object().is_some_and(|s| s.len() == 1 && s.contains_key(SERVER_ID)) => "Unexpected language server ID");
    let srv = &mf["language_servers"][SERVER_ID];
    chk!(srv["languages"] == json!(["YAML", "Helm"]) && srv["language_ids"] == json!({"YAML": "yaml", "Helm": "helm"}) => "YAML and Helm language IDs must match the native LSP protocol");
    let repo = mf["repository"].as_str().unwrap_or("");
    chk!(repo.strip_prefix("https://github.com/").and_then(|r| r.trim_end_matches('/').split_once('/')).is_some_and(|(o, r)| !r.contains('/') && [o, r].iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))) && cargo["package"]["repository"] == repo) => "Adapter repository must match its Cargo package");
    chk!(mf["capabilities"].as_array().is_some_and(|c| c.contains(&json!({"kind": "process:exec", "command": "*", "args": ["version", "--json"]})) && c.contains(&json!({"kind": "download_file", "host": "github.com", "path": [NATIVE_OWNER, NATIVE_REPO, "releases", "download", "**"]}))) => "Required Zed process or download capability is missing");
    chk!(tag.is_none_or(|t| t == format!("v{ver}")) => "Release tag must match v plus the adapter version");
    Ok(Identity(cargo, mf, ver, nat.into()))
}

pub fn wasm_identity(data: &[u8]) -> Res<(String, Vec<String>)> {
    chk!(data.len() > 8 && &data[..8] == b"\0asm\x0d\0\x01\0" => "Expected a wasm32-wasip2 component");
    fn leb(s: &mut &[u8]) -> Res<usize> {
        let mut res = 0;
        for sh in (0..35).step_by(7) {
            let (&b, r) = need!(s.split_first() => "Truncated WASM length");
            *s = r;
            chk!(sh != 28 || b < 16 => "Overflowing WASM length");
            res |= ((b & 127) as usize) << sh;
            if b < 128 {
                return Ok(res);
            }
        }
        Err("Invalid WASM length".into())
    }
    fn walk(mut v: &[u8], depth: usize, out: &mut [Vec<Vec<u8>>; 2]) -> Res {
        chk!(depth <= 16 => "Excessive nested WASM components");
        chk!(v.len() >= 8 && &v[..4] == b"\0asm" && matches!(&v[4..8], b"\x01\0\0\0" | b"\x0d\0\x01\0") => "Invalid nested WASM header");
        let comp = &v[4..8] == b"\x0d\0\x01\0";
        v = &v[8..];
        while let Some((&sec, rest)) = v.split_first() {
            v = rest;
            let sz = leb(&mut v)?;
            chk!(sz <= v.len() && sec <= if comp { 11 } else { 13 } => "Invalid WASM section");
            let (mut pay, next) = v.split_at(sz);
            v = next;
            if sec == 0 {
                let nl = leb(&mut pay)?;
                chk!(nl <= pay.len() => "Invalid WASM custom section");
                let nm = need!(std::str::from_utf8(&pay[..nl]).ok() => "Invalid WASM custom section name");
                if matches!(nm, "zed:api-version" | "argo:release") {
                    out[(nm == "argo:release") as usize].push(pay[nl..].to_vec());
                }
            } else if comp && matches!(sec, 1 | 4) {
                walk(pay, depth + 1, out)?;
            }
        }
        Ok(())
    }
    let mut out = [Vec::new(), Vec::new()];
    walk(data, 0, &mut out)?;
    chk!(out[0].len() == 1 && out[1].len() == 1 => "Missing or duplicate Zed API or release metadata section");
    let v = &out[0][0];
    chk!(v.len() == 6 => "Invalid Zed API version section");
    let u = |i| u16::from_be_bytes([v[i], v[i + 1]]);
    let txt = need!(std::str::from_utf8(&out[1][0]).ok() => "Invalid adapter release metadata");
    let rel: Vec<_> = txt.lines().map(str::to_string).collect();
    chk!(rel.len() == 3 => "Invalid adapter release metadata");
    Ok((format!("{}.{}.{}", u(0), u(2), u(4)), rel))
}

pub fn dependency_notices(root: &Path) -> Res<BTreeMap<String, Vec<u8>>> {
    let up_p = root.join("licenses/upstream.json");
    let upstream = jparse(&read_bounded(&up_p, MAX_TEXT)?)?;
    let (mut files, mut out_pkgs) = (BTreeMap::new(), Vec::new());
    let ks = "LICENSE LICENCE NOTICE COPYING COPYRIGHT PATENTS";
    for pkg in dep_packages(root)? {
        let (name, ver) = (js(&pkg["name"]), js(&pkg["version"]));
        let dir = Path::new(js(&pkg["manifest_path"])).parent().unwrap();
        let mut found = BTreeMap::new();
        for p in dir_paths(dir)? {
            let fnm = fname(&p);
            let up = fnm.to_ascii_uppercase();
            if p.is_file() && ks.split(' ').any(|k| up.starts_with(k)) {
                found.insert(fnm, read_bounded(&p, MAX_TEXT)?);
            }
        }
        if let Some(p) = pkg["license_file"].as_str().map(|lf| dir.join(lf)) {
            found.insert(fname(&p), read_bounded(&p, MAX_TEXT)?);
        }
        let (key, mut origin) = (format!("{name}-{ver}"), json!({"kind": "crate"}));
        if found.is_empty() {
            let pin = need!(upstream.get(&key) => "Missing original license text for {name}");
            let vcs = jparse(&read_bounded(&dir.join(".cargo_vcs_info.json"), MAX_TEXT)?)?;
            chk!(pin.get("repository") == pkg.get("repository") && pin.get("commit") == vcs["git"].get("sha1") && pin.get("pathInVcs") == vcs.get("path_in_vcs") => "Upstream license source differs from the locked crate");
            let up_f = need!(pin["files"].as_object().filter(|m| !m.is_empty()) => "Upstream license inventory is empty");
            for (fnm, src) in up_f {
                let rel = Path::new(need!(src["path"].as_str() => "Unsafe upstream license path"));
                chk!(rel.components().all(|c| matches!(c, Component::Normal(_))) && rel.starts_with("licenses/upstream") && rel.components().count() >= 3 => "Unsafe upstream license path");
                let val = read_bounded(&root.join(rel), MAX_TEXT)?;
                chk!(src["sha256"] == sha256_hex(&val) => "Pinned upstream license checksum mismatch");
                found.insert(fnm.clone(), val);
            }
            origin = pin.clone();
            origin["kind"] = json!("upstream");
        }
        let mut digests = Map::new();
        for (fnm, val) in found {
            digests.insert(fnm.clone(), json!(sha256_hex(&val)));
            files.insert(format!("licenses/{key}/{fnm}"), val);
        }
        out_pkgs.push(json!({"files": digests, "license": pkg["license"], "name": name, "source": origin, "version": ver}));
    }
    let doc = rustc_sysroot(root)?.join("share/doc/rust");
    for (sub, pfx, sfx) in [("", "COPYRIGHT", ".html"), ("licenses", "", ".txt")] {
        for p in dir_paths(&doc.join(sub)).unwrap_or_default() {
            let n = fname(&p);
            if n.starts_with(pfx) && n.ends_with(sfx) {
                files.insert(format!("licenses/rust/{n}"), read_bounded(&p, MAX_TEXT)?);
            }
        }
    }
    chk!("Apache-2.0.txt MIT.txt COPYRIGHT-library.html".split(' ').all(|r| files.contains_key(&format!("licenses/rust/{r}"))) => "Rust standard library license text is missing");
    let tp = jpretty(&Value::Array(out_pkgs));
    files.insert("licenses/THIRD_PARTY.json".into(), tp);
    Ok(files)
}

pub fn clean_source(root: &Path, commit: &str) -> Res {
    let head = git(root, &["rev-parse", "HEAD"]).ok();
    let st_a = ["status", "--porcelain", "--untracked-files=all", "--", "."];
    chk!(head.as_deref() == Some(commit) && git(root, &st_a).is_ok_and(|s| s.is_empty()) && is_hex_sha40(commit) => "Adapter release requires the exact clean committed source");
    Ok(())
}

pub fn package(root: &Path, wasm: &Path, out: &Path, sha: &str, tag: Option<&str>) -> Res<Value> {
    let Identity(cargo, mf_v, ver, nat) = identity(root, tag)?;
    clean_source(root, sha)?;
    let data = read_bounded(wasm, 16 * 1024 * 1024)?;
    let (api, release) = wasm_identity(&data)?;
    let dep = &cargo["dependencies"]["zed_extension_api"];
    chk!(dep.as_str().or_else(|| dep["version"].as_str()).is_some_and(|e| e.starts_with('=') && api == &e[1..]) => "WASM API version differs from the pinned dependency");
    chk!(release == [EXT_ID, ver.as_str(), nat.as_str()] => "WASM release metadata differs from the extension ID, version, or native pin");
    chk!(fs::symlink_metadata(out).is_err() => "Output must not already exist");
    let mut mf = read_utf8(&root.join("extension.toml"), "extension.toml")?;
    chk!(mf_v.get("lib").is_none_or(|l| *l == json!({"kind": "Rust", "version": api})) => "Extension library declaration differs from the compiled WASM API");
    let _ = mf_v
        .get("lib")
        .is_none()
        .then(|| mf.push_str(&format!("\n[lib]\nkind = \"Rust\"\nversion = \"{api}\"\n")));
    let lic = read_bounded(&root.join("LICENSE"), MAX_TEXT)?;
    let mut files = BTreeMap::from([("LICENSE".into(), lic), ("extension.wasm".into(), data)]);
    files.insert("extension.toml".into(), mf.into_bytes());
    let snips = need!(mf_v["snippets"].as_array().filter(|a| !a.is_empty()) => "Adapter manifest has no snippet resources");
    for item in snips {
        let n = need!(item.as_str() => "Unsafe or duplicate adapter resource path");
        chk!(!n.starts_with('/') && !["..", "\\", ":", "//"].iter().any(|s| n.contains(s)) && n.starts_with("snippets/") && n.ends_with(".json") && !files.contains_key(n) => "Unsafe or duplicate adapter resource path");
        let val = read_bounded(&root.join(n), MAX_TEXT)?;
        chk!(jparse(&val).is_ok_and(|v| v.is_object()) => "Snippet resource must be a JSON object");
        files.insert(n.into(), val);
    }
    files.extend(dependency_notices(root)?);
    let hf = |(k, v): (&String, &Vec<u8>)| (k.clone(), json!(sha256_hex(v)));
    let hashes: Map<_, _> = files.iter().map(hf).collect();
    let mut rec = json!({
        "apiVersion": api, "editorAcceptance": "not-executed", "extensionId": EXT_ID,
        "files": hashes, "kind": "zed-adapter", "nativeServerVersion": nat,
        "schemaVersion": 1, "sourceCommit": sha, "target": "wasm32-wasip2", "version": ver,
    });
    let encoded = jpretty(&rec);
    files.insert("MANIFEST.json".into(), encoded.clone());
    let pkg_n = need!(cargo["package"]["name"].as_str() => "Missing package.name");
    let archive = format!("{pkg_n}-{ver}.zip");
    let pf = |(k, v)| (format!("{EXT_ID}/{k}"), v);
    let pfx: BTreeMap<_, _> = files.into_iter().map(pf).collect();
    let zip = zip_store::write_deterministic(&pfx)?;
    let parent = need!(out.parent() => "Invalid output path");
    mkdir(parent)?;
    let ts = UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let stage = TempDir(parent.join(format!(".zed-package-{}-{ts}", std::process::id())));
    mkdir(&stage.0)?;
    write_bytes(&stage.0.join(&archive), &zip)?;
    write_bytes(&stage.0.join("zed-adapter.json"), &encoded)?;
    let (zh, eh) = (sha256_hex(&zip), sha256_hex(&encoded));
    let mut ss = [(archive.as_str(), zh), ("zed-adapter.json", eh)];
    ss.sort();
    let txt: String = ss.iter().map(|(n, h)| format!("{h}  {n}\n")).collect();
    write_bytes(&stage.0.join("SHA256SUMS"), txt)?;
    clean_source(root, sha)?;
    fs::rename(&stage.0, out).map_err(|e| format!("Failed activating output: {e}"))?;
    rec["archive"] = json!(out.join(&archive).to_string_lossy());
    Ok(rec)
}
