//! Verified, version-pinned installation inside Zed's extension work directory.
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::{fs, time::UNIX_EPOCH};

type Res<T = ()> = Result<T, String>;
const MAX_BINARY: u64 = 128 * 1024 * 1024;
const MAX_SUMS: u64 = 64 * 1024;
const REPO: &str = "lazysnail1024/argocd-lsp";

macro_rules! chk {
    ($c:expr => $($t:tt)+) => { if !$c { return Err(format!($($t)+)); } };
}
macro_rules! need {
    ($e:expr => $($t:tt)+) => { match $e { Some(v) => v, None => return Err(format!($($t)+)) } };
}
fn es(e: impl std::fmt::Display) -> String {
    e.to_string()
}
fn dig(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}
pub fn server_version() -> &'static str {
    include_str!("../native-server-version").trim()
}
fn valid_ver(v: &str) -> bool {
    let num = |p: &str| dig(p) && (p == "0" || !p.starts_with('0'));
    let (c, pre) = v.split_once('-').map_or((v, None), |(c, p)| (c, Some(p)));
    let ch = |b: u8| b.is_ascii_alphanumeric() || b == b'-';
    let ok_s = |s: &str| !s.is_empty() && s.bytes().all(ch) && (!dig(s) || num(s));
    c.split('.').count() == 3 && c.split('.').all(num) && pre.is_none_or(|p| p.split('.').all(ok_s))
}

pub trait Host {
    fn download(&mut self, url: &str, destination: &Path) -> Res;
    fn executable(&mut self, path: &Path) -> Res;
    fn identity(&mut self, path: &Path, version: &str) -> Res;
    fn publish_directory(&mut self, staging: &Path, destination: &Path) -> std::io::Result<()> {
        fs::rename(staging, destination)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub platform: &'static str,
    pub executable: &'static str,
}
impl Target {
    pub fn resolve(os: &str, arch: &str) -> Res<Self> {
        let (platform, executable) = match (os, arch) {
            ("linux", "x86_64") => ("linux-amd64", "argocd-ls"),
            ("linux", "aarch64") => ("linux-arm64", "argocd-ls"),
            ("macos", "x86_64") => ("darwin-amd64", "argocd-ls"),
            ("macos", "aarch64") => ("darwin-arm64", "argocd-ls"),
            ("windows", "x86_64") => ("windows-amd64", "argocd-ls.exe"),
            _ => return Err(format!("No managed Argo CD server is published for {os}/{arch}. Configure settings.serverPath with a compatible native build.")),
        };
        Ok(Self {
            platform,
            executable,
        })
    }
    pub fn asset(&self, v: &str) -> String {
        let ext = self.executable.strip_prefix("argocd-ls").unwrap_or("");
        format!("argocd-ls-{v}-{}{ext}", self.platform)
    }
}

pub fn local_path(val: Option<&Value>, found: Option<String>, win: bool) -> Res<Option<String>> {
    let msg = "settings.serverPath must be an absolute path string";
    let path = match val {
        Some(v) => Some(need!(v.as_str() => "{msg}").into()),
        None => found,
    };
    if let Some(p) = &path {
        let b = p.as_bytes();
        chk!((!win && p.starts_with('/')) || (win && (p.starts_with("\\\\") || p.starts_with("//") || (b.len() >= 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b"/\\".contains(&b[2])))) => "Server executable path must be absolute; correct settings.serverPath or your shell PATH");
    }
    Ok(path)
}
pub fn checksum(sums: &[u8], asset: &str) -> Res<String> {
    let text = need!(std::str::from_utf8(sums).ok() => "SHA256SUMS is not UTF-8");
    let (mut sel, mut names) = (None, HashSet::new());
    let ch = |b: u8| b.is_ascii_alphanumeric() || b"._-".contains(&b);
    for line in text.lines() {
        let (h, n) = need!(line.split_once("  ") => "Malformed SHA256SUMS entry");
        let hex = h.len() == 64 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        chk!(hex && !n.is_empty() && n.bytes().all(ch) && names.insert(n) => "Invalid or duplicate SHA256SUMS entry");
        sel = (n == asset).then(|| h.to_owned()).or(sel);
    }
    Ok(need!(sel => "SHA256SUMS does not contain {asset}"))
}
fn open_reg(p: &Path, limit: u64) -> Res<fs::File> {
    let m = fs::symlink_metadata(p).map_err(|e| format!("Cannot inspect {}: {e}", p.display()))?;
    let ft = m.file_type();
    chk!(ft.is_file() && !ft.is_symlink() && m.len() > 0 && m.len() <= limit => "Expected a bounded nonempty regular file: {}", p.display());
    fs::File::open(p).map_err(es)
}
fn read_sums(p: &Path) -> Res<Vec<u8>> {
    let (mut out, mut f) = (Vec::new(), open_reg(p, MAX_SUMS)?.take(MAX_SUMS + 1));
    f.read_to_end(&mut out).map_err(es)?;
    chk!(out.len() as u64 <= MAX_SUMS => "SHA256SUMS exceeds its size limit");
    Ok(out)
}
fn verify_bytes(p: &Path, expected: &str) -> Res {
    let (mut f, mut h, mut tot, mut buf) =
        (open_reg(p, MAX_BINARY)?, Sha256::new(), 0u64, [0; 65536]);
    while let n @ 1.. = f.read(&mut buf).map_err(es)? {
        tot += n as u64;
        chk!(tot <= MAX_BINARY => "Server download exceeds its size limit");
        h.update(&buf[..n]);
    }
    chk!(format!("{:x}", h.finalize()) == expected => "Server SHA-256 mismatch; refusing to execute downloaded bytes");
    Ok(())
}
fn dir(p: &Path, create: bool) -> Res {
    let d = p.display();
    match fs::symlink_metadata(p) {
        Ok(m) if m.file_type().is_dir() && !m.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(format!("Cache path must be a real directory: {d}")),
        Err(e) if create && e.kind() == ErrorKind::NotFound => match fs::create_dir(p) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => dir(p, false),
            r => r.map_err(es),
        },
        Err(e) => Err(format!("Cannot inspect cache directory {d}: {e}")),
    }
}
fn verify<H: Host>(h: &mut H, d: &Path, t: Target, v: &str) -> Res<PathBuf> {
    dir(d, false)?;
    let hash = checksum(&read_sums(&d.join("SHA256SUMS"))?, &t.asset(v))?;
    let bin = d.join(t.executable);
    verify_bytes(&bin, &hash)?;
    h.executable(&bin)?;
    h.identity(&bin, v)?;
    Ok(bin)
}
fn cached<H: Host>(h: &mut H, cache: &Path, slot: &str, t: Target, v: &str) -> Res<PathBuf> {
    let (mut cands, mut gens, pfx) = (vec![cache.join(slot)], Vec::new(), format!("{slot}.gen-"));
    let gid = |n: &str| -> Option<(u128, u32)> {
        let (ts, sq) = n.strip_prefix(&pfx)?.split_once('-')?;
        (dig(ts) && dig(sq)).then(|| Some((ts.parse().ok()?, sq.parse().ok()?)))?
    };
    for e in fs::read_dir(cache).map_err(|e| format!("Cannot list server cache: {e}"))? {
        let e = e.map_err(|e| format!("Cannot inspect server cache entry: {e}"))?;
        if let Some(id) = e.file_name().to_str().and_then(gid) {
            gens.push((id, e.path()));
        }
    }
    gens.sort_by(|a, b| b.cmp(a));
    cands.extend(gens.into_iter().map(|(_, p)| p));
    let mut err = String::new();
    for p in cands {
        match verify(h, &p, t, v) {
            Ok(b) => return Ok(b),
            Err(e) => err = e,
        }
    }
    Err(err)
}

/// `root` must be the extension's work directory, never a workspace directory.
pub fn install<H: Host>(h: &mut H, root: &Path, t: Target, v: &str) -> Res<PathBuf> {
    chk!(valid_ver(v) => "Invalid pinned server version");
    let (cache, slot) = (root.join("servers"), format!("v{v}-{}", t.platform));
    dir(&cache, true)?;
    if fs::symlink_metadata(cache.join(&slot)).is_ok() {
        dir(&cache.join(&slot), false)?;
    }
    let prev = match cached(h, &cache, &slot, t, v) {
        Ok(b) => return Ok(b),
        Err(e) => e,
    };
    let ts = UNIX_EPOCH.elapsed().map_err(es)?.as_nanos();
    let (st_p, seq) = need!((0..16_u32).find_map(|seq| {
        let p = cache.join(format!(".stage-{ts}-{seq}"));
        match fs::create_dir(&p) {
            Ok(()) => Some(Ok((p, seq))),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => None,
            Err(e) => Some(Err(format!("Cannot create download staging directory: {e}"))),
        }
    }) => "Cannot reserve an isolated download staging directory")?;
    let mut owned = true;
    let res = (|| -> Res<PathBuf> {
        let base = format!("https://github.com/{REPO}/releases/download/v{v}");
        let (sums, bin, asset) = (st_p.join("SHA256SUMS"), st_p.join(t.executable), t.asset(v));
        let dl = |h: &mut H, u: String, p: &Path, k: &str| {
            h.download(&u, p)
                .map_err(|e| format!("Cannot download {k} from {u}: {e}"))?;
            dir(&st_p, false)
        };
        dl(h, format!("{base}/SHA256SUMS"), &sums, "checksum manifest")?;
        let hash = checksum(&read_sums(&sums)?, &asset)?;
        dl(h, format!("{base}/{asset}"), &bin, "native server")?;
        verify_bytes(&bin, &hash)?;
        h.executable(&bin)?;
        h.identity(&bin, v)?;
        if let Ok(w) = cached(h, &cache, &slot, t, v) {
            return Ok(w);
        }
        for k in 0..16 {
            let dst = cache.join(format!("{slot}.gen-{ts}-{}", seq + k));
            match fs::symlink_metadata(&dst) {
                Ok(_) => match verify(h, &dst, t, v) {
                    Ok(w) => return Ok(w),
                    Err(_) => continue,
                },
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => return Err(format!("Cannot inspect generation destination: {e}")),
            }
            let err = match h.publish_directory(&st_p, &dst) {
                Ok(()) => {
                    owned = false;
                    return Ok(dst.join(t.executable));
                }
                Err(e) => e,
            };
            if let Ok(w) = verify(h, &dst, t, v).or_else(|_| cached(h, &cache, &slot, t, v)) {
                return Ok(w);
            }
            match fs::symlink_metadata(&dst) {
                Ok(_) => continue,
                Err(i) if i.kind() == ErrorKind::NotFound => return Err(format!("Cannot publish verified server generation: {err}")),
                Err(i) => return Err(format!("Cannot publish verified server generation: {err}; cannot inspect destination: {i}")),
            }
        }
        Err("Cannot find an unused server generation destination; retry installation".into())
    })();
    let clean = owned.then(|| fs::remove_dir_all(&st_p).err()).flatten();
    let clean = clean.filter(|e| e.kind() != ErrorKind::NotFound);
    if let Err(err) = res {
        let tail = clean.map_or(String::new(), |e| format!(" Staging cleanup failed: {e}"));
        return Err(format!("Cannot install Argo CD server v{v} for {}: {err}. Cached server was unavailable: {prev}. Retry with network access after a release is published, or configure settings.serverPath.{tail}", t.platform));
    }
    if let Some(err) = clean {
        eprintln!("Argo CD: verified install ready; redundant download cleanup deferred: {err}");
    }
    res
}
