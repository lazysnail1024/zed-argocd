use crate::package::*;
use serde_json::{json, Map, Value};
use std::process::{Command, Stdio};
use std::{io::Write, path::Path};

pub fn run(binary: &Path, output: &Path) -> Res {
    let out = std::env::current_dir().unwrap().join(output);
    mkdir(&out)?;
    let good = json!({"product": "argo-cd", "serverVersion": "0.1.0-dev", "adapterContractVersion": 1, "analysisReady": true, "configSchemaVersions": [1], "reportSchemaVersions": [1], "toolkitVersion": "development-snapshot", "catalogHash": "a".repeat(64), "sourceCommit": Value::Null, "dirty": true, "buildMode": "development"});
    let (mut rows, mut hashes) = (Vec::new(), Map::new());
    let set = |k: &str, v: Option<Value>| {
        let mut c = good.clone();
        match v {
            Some(x) => c[k] = x,
            None => _ = c.as_object_mut().unwrap().remove(k),
        }
        c.to_string()
    };
    macro_rules! acase {
        ($n:expr => $raw:expr => $exp:expr) => {{
            let raw: String = $raw;
            write_bytes(&out.join(format!("{}.input", $n)), &raw)?;
            hashes.insert(format!("{}.input", $n), json!(sha256_hex(raw.as_bytes())));
            let mut c = Command::new(binary);
            c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
            let mut ch = c.spawn().map_err(|e| format!("Failed starting {}: {e}", binary.display()))?;
            ch.stdin.as_mut().unwrap().write_all(raw.as_bytes()).map_err(io_err)?;
            let res = ch.wait_with_output().map_err(io_err)?;
            write_bytes(&out.join(format!("{}.stdout", $n)), &res.stdout)?;
            write_bytes(&out.join(format!("{}.stderr", $n)), &res.stderr)?;
            let code = res.status.code().unwrap_or(-1);
            rows.push(json!({"id": $n, "expectedExit": $exp, "exit": code, "passed": code == $exp}));
        }};
    }
    acase!("ready" => good.to_string() => 0);
    acase!("wrong-product" => set("product", Some(json!("argo-workflows"))) => 2);
    acase!("not-ready" => set("analysisReady", Some(json!(false))) => 2);
    acase!("wrong-contract" => set("adapterContractVersion", Some(json!(2))) => 2);
    acase!("missing-product" => set("product", None) => 2);
    acase!("invalid-json" => "{".into() => 2);
    acase!("empty-catalog" => set("catalogHash", Some(Value::Null)) => 2);
    let man = json!({"binarySHA256": sha256_hex(&read_bytes(binary)?), "inputs": hashes});
    write_json(&out.join("manifest.json"), &man)?;
    let arr = Value::Array(rows);
    write_json(&out.join("results.json"), &arr)?;
    println!("{arr}");
    chk!(ja(&arr).iter().all(|r| r["passed"] == json!(true)) => "Adapter identity probe checks failed");
    Ok(())
}
