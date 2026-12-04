use crate::package::sha256_hex;
use serde_json::{json, Map, Value};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

pub fn run(binary: &Path, output: &Path) -> Result<(), String> {
    let out = if output.is_absolute() {
        output.to_path_buf()
    } else {
        std::env::current_dir().unwrap().join(output)
    };
    fs::create_dir_all(&out).map_err(|e| e.to_string())?;

    let good = json!({
        "product": "argo-cd",
        "serverVersion": "0.1.0-dev",
        "adapterContractVersion": 1,
        "analysisReady": true,
        "configSchemaVersions": [1],
        "reportSchemaVersions": [1],
        "toolkitVersion": "development-snapshot",
        "catalogHash": "a".repeat(64),
        "sourceCommit": Value::Null,
        "dirty": true,
        "buildMode": "development",
    });

    let mut wrong_product = good.clone();
    wrong_product["product"] = json!("argo-workflows");
    let mut not_ready = good.clone();
    not_ready["analysisReady"] = json!(false);
    let mut wrong_contract = good.clone();
    wrong_contract["adapterContractVersion"] = json!(2);
    let mut missing_product = good.clone();
    missing_product.as_object_mut().unwrap().remove("product");
    let mut empty_catalog = good.clone();
    empty_catalog["catalogHash"] = Value::Null;

    let cases: Vec<(&str, String, i32)> = vec![
        ("ready", good.to_string(), 0),
        ("wrong-product", wrong_product.to_string(), 2),
        ("not-ready", not_ready.to_string(), 2),
        ("wrong-contract", wrong_contract.to_string(), 2),
        ("missing-product", missing_product.to_string(), 2),
        ("invalid-json", "{".into(), 2),
        ("empty-catalog", empty_catalog.to_string(), 2),
    ];

    let mut rows = Vec::new();
    let mut input_hashes = Map::new();
    for (name, raw, expected) in cases {
        let input_path = out.join(format!("{name}.input"));
        fs::write(&input_path, &raw).map_err(|e| e.to_string())?;
        input_hashes.insert(
            format!("{name}.input"),
            Value::String(sha256_hex(raw.as_bytes())),
        );

        let mut child = Command::new(binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("Failed starting {}: {e}", binary.display()))?;
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(raw.as_bytes())
            .map_err(|e| e.to_string())?;
        let res = child.wait_with_output().map_err(|e| e.to_string())?;
        fs::write(out.join(format!("{name}.stdout")), &res.stdout).map_err(|e| e.to_string())?;
        fs::write(out.join(format!("{name}.stderr")), &res.stderr).map_err(|e| e.to_string())?;
        let code = res.status.code().unwrap_or(-1);
        rows.push(json!({
            "id": name,
            "expectedExit": expected,
            "exit": code,
            "passed": code == expected,
        }));
    }

    let bin_bytes = fs::read(binary).map_err(|e| e.to_string())?;
    let manifest = json!({
        "binarySHA256": sha256_hex(&bin_bytes),
        "inputs": Value::Object(input_hashes),
    });
    fs::write(
        out.join("manifest.json"),
        format!("{}\n", serde_json::to_string_pretty(&manifest).unwrap()),
    )
    .map_err(|e| e.to_string())?;
    fs::write(
        out.join("results.json"),
        format!("{}\n", serde_json::to_string_pretty(&rows).unwrap()),
    )
    .map_err(|e| e.to_string())?;
    println!("{}", serde_json::to_string(&rows).unwrap());

    if rows.iter().all(|r| r["passed"].as_bool() == Some(true)) {
        Ok(())
    } else {
        Err("Adapter identity probe checks failed".into())
    }
}
