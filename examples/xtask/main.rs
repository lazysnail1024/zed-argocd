mod package;
mod test_adapter;
mod test_install;
mod test_package;
mod test_snippets;
mod toml_min;
mod zip_store;

use std::path::PathBuf;
use std::process::ExitCode;

fn root_dir() -> PathBuf {
    std::env::current_dir().expect("cannot determine current working directory")
}

fn flag_value(args: &[String], flag: &str) -> Result<Option<String>, String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            let val = args
                .get(i + 1)
                .ok_or_else(|| format!("{flag} requires a value"))?;
            return Ok(Some(val.clone()));
        }
        i += 1;
    }
    Ok(None)
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!(
            "Usage: cargo xtask <version|package|test-package|test-adapter|test-snippets|test-install> [options]"
        );
        return ExitCode::from(2);
    }
    let root = root_dir();
    let rest = &args[1..];
    let (res, err_code) = match args[0].as_str() {
        "version" => {
            let tag = match flag_value(rest, "--tag") {
                Ok(v) => v,
                Err(e) => {
                    eprintln!("{e}");
                    return ExitCode::from(2);
                }
            };
            let r = package::identity(&root, tag.as_deref()).map(|id| {
                println!("version={}", id.version);
            });
            (r, 2)
        }
        "package" => {
            let r = (|| -> Result<(), String> {
                let wasm =
                    PathBuf::from(flag_value(rest, "--wasm")?.ok_or("Packaging needs --wasm")?);
                let output =
                    PathBuf::from(flag_value(rest, "--output")?.ok_or("Packaging needs --output")?);
                let commit = flag_value(rest, "--source-commit")?
                    .ok_or("Packaging needs --source-commit")?;
                let tag = flag_value(rest, "--tag")?;
                let record =
                    package::package_adapter(&root, &wasm, &output, &commit, tag.as_deref())?;
                println!("{}", serde_json::to_string(&record).unwrap());
                Ok(())
            })();
            (r, 2)
        }
        "test-package" => {
            let r = (|| -> Result<(), String> {
                let wasm =
                    PathBuf::from(flag_value(rest, "--wasm")?.ok_or("test-package needs --wasm")?);
                let output = PathBuf::from(
                    flag_value(rest, "--output")?.ok_or("test-package needs --output")?,
                );
                test_package::run(&root, &wasm, &output)
            })();
            (r, 1)
        }
        "test-adapter" => {
            let r = (|| -> Result<(), String> {
                let binary = PathBuf::from(
                    flag_value(rest, "--binary")?.ok_or("test-adapter needs --binary")?,
                );
                let output = PathBuf::from(
                    flag_value(rest, "--output")?.ok_or("test-adapter needs --output")?,
                );
                test_adapter::run(&binary, &output)
            })();
            (r, 1)
        }
        "test-snippets" => {
            let r = (|| -> Result<(), String> {
                let binary = flag_value(rest, "--binary")?.map(PathBuf::from);
                let download_pinned = has_flag(rest, "--download-pinned");
                let output = PathBuf::from(
                    flag_value(rest, "--output")?.ok_or("test-snippets needs --output")?,
                );
                test_snippets::run(&root, binary.as_deref(), download_pinned, &output)
            })();
            (r, 1)
        }
        "test-install" => {
            let r = (|| -> Result<(), String> {
                let commit = flag_value(rest, "--source-commit")?
                    .ok_or("test-install needs --source-commit")?;
                let assets = flag_value(rest, "--assets-dir")?.map(PathBuf::from);
                let report = flag_value(rest, "--report")?.map(PathBuf::from);
                test_install::run(&root, &commit, assets.as_deref(), report.as_deref())
            })();
            (r, 1)
        }
        other => (Err(format!("Unknown xtask subcommand: {other}")), 2),
    };

    match res {
        Ok(()) => ExitCode::SUCCESS,
        Err(msg) => {
            eprintln!("{msg}");
            ExitCode::from(err_code)
        }
    }
}
