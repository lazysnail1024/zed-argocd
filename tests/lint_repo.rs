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

fn first_toml_field(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix(key) {
            let rest = rest.trim_start();
            if let Some(rest) = rest.strip_prefix('=') {
                let val = rest.trim().trim_matches('"');
                if !val.is_empty() {
                    return Some(val.to_string());
                }
            }
        }
    }
    None
}

fn git_files(root: &Path, args: &[&str]) -> Vec<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .arg("ls-files")
        .args(args)
        .output()
        .expect("git ls-files");
    assert!(out.status.success(), "git ls-files failed");
    String::from_utf8(out.stdout)
        .expect("utf8")
        .lines()
        .filter(|l| !l.is_empty())
        .map(|l| l.replace('\\', "/"))
        .collect()
}

fn check_markdown_links(root: &Path, rel: &str, text: &str, errs: &mut Vec<String>) {
    let clean_root = normalize_path(root);
    let base_dir = root.join(rel).parent().unwrap_or(root).to_path_buf();
    let mut in_fence = false;
    for (idx, line) in text.lines().enumerate() {
        if line.trim().starts_with("```") {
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

#[test]
fn repo_hygiene_and_links_stay_clean() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    if !root.join(".git").exists() {
        return;
    }
    let mut errs = Vec::new();

    let cargo_txt = std::fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let ext_txt = std::fs::read_to_string(root.join("extension.toml")).unwrap();
    let cargo_ver = first_toml_field(&cargo_txt, "version");
    let ext_ver = first_toml_field(&ext_txt, "version");
    if cargo_ver.is_none() || cargo_ver != ext_ver {
        errs.push(format!(
            "Cargo.toml version ({cargo_ver:?}) != extension.toml version ({ext_ver:?})"
        ));
    }
    if root.join("extension.json").exists() {
        errs.push("extension.json is superseded by extension.toml".into());
    }
    if let Ok(attrs) = std::fs::read_to_string(root.join(".gitattributes")) {
        if attrs.contains("filter=lfs") {
            errs.push(".gitattributes must not enable Git LFS".into());
        }
    }
    match std::fs::read_to_string(root.join("LICENSE")) {
        Ok(text) => {
            let norm = text
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_ascii_lowercase();
            let required = [
                "copyright",
                "permission is hereby granted, free of charge, to any person obtaining a copy",
                "the above copyright notice and this permission notice shall be included in all",
                "the software is provided \"as is\", without warranty of any kind, express or",
            ];
            if !required.iter().all(|p| norm.contains(p)) {
                errs.push("LICENSE must match an accepted Zed Extension Registry license".into());
            }
        }
        Err(_) => errs.push("Missing root LICENSE file for Zed Extension Registry".into()),
    }
    let ext_id = first_toml_field(&ext_txt, "id").unwrap_or_default();
    if ext_id.is_empty()
        || !ext_id
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        || ext_id.starts_with("zed-")
        || ext_id.ends_with("-zed")
        || ext_id.contains("extension")
    {
        errs.push(format!("Invalid Zed Extension Registry id: {ext_id}"));
    }
    let ext_name = first_toml_field(&ext_txt, "name").unwrap_or_default();
    if ext_name.is_empty()
        || ext_name.starts_with("Zed ")
        || ext_name.ends_with(" Zed")
        || ext_name.to_ascii_lowercase().contains("extension")
    {
        errs.push(format!("Invalid Zed Extension Registry name: {ext_name}"));
    }
    let native_ver = std::fs::read_to_string(root.join("native-server-version")).unwrap();
    let trimmed = native_ver.trim();
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        errs.push("native-server-version must be a single non-empty token".into());
    }

    for rel in git_files(&root, &[]) {
        let base = Path::new(&rel)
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

    for rel in git_files(&root, &["--cached", "--others", "--exclude-standard"]) {
        let full = root.join(&rel);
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
        let base = Path::new(&rel)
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
                    check_markdown_links(&root, &rel, text, &mut errs);
                }
            }
        }
    }

    errs.sort();
    assert!(
        errs.is_empty(),
        "repo lint failed ({} issues):\n  {}",
        errs.len(),
        errs.join("\n  ")
    );
}
