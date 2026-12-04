use serde_json::{Map, Value};

/// Minimal TOML parser covering manifests used in this repository
/// (`Cargo.toml`, `extension.toml`, `rust-toolchain.toml`).
pub fn parse(input: &str) -> Result<Value, String> {
    let mut root = Map::new();
    let mut current_path: Vec<PathStep> = Vec::new();
    let lines: Vec<&str> = input.lines().collect();
    let mut idx = 0;

    while idx < lines.len() {
        let stripped = strip_comment(lines[idx]).trim();
        idx += 1;
        if stripped.is_empty() {
            continue;
        }
        if stripped.starts_with("[[") && stripped.ends_with("]]") {
            let inner = stripped[2..stripped.len() - 2].trim();
            let keys = parse_key_path(inner)?;
            let parent = ensure_table_path(&mut root, &keys[..keys.len() - 1])?;
            let last = keys.last().unwrap();
            let arr = parent
                .entry(last.clone())
                .or_insert_with(|| Value::Array(Vec::new()));
            let list = arr
                .as_array_mut()
                .ok_or_else(|| format!("TOML array table conflict on {last}"))?;
            let elem_idx = list.len();
            list.push(Value::Object(Map::new()));
            current_path = keys[..keys.len() - 1]
                .iter()
                .map(|k| PathStep::Key(k.clone()))
                .collect();
            current_path.push(PathStep::ArrayElem(last.clone(), elem_idx));
            continue;
        }
        if stripped.starts_with('[') && stripped.ends_with(']') {
            let inner = stripped[1..stripped.len() - 1].trim();
            let keys = parse_key_path(inner)?;
            ensure_table_path(&mut root, &keys)?;
            current_path = keys.into_iter().map(PathStep::Key).collect();
            continue;
        }

        let eq = find_unquoted_char(stripped, '=')
            .ok_or_else(|| format!("Invalid TOML assignment: {stripped}"))?;
        let key_part = stripped[..eq].trim();
        let mut val_part = stripped[eq + 1..].trim().to_string();
        while needs_more_lines(&val_part) {
            if idx >= lines.len() {
                return Err(format!("Unterminated TOML value for {key_part}"));
            }
            val_part.push('\n');
            val_part.push_str(strip_comment(lines[idx]).trim());
            idx += 1;
        }

        let keys = parse_key_path(key_part)?;
        let value = parse_value(val_part.trim())?;
        let target = resolve_current_mut(&mut root, &current_path)?;
        insert_dotted(target, &keys, value)?;
    }

    Ok(Value::Object(root))
}

#[derive(Clone)]
enum PathStep {
    Key(String),
    ArrayElem(String, usize),
}

fn strip_comment(line: &str) -> &str {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    for (i, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return &line[..i],
                _ => {}
            }
        }
    }
    line
}

fn find_unquoted_char(s: &str, needle: char) -> Option<usize> {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    let mut depth = 0usize;
    for (i, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '[' | '{' => depth += 1,
                ']' | '}' => depth = depth.saturating_sub(1),
                c if c == needle && depth == 0 => return Some(i),
                _ => {}
            }
        }
    }
    None
}

fn needs_more_lines(s: &str) -> bool {
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    let mut brackets = 0i32;
    let mut braces = 0i32;
    for ch in s.chars() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '[' => brackets += 1,
                ']' => brackets -= 1,
                '{' => braces += 1,
                '}' => braces -= 1,
                _ => {}
            }
        }
    }
    brackets > 0 || braces > 0
}

fn parse_key_path(raw: &str) -> Result<Vec<String>, String> {
    let mut keys = Vec::new();
    let mut rest = raw.trim();
    if rest.is_empty() {
        return Err("Empty TOML key".into());
    }
    while !rest.is_empty() {
        if let Some(dot) = find_unquoted_char(rest, '.') {
            keys.push(parse_single_key(rest[..dot].trim())?);
            rest = rest[dot + 1..].trim();
        } else {
            keys.push(parse_single_key(rest)?);
            break;
        }
    }
    Ok(keys)
}

fn parse_single_key(raw: &str) -> Result<String, String> {
    if raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2 {
        parse_basic_string(raw)
    } else if raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2 {
        Ok(raw[1..raw.len() - 1].to_string())
    } else if !raw.is_empty()
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        Ok(raw.to_string())
    } else {
        Err(format!("Invalid TOML key: {raw}"))
    }
}

fn parse_basic_string(raw: &str) -> Result<String, String> {
    let inner = &raw[1..raw.len() - 1];
    let mut out = String::new();
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some(other) => return Err(format!("Unsupported escape \\{other}")),
                None => return Err("Trailing backslash in TOML string".into()),
            }
        } else {
            out.push(ch);
        }
    }
    Ok(out)
}

fn split_top_level_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut in_double = false;
    let mut in_single = false;
    let mut escaped = false;
    let mut depth = 0usize;
    for (i, ch) in s.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if in_double {
            if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '[' | '{' => depth += 1,
                ']' | '}' => depth = depth.saturating_sub(1),
                ',' if depth == 0 => {
                    parts.push(s[start..i].trim());
                    start = i + 1;
                }
                _ => {}
            }
        }
    }
    let tail = s[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn parse_value(raw: &str) -> Result<Value, String> {
    if raw.starts_with('"') && raw.ends_with('"') && raw.len() >= 2 {
        return Ok(Value::String(parse_basic_string(raw)?));
    }
    if raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2 {
        return Ok(Value::String(raw[1..raw.len() - 1].to_string()));
    }
    if raw == "true" {
        return Ok(Value::Bool(true));
    }
    if raw == "false" {
        return Ok(Value::Bool(false));
    }
    if raw.starts_with('[') && raw.ends_with(']') {
        let inner = raw[1..raw.len() - 1].trim();
        let mut items = Vec::new();
        if !inner.is_empty() {
            for part in split_top_level_commas(inner) {
                if !part.is_empty() {
                    items.push(parse_value(part)?);
                }
            }
        }
        return Ok(Value::Array(items));
    }
    if raw.starts_with('{') && raw.ends_with('}') {
        let inner = raw[1..raw.len() - 1].trim();
        let mut map = Map::new();
        if !inner.is_empty() {
            for part in split_top_level_commas(inner) {
                let eq = find_unquoted_char(part, '=')
                    .ok_or_else(|| format!("Invalid inline table entry: {part}"))?;
                let keys = parse_key_path(part[..eq].trim())?;
                let val = parse_value(part[eq + 1..].trim())?;
                insert_dotted(&mut map, &keys, val)?;
            }
        }
        return Ok(Value::Object(map));
    }
    if let Ok(n) = raw.replace('_', "").parse::<i64>() {
        return Ok(Value::Number(n.into()));
    }
    Err(format!("Unsupported TOML value: {raw}"))
}

fn ensure_table_path<'a>(
    root: &'a mut Map<String, Value>,
    keys: &[String],
) -> Result<&'a mut Map<String, Value>, String> {
    let mut cur = root;
    for key in keys {
        let entry = cur
            .entry(key.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        cur = entry
            .as_object_mut()
            .ok_or_else(|| format!("TOML table conflict on {key}"))?;
    }
    Ok(cur)
}

fn resolve_current_mut<'a>(
    root: &'a mut Map<String, Value>,
    steps: &[PathStep],
) -> Result<&'a mut Map<String, Value>, String> {
    let mut cur = root;
    for step in steps {
        match step {
            PathStep::Key(k) => {
                cur = cur
                    .get_mut(k)
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| format!("Missing TOML table {k}"))?;
            }
            PathStep::ArrayElem(k, idx) => {
                cur = cur
                    .get_mut(k)
                    .and_then(Value::as_array_mut)
                    .and_then(|arr| arr.get_mut(*idx))
                    .and_then(Value::as_object_mut)
                    .ok_or_else(|| format!("Missing TOML array table {k}[{idx}]"))?;
            }
        }
    }
    Ok(cur)
}

fn insert_dotted(
    table: &mut Map<String, Value>,
    keys: &[String],
    value: Value,
) -> Result<(), String> {
    let mut cur = table;
    for key in &keys[..keys.len() - 1] {
        let entry = cur
            .entry(key.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        cur = entry
            .as_object_mut()
            .ok_or_else(|| format!("TOML dotted key conflict on {key}"))?;
    }
    let last = keys.last().unwrap();
    if cur.contains_key(last) {
        return Err(format!("Duplicate TOML key: {last}"));
    }
    cur.insert(last.clone(), value);
    Ok(())
}
