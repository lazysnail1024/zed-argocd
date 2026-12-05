use crate::package;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

fn has_cjk(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c as u32,
            0x3000..=0x303F | 0x4E00..=0x9FFF | 0xFF00..=0xFFEF
        )
    })
}

fn git_files(root: &Path, args: &[&str]) -> package::Res<Vec<String>> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .arg("ls-files")
        .args(args)
        .output()
        .map_err(package::io_err)?;
    chk!(out.status.success() => "git ls-files failed");
    let text = String::from_utf8(out.stdout).map_err(package::io_err)?;
    Ok(text
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| l.replace('\\', "/"))
        .collect())
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn check_markdown_links(root: &Path, rel: &str, text: &str, errs: &mut Vec<String>) {
    let clean_root = normalize_path(root);
    let base_dir = root.join(rel).parent().unwrap_or(root).to_path_buf();
    let mut in_fence = false;
    for (idx, line) in text.lines().enumerate() {
        let trim = line.trim();
        if trim.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let bytes = line.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b']' && i + 1 < bytes.len() && bytes[i + 1] == b'(' {
                if let Some(end) = line[i + 2..].find(')') {
                    let raw = line[i + 2..i + 2 + end].trim();
                    let target = raw.split_whitespace().next().unwrap_or("");
                    if !target.is_empty()
                        && !target.starts_with('#')
                        && !target.contains("://")
                        && !target.starts_with("mailto:")
                    {
                        let path_part = target.split('#').next().unwrap_or("");
                        if !path_part.is_empty() {
                            let resolved = normalize_path(&base_dir.join(path_part));
                            if !resolved.starts_with(&clean_root) {
                                errs.push(format!(
                                    "{}:{}: link escapes repository root: {target}",
                                    rel,
                                    idx + 1
                                ));
                            } else if !resolved.exists() {
                                errs.push(format!(
                                    "{}:{}: broken relative link: {target}",
                                    rel,
                                    idx + 1
                                ));
                            }
                        }
                    }
                    i += 2 + end + 1;
                    continue;
                }
            }
            i += 1;
        }
    }
}

pub fn run(root: &Path) -> package::Res {
    let mut errs = Vec::new();
    let _ = package::identity(root, None)?;

    let native_ver = package::read_str(&root.join("native-server-version"))?;
    let trimmed = native_ver.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        errs.push("native-server-version must be a single non-empty version token".into());
    }

    let tracked = git_files(root, &[])?;
    let active = git_files(root, &["--cached", "--others", "--exclude-standard"])?;

    for rel in &tracked {
        let base = Path::new(rel)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if matches!(
            base,
            "AGENTS.md"
                | "CLAUDE.md"
                | "GEMINI.md"
                | "DESIGN.md"
                | "FAILURE_MODES.md"
                | ".cursorrules"
                | ".windsurfrules"
        ) || base.ends_with("_SCENARIOS.md")
            || base.ends_with(".py")
            || base.ends_with(".go")
            || base == "go.mod"
        {
            errs.push(format!("forbidden tracked file: {rel}"));
        }
        for pfx in ["artifacts/", "vendor/", "dist/", "build/"] {
            if rel.starts_with(pfx) {
                errs.push(format!("forbidden tracked directory {pfx}: {rel}"));
            }
        }
    }

    for rel in &active {
        let full = root.join(rel);
        let Ok(meta) = std::fs::symlink_metadata(&full) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        let Ok(bytes) = std::fs::read(&full) else {
            continue;
        };
        if rel.ends_with(".rs") && !bytes.is_ascii() {
            errs.push(format!(
                "{rel} contains non-ASCII bytes (escape Unicode literals)"
            ));
        }
        let base = Path::new(rel)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("");
        if !base.starts_with("LICENSE") {
            if let Ok(text) = std::str::from_utf8(&bytes) {
                if has_cjk(text) {
                    errs.push(format!(
                        "{rel} contains CJK characters in committed content"
                    ));
                }
                if rel.ends_with(".md") {
                    check_markdown_links(root, rel, text, &mut errs);
                }
            }
        }
    }

    if !errs.is_empty() {
        errs.sort();
        return Err(format!(
            "lint-repo failed ({} issues):\n  {}",
            errs.len(),
            errs.join("\n  ")
        ));
    }
    println!("lint-repo ok ({} active files checked)", active.len());
    Ok(())
}
