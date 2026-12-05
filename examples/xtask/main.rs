macro_rules! chk {
    ($c:expr => $($t:tt)+) => { if !$c { return Err(format!($($t)+)); } };
}
macro_rules! need {
    ($e:expr => $($t:tt)+) => { match $e { Some(v) => v, None => return Err(format!($($t)+)) } };
}
mod lint_repo;
mod package;
mod test_adapter;
mod test_install;
mod test_package;
mod test_snippets;
mod toml_min;
mod zip_store;

use std::{path::PathBuf, process::ExitCode};

fn run(c: &str, rest: &[String]) -> package::Res {
    let root = std::env::current_dir().unwrap();
    let ctx = if c == "package" { "Packaging" } else { c };
    let flag = |k: &str| -> package::Res<Option<String>> {
        let Some(i) = rest.iter().position(|a| a == k) else {
            return Ok(None);
        };
        Ok(Some(
            need!(rest.get(i + 1) => "{k} requires a value").clone(),
        ))
    };
    let req = |k: &str| Ok::<_, String>(need!(flag(k)? => "{ctx} needs {k}"));
    let path = |k: &str| req(k).map(PathBuf::from);
    let opt = |k: &str| Ok::<_, String>(flag(k)?.map(PathBuf::from));
    match c {
        "version" => {
            let v = package::identity(&root, flag("--tag")?.as_deref())?.2;
            Ok(println!("version={v}"))
        }
        "package" => {
            let (w, o) = (path("--wasm")?, path("--output")?);
            let (s, t) = (req("--source-commit")?, flag("--tag")?);
            let rec = package::package(&root, &w, &o, &s, t.as_deref())?;
            Ok(println!("{rec}"))
        }
        "test-package" => test_package::run(&root, &path("--wasm")?, &path("--output")?),
        "test-adapter" => test_adapter::run(&path("--binary")?, &path("--output")?),
        "test-snippets" => {
            let (b, o) = (opt("--binary")?, path("--output")?);
            let dl = rest.iter().any(|x| x == "--download-pinned");
            test_snippets::run(&root, b.as_deref(), dl, &o)
        }
        "test-install" => {
            let s = req("--source-commit")?;
            let (a, r) = (opt("--assets-dir")?, opt("--report")?);
            test_install::run(&root, &s, a.as_deref(), r.as_deref())
        }
        "lint-repo" => lint_repo::run(&root),
        other => Err(format!("Unknown xtask subcommand: {other}")),
    }
}
fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some((cmd, rest)) = args.split_first() else {
        eprintln!("Usage: cargo xtask <version|package|lint-repo|test-package|test-adapter|test-snippets|test-install> [options]");
        return ExitCode::from(2);
    };
    let test = "test-package test-adapter test-snippets test-install"
        .split(' ')
        .any(|x| x == cmd);
    match run(cmd, rest) {
        Ok(()) => ExitCode::SUCCESS,
        Err(m) => {
            eprintln!("{m}");
            ExitCode::from(if test { 1 } else { 2 })
        }
    }
}
