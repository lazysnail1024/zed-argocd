//! Acceptance tests use the production installer and real temporary files.
#[path = "../src/distribution.rs"]
mod distribution;
#[path = "../src/identity.rs"]
mod identity;

use distribution::{Host, Target};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::{fs, time::UNIX_EPOCH};

const V: &str = "0.1.0";
const BASE: &str = "https://github.com/lazysnail1024/argocd-lsp/releases/download";
const T0: Target = Target {
    platform: "linux-amd64",
    executable: "argocd-ls",
};
static NEXT: AtomicU64 = AtomicU64::new(0);

macro_rules! ok {
    ($($e:expr);+) => {{ $(assert!($e);)+ }};
}
macro_rules! has {
    ($s:expr => $($p:expr),+) => { $(assert!($s.contains($p), "missing {:?}: {}", $p, $s);)+ };
}
macro_rules! race {
    ($r:expr => $f:expr) => {{
        let mut h = FakeHost::def();
        h.pub_fn = Some(Box::new($f));
        ($r.run(&mut h).unwrap(), h.rec.take().unwrap(), h)
    }};
}
fn rd(p: impl AsRef<Path>) -> Vec<u8> {
    fs::read(p).unwrap()
}
fn wr(p: impl AsRef<Path>, b: impl AsRef<[u8]>) {
    fs::write(p, b).unwrap();
}
fn sib(p: &Path, n: &str) -> PathBuf {
    p.parent().unwrap().join(n)
}
fn rel(v: &str) -> Vec<u8> {
    let j = json!({"product": "argo-cd", "serverVersion": v, "adapterContractVersion": 1, "analysisReady": true, "configSchemaVersions": [1], "reportSchemaVersions": [1], "toolkitVersion": "fixture", "catalogHash": "a".repeat(64), "sourceCommit": "b".repeat(40), "dirty": false, "buildMode": "release"});
    serde_json::to_vec(&j).unwrap()
}
fn sums(t: Target, v: &str, d: &[u8]) -> Vec<u8> {
    format!("{:x}  {}\n", Sha256::digest(d), t.asset(v)).into_bytes()
}
fn seed(dir: &Path, t: Target, v: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let (d, bin) = (rel(v), dir.join(t.executable));
    wr(dir.join("SHA256SUMS"), sums(t, v, &d));
    wr(&bin, d);
    bin
}

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let t = UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let p = std::env::temp_dir().join(format!("argocd-install-{}-{t}-{n}", std::process::id()));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn slot(&self, t: Target, v: &str) -> PathBuf {
        self.0.join("servers").join(format!("v{v}-{}", t.platform))
    }
    fn ls(&self, pfx: &str) -> Vec<PathBuf> {
        let d = fs::read_dir(self.0.join("servers")).unwrap();
        let f = |p: &PathBuf| p.file_name().unwrap().to_str().unwrap().starts_with(pfx);
        d.map(|e| e.unwrap().path()).filter(f).collect()
    }
    fn gens(&self, t: Target, v: &str) -> Vec<PathBuf> {
        self.ls(&format!("v{v}-{}.gen-", t.platform))
    }
    fn run(&self, h: &mut FakeHost) -> Result<PathBuf, String> {
        distribution::install(h, &self.0, T0, V)
    }
    fn tv(&self, h: &mut FakeHost, t: Target, v: &str) -> Result<PathBuf, String> {
        distribution::install(h, &self.0, t, v)
    }
    fn online(&self) -> PathBuf {
        self.run(&mut FakeHost::def()).unwrap()
    }
    fn clean(&self, t: Target, v: &str) {
        ok!(!self.slot(t, v).exists(); self.gens(t, v).is_empty(); self.ls(".stage-").is_empty());
    }
    fn reuse(&self, t: Target, v: &str, exp: &Path) -> FakeHost {
        let mut off = FakeHost::default();
        ok!(self.tv(&mut off, t, v).unwrap() == exp; off.downloads.is_empty());
        off
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

type DlFn = Box<dyn FnMut(&str, &Path, &[u8]) -> Result<(), String>>;
type IdFn = Box<dyn FnMut(&Path, &str) -> Result<(), String>>;
type PubFn = Box<dyn FnMut(&Path, &Path, &mut Option<PathBuf>) -> std::io::Result<()>>;

#[derive(Default)]
struct FakeHost {
    assets: HashMap<String, Vec<u8>>,
    downloads: Vec<String>,
    perms: Vec<PathBuf>,
    probes: Vec<PathBuf>,
    fail_perm: bool,
    dl_fn: Option<DlFn>,
    id_fn: Option<IdFn>,
    pub_fn: Option<PubFn>,
    rec: Option<PathBuf>,
}
impl FakeHost {
    fn def() -> Self {
        Self::online(T0, V)
    }
    fn online(t: Target, v: &str) -> Self {
        Self::online_with(t, v, rel(v))
    }
    fn online_with(t: Target, v: &str, d: Vec<u8>) -> Self {
        let mut h = Self::default();
        h.set(v, "SHA256SUMS", sums(t, v, &d));
        h.set(v, &t.asset(v), d);
        h
    }
    fn set(&mut self, v: &str, n: &str, d: Vec<u8>) {
        self.assets.insert(format!("{BASE}/v{v}/{n}"), d);
    }
}
impl Host for FakeHost {
    fn publish_directory(&mut self, st: &Path, dst: &Path) -> std::io::Result<()> {
        match &mut self.pub_fn {
            Some(f) => f(st, dst, &mut self.rec),
            None => fs::rename(st, dst),
        }
    }
    fn download(&mut self, url: &str, dst: &Path) -> Result<(), String> {
        self.downloads.push(url.to_owned());
        let Some(d) = self.assets.get(url) else {
            return Err("offline, 404, or download denied".into());
        };
        fs::write(dst, d).map_err(|e| e.to_string())?;
        self.dl_fn.as_mut().map_or(Ok(()), |f| f(url, dst, d))
    }
    fn executable(&mut self, p: &Path) -> Result<(), String> {
        self.perms.push(p.to_owned());
        (!self.fail_perm).then_some(()).ok_or("chmod denied".into())
    }
    fn identity(&mut self, p: &Path, v: &str) -> Result<(), String> {
        self.probes.push(p.to_owned());
        match &mut self.id_fn {
            Some(f) => f(p, v),
            None => identity::validate_release(&rd(p), v),
        }
    }
}

#[test]
fn all_five_platforms_install_the_exact_asset_and_reuse_cache_offline() {
    for spec in "linux/x86_64/linux-amd64/argocd-ls linux/aarch64/linux-arm64/argocd-ls macos/x86_64/darwin-amd64/argocd-ls macos/aarch64/darwin-arm64/argocd-ls windows/x86_64/windows-amd64/argocd-ls.exe".split(' ') {
        let p: Vec<_> = spec.split('/').collect();
        let t = Target::resolve(p[0], p[1]).unwrap();
        let (r, mut h) = (Scratch::new(), FakeHost::online(t, V));
        let path = r.tv(&mut h, t, V).unwrap();
        ok!((t.platform, t.executable) == (p[2], p[3]); r.gens(t, V).contains(&path.parent().unwrap().to_owned()); path.file_name().unwrap() == p[3]);
        ok!(!r.slot(t, V).exists(); path.is_absolute(); rd(&path) == rel(V); h.downloads == ["SHA256SUMS", &t.asset(V)].map(|n| format!("{BASE}/v{V}/{n}")); h.probes.len() == 1; r.ls(".stage-").is_empty(); r.reuse(t, V, &path).probes == [path]);
    }
    ok!(Target::resolve("windows", "aarch64").is_err(); Target::resolve("linux", "riscv64").is_err());
}

#[test]
fn bad_checksums_and_binaries_are_rejected_before_execution() {
    let good = sums(T0, V, &rel(V));
    let gs = String::from_utf8(good.clone()).unwrap();
    let (a, z) = (T0.asset(V), "0".repeat(64));
    macro_rules! bad_mf {
        ($($k:expr => $v:expr);+) => { for (name, mf) in [$(($k, $v)),+] { let (r, mut h) = (Scratch::new(), FakeHost::def()); h.set(V, "SHA256SUMS", mf); ok!(r.run(&mut h).is_err(); h.perms.is_empty(); h.probes.is_empty(); name == "wrong-sha" || h.downloads.len() == 1); r.clean(T0, V); } };
    }
    bad_mf!(
        "empty" => vec![]; "malformed" => b"not-a-checksum\n".to_vec(); "non-utf8" => vec![255];
        "wrong-asset" => gs.replace("linux-amd64", "linux-arm64").into_bytes();
        "duplicate" => [good.clone(), good.clone()].concat(); "truncated" => good[..50].to_vec();
        "wrong-sha" => format!("{z}  {a}\n").into_bytes(); "traversal" => format!("{z}  ../{a}\n").into_bytes();
        "oversized" => vec![b'a'; 64 * 1024 + 1]
    );
    for d in [vec![], b"truncated".to_vec(), vec![b'x'; rel(V).len()]] {
        let (r, mut h) = (Scratch::new(), FakeHost::def());
        h.set(V, &a, d);
        ok!(r.run(&mut h).is_err(); h.perms.is_empty(); h.probes.is_empty(); r.ls(".stage-").is_empty());
    }
}

#[test]
fn download_interruptions_and_failures_preserve_offline_versions() {
    for part in ["SHA256SUMS".into(), T0.asset(V)] {
        let (r, mut h, p2) = (Scratch::new(), FakeHost::def(), part.clone());
        h.dl_fn = Some(Box::new(move |u, dst, d| {
            if !u.ends_with(&p2) {
                return Ok(());
            }
            wr(dst, &d[..d.len() / 2]);
            Err("download interrupted".into())
        }));
        has!(r.run(&mut h).unwrap_err() => "interrupted", &format!("{BASE}/v{V}/{part}"), "settings.serverPath");
        ok!(r.ls(".stage-").is_empty(); h.probes.is_empty());
        h.dl_fn = None;
        ok!(r.run(&mut h).unwrap().is_file());
    }
    let a2 = T0.asset("0.2.0");
    let parts = [("SHA256SUMS", "checksum manifest"), (&a2, "native server")];
    for msg in "HTTP 403 Forbidden|HTTP 404 Not Found|request timed out".split('|') {
        for (a, ph) in parts {
            let r = Scratch::new();
            let (old, url) = (r.online(), format!("{BASE}/v0.2.0/{a}"));
            let (old_b, mut next) = (rd(&old), FakeHost::online(T0, "0.2.0"));
            let (u2, m2) = (url.clone(), msg.to_owned());
            let f =
                move |u: &str, _: &Path, _: &[u8]| if u == u2 { Err(m2.clone()) } else { Ok(()) };
            next.dl_fn = Some(Box::new(f));
            has!(r.tv(&mut next, T0, "0.2.0").unwrap_err() => ph, &url, msg, "v0.2.0", "linux-amd64", "settings.serverPath");
            ok!(next.downloads.last() == Some(&url); next.perms.is_empty(); next.probes.is_empty(); rd(&old) == old_b);
            r.clean(T0, "0.2.0");
            r.reuse(T0, V, &old);
            next.dl_fn = None;
            ok!(rd(r.tv(&mut next, T0, "0.2.0").unwrap()) == rel("0.2.0"); rd(&old) == old_b);
        }
    }
    let (r, mut off) = (Scratch::new(), FakeHost::default());
    has!(r.run(&mut off).unwrap_err() => "v0.1.0", "linux-amd64", "settings.serverPath");
    ok!(off.probes.is_empty());
    r.clean(T0, V);
}

#[test]
fn chmod_process_and_identity_failures_reject_and_recover() {
    for perm in [true, false] {
        let (r, mut h) = (Scratch::new(), FakeHost::def());
        h.fail_perm = perm;
        let _ = (!perm).then(|| h.id_fn = Some(Box::new(|_, _| Err("probe failed".into()))));
        ok!(r.run(&mut h).is_err(); h.probes.is_empty() == perm);
        r.clean(T0, V);
        (h.fail_perm, h.id_fn) = (false, None);
        ok!(r.run(&mut h).is_ok());
    }
    let bad = json!({"product": "argo-workflows", "serverVersion": "0.2.0", "adapterContractVersion": 2, "analysisReady": false, "buildMode": "development", "dirty": true, "sourceCommit": "unknown"});
    for (f, val) in bad.as_object().unwrap() {
        let mut id: Value = serde_json::from_slice(&rel(V)).unwrap();
        id[f] = val.clone();
        let b = serde_json::to_vec(&id).unwrap();
        let (r, mut h) = (Scratch::new(), FakeHost::online_with(T0, V, b));
        ok!(r.run(&mut h).is_err(); h.probes.len() == 1);
        r.clean(T0, V);
    }
    let mut dev: Value = serde_json::from_slice(&rel(V)).unwrap();
    (dev["buildMode"], dev["dirty"], dev["sourceCommit"]) =
        (json!("development"), json!(true), Value::Null);
    let raw = serde_json::to_vec(&dev).unwrap();
    ok!(identity::validate(&raw).is_ok(); identity::validate_release(&raw, V).is_err());
}

#[test]
fn corrupt_or_mismatched_cache_and_failed_upgrades_stay_safe() {
    for fault in "binary checksum missing-binary missing-checksum".split(' ') {
        let r = Scratch::new();
        let (p, mut off, mut fix) = (r.online(), FakeHost::default(), FakeHost::def());
        let s = sib(&p, "SHA256SUMS");
        match fault {
            "binary" => wr(&p, b"corrupted"),
            "checksum" => wr(&s, b"invalid"),
            f => fs::remove_file(if f == "missing-binary" { &p } else { &s }).unwrap(),
        }
        ok!(r.run(&mut off).is_err(); off.probes.is_empty());
        let prev = (fs::read(&p).ok(), fs::read(&s).ok());
        let fixed = r.run(&mut fix).unwrap();
        ok!(fixed != p; rd(&fixed) == rel(V); r.ls(".stage-").is_empty(); (fs::read(&p).ok(), fs::read(&s).ok()) == prev; fix.downloads.len() == 2; fix.probes.len() == 1);
        r.reuse(T0, V, &fixed);
    }
    let (r, other, mut off) = (Scratch::new(), rel("0.2.0"), FakeHost::default());
    let p = r.online();
    wr(&p, &other);
    wr(sib(&p, "SHA256SUMS"), sums(T0, V, &other));
    ok!(r.run(&mut off).unwrap_err().contains("matching version 0.1.0"); off.probes == [p]);
    let r = Scratch::new();
    let (old, mut off, mut h2) = (
        r.online(),
        FakeHost::default(),
        FakeHost::online(T0, "0.2.0"),
    );
    let old_b = rd(&old);
    ok!(r.tv(&mut off, T0, "0.2.0").is_err(); off.probes.is_empty(); !r.slot(T0, "0.2.0").exists(); rd(&old) == old_b);
    let next = r.tv(&mut h2, T0, "0.2.0").unwrap();
    ok!(old != next; rd(&old) == old_b; rd(next) == rel("0.2.0"));
    r.reuse(T0, V, &old);
}

#[test]
fn explicit_path_and_pin_validation_enforce_exact_contracts() {
    let lp = |v: Option<&Value>, f: Option<&str>, w| {
        distribution::local_path(v, f.map(str::to_owned), w)
    };
    let cfg = json!("/opt/argo custom/argocd-ls");
    ok!(lp(Some(&cfg), Some("/usr/bin/argocd-ls"), false).unwrap().as_deref() == Some("/opt/argo custom/argocd-ls"); lp(None, Some("/usr/bin/argocd-ls"), false).unwrap().as_deref() == Some("/usr/bin/argocd-ls"); lp(None, None, false).unwrap().is_none());
    ok!(json!([null, false, "", "relative/argocd-ls", "C:relative.exe"]).as_array().unwrap().iter().all(|b| lp(Some(b), Some("/valid/fallback"), false).is_err()); "C:/tools/argocd-ls.exe|D:\\tools\\argocd-ls.exe|\\\\host\\share\\argocd-ls.exe|//host/share/argocd-ls.exe".split('|').all(|p| lp(Some(&json!(p)), None, true).unwrap().as_deref() == Some(p)));
    ok!("C:argocd-ls.exe|/unix/path|relative.exe|1:/file.exe".split('|').all(|b| lp(Some(&json!(b)), None, true).is_err()); "../0.1.0|0.1.0/other|latest|v0.1.0|0.1.0-alpha..1|0.1.0-alpha.01|0.1.0-|00.1.0|0.1.0+build.1|0.1.0-alpha/1|0.1.0\n|0.1".split('|').all(|pin| { let (r, mut h) = (Scratch::new(), FakeHost::default()); r.tv(&mut h, T0, pin).is_err() && h.downloads.is_empty() && !r.0.join("servers").exists() }));
    let ver = distribution::server_version();
    let (r, mut h) = (Scratch::new(), FakeHost::online(T0, ver));
    let p = r.tv(&mut h, T0, ver).unwrap();
    ok!(ver == include_str!("../native-server-version").trim(); h.downloads == ["SHA256SUMS", &T0.asset(ver)].map(|n| format!("{BASE}/v{ver}/{n}")); rd(&p) == rel(ver));
    r.reuse(T0, ver, &p);
    let (r, b) = (Scratch::new(), rel("0.0.1-alpha.1"));
    let mut w = FakeHost::online_with(T0, ver, b);
    ok!(r.tv(&mut w, T0, ver).unwrap_err().contains(&format!("matching version {ver}")); r.gens(T0, ver).is_empty(); "0.0.1 0.0.1-alpha.1 1.2.3-rc.0 2.0.0-beta-test.2".split(' ').all(|v| { let (r, mut h) = (Scratch::new(), FakeHost::online(T0, v)); rd(r.tv(&mut h, T0, v).unwrap()) == rel(v) && h.downloads[0].ends_with(&format!("/v{v}/SHA256SUMS")) }));
}

#[cfg(unix)]
#[test]
fn cache_and_download_symlinks_are_refused_without_touching_external_data() {
    use std::os::unix::fs::symlink;
    let relink = |t: &Path, d: &Path| {
        let _ = fs::remove_dir_all(d).or_else(|_| fs::remove_file(d));
        symlink(t, d).unwrap();
    };
    for loc in "servers slot checksum binary stage download-binary".split(' ') {
        let (r, ext) = (Scratch::new(), Scratch::new());
        let (sent, ext_b) = (ext.0.join("sentinel"), seed(&ext.0, T0, V));
        let (slot, mut h) = (r.slot(T0, V), FakeHost::def());
        wr(&sent, b"untouched");
        match loc {
            "servers" => symlink(&ext.0, r.0.join("servers")).unwrap(),
            "slot" => {
                fs::create_dir(r.0.join("servers")).unwrap();
                symlink(&ext.0, &slot).unwrap();
            }
            "stage" | "download-binary" => {
                let (e0, eb, st) = (ext.0.clone(), ext_b.clone(), loc == "stage");
                h.dl_fn = Some(Box::new(move |u, d, _| {
                    if u.ends_with("SHA256SUMS") == st {
                        let (s, dst) = if st {
                            (&e0, d.parent().unwrap())
                        } else {
                            (&eb, d)
                        };
                        relink(s, dst);
                    }
                    Ok(())
                }));
            }
            _ => {
                seed(&slot, T0, V);
                let f = ["argocd-ls", "SHA256SUMS"][(loc == "checksum") as usize];
                relink(&ext.0.join(f), &slot.join(f));
                h.assets.clear();
            }
        }
        ok!(r.run(&mut h).is_err(); h.probes.is_empty(); rd(&sent) == b"untouched"; rd(&ext_b) == rel(V));
    }
}

#[test]
fn legacy_slots_abandoned_staging_and_generation_enumeration() {
    let r = Scratch::new();
    let leg = seed(&r.slot(T0, V), T0, V);
    wr(sib(&leg, "legacy-owner"), b"keep");
    let off = r.reuse(T0, V, &leg);
    ok!(off.perms == [leg.clone()]; rd(sib(&leg, "legacy-owner")) == b"keep"; off.probes == [leg]; r.gens(T0, V).is_empty());
    let r = Scratch::new();
    let stale = r.0.join("servers/.stage-abandoned");
    fs::create_dir_all(&stale).unwrap();
    wr(stale.join("argocd-ls"), b"partial");
    let p = r.online();
    ok!(r.gens(T0, V).contains(&p.parent().unwrap().to_owned()); rd(stale.join("argocd-ls")) == b"partial");
    let r = Scratch::new();
    fs::create_dir(r.0.join("servers")).unwrap();
    for n in "v0.2.0-linux-amd64.gen-1-0 v0.1.0-linux-arm64.gen-1-0 v0.1.0-linux-amd64.gen-1 v0.1.0-linux-amd64.gen--0 v0.1.0-linux-amd64.gen-1-0-extra v0.1.0-linux-amd64.gen-+1-0 .stage-v0.1.0-linux-amd64.gen-1-0 v0.1.0-linux-amd64.gen-9999999999999999999999999999999999999999-0".split(' ') {
        seed(&r.0.join("servers").join(n), T0, V);
    }
    let mut off = FakeHost::default();
    ok!(r.run(&mut off).is_err(); off.probes.is_empty());
    r.reuse(T0, V, &r.online());
}

#[test]
fn concurrent_winners_and_publication_races_preserve_returned_paths() {
    for vanish in [false, true] {
        let (r, mut h) = (Scratch::new(), FakeHost::def());
        let (mut win, mut st) = (Some(r.slot(T0, V)), None);
        h.id_fn = Some(Box::new(move |p, v| {
            identity::validate_release(&rd(p), v)?;
            let d = p.parent().unwrap();
            let is_st = d
                .file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(".stage-");
            if is_st {
                st = Some(d.to_owned());
                if let Some(w) = win.take() {
                    seed(&w, T0, V);
                    wr(w.join("winner-marker"), b"win");
                }
            } else if vanish {
                let _ = st.take().map(|s| fs::remove_dir_all(s).unwrap());
            }
            Ok(())
        }));
        ok!(sib(&r.run(&mut h).unwrap(), "winner-marker").is_file(); h.probes.len() == 2; r.ls(".stage-").is_empty());
    }
    let (r, mut h) = (Scratch::new(), FakeHost::def());
    let slot = r.slot(T0, V);
    fs::create_dir_all(&slot).unwrap();
    wr(slot.join("preserved"), b"old");
    let e = || Err(Error::new(ErrorKind::PermissionDenied, "denied"));
    h.pub_fn = Some(Box::new(move |_, _, _| e()));
    ok!(r.run(&mut h).unwrap_err().contains("Cannot publish verified server generation"); rd(slot.join("preserved")) == b"old"; r.ls(".stage-").is_empty(); r.gens(T0, V).is_empty(); r.online().parent().unwrap() != slot; rd(slot.join("preserved")) == b"old");
    for dmg in "fresh legacy generation".split(' ') {
        let r = Scratch::new();
        let dp = (dmg == "legacy")
            .then(|| seed(&r.slot(T0, V), T0, V))
            .or_else(|| (dmg == "generation").then(|| r.online()));
        if let Some(p) = &dp {
            wr(p, b"bad");
            wr(sib(p, "old-owner"), b"keep");
        }
        let (root_p, mut ran) = (r.0.clone(), false);
        let (pa, pb, _) = race!(r => move |st, dst, rec| {
            if !ran { ran = true; let w = distribution::install(&mut FakeHost::def(), &root_p, T0, V).unwrap(); wr(sib(&w, "winner-returned"), b"B"); *rec = Some(w); }
            fs::rename(st, dst)
        });
        ok!(rd(&pa) == rel(V); rd(&pb) == rel(V); rd(sib(&pb, "winner-returned")) == b"B");
        let _ = dp.map(|p| ok!(rd(&p) == b"bad"; rd(sib(&p, "old-owner")) == b"keep"));
        let mut off = FakeHost::default();
        let warm = r.run(&mut off).unwrap();
        ok!(warm == pa || warm == pb; rd(warm) == rel(V); off.downloads.is_empty(); r.ls(".stage-").is_empty());
    }
    for perm in [false, true] {
        let r = Scratch::new();
        let (sel, rec, h) = race!(r => move |st, dst, rec| {
            *rec = Some(seed(dst, T0, V));
            wr(dst.join("winner-returned"), b"win");
            let e = fs::rename(st, dst).unwrap_err();
            Err(Error::new([e.kind(), ErrorKind::PermissionDenied][perm as usize], e))
        });
        ok!(sel == rec; rd(&sel) == rel(V); h.probes.len() == 2; r.ls(".stage-").is_empty(); rd(sib(&sel, "winner-returned")) == b"win");
        r.reuse(T0, V, &sel);
    }
    let (r, mut first) = (Scratch::new(), true);
    let (sel, c, _) = race!(r => move |st, dst, rec| {
        if first { first = false; fs::create_dir(dst).unwrap(); wr(dst.join("unrelated-owner"), b"keep"); *rec = Some(dst.to_owned()); }
        fs::rename(st, dst)
    });
    ok!(sel.parent().unwrap() != c; rd(&sel) == rel(V); r.ls(".stage-").is_empty(); rd(c.join("unrelated-owner")) == b"keep");
    let r = Scratch::new();
    let (sel, ru, _) = race!(r => |st, dst, rec| { fs::rename(st, dst)?; fs::create_dir(st).unwrap(); wr(st.join("next-installer"), b"next"); *rec = Some(st.to_owned()); Ok(()) });
    ok!(rd(ru.join("next-installer")) == b"next"; rd(&sel) == rel(V); ru.join("next-installer").is_file());
    r.reuse(T0, V, &sel);
}
