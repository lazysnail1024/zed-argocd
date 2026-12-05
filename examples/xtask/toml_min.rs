use crate::package::Res;
use serde_json::{json, Map, Value};

fn split(s: &str, sep: u8, top: bool) -> Vec<&str> {
    let (b, mut out, mut st, mut d, mut q, mut i) = (s.as_bytes(), Vec::new(), 0, 0usize, 0u8, 0);
    while i < b.len() {
        match b[i] {
            b'\\' if q == b'"' => i += 1,
            c if c == q => q = 0,
            b'"' | b'\'' if q == 0 => q = b[i],
            b'[' | b'{' if q == 0 => d += 1,
            b']' | b'}' if q == 0 => d = d.saturating_sub(1),
            c if c == sep && q == 0 && (!top || d == 0) => {
                out.push(&s[st..i]);
                st = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    out.push(&s[st..]);
    out
}
fn keys(s: &str) -> Res<Vec<String>> {
    let mut out = Vec::new();
    for raw in split(s.trim(), b'.', true) {
        let p = raw.trim();
        let k = if p.starts_with('"') {
            need!(serde_json::from_str::<String>(p).ok() => "Invalid TOML key: {p}")
        } else if let Some(r) = p.strip_prefix('\'').and_then(|r| r.strip_suffix('\'')) {
            r.into()
        } else {
            chk!(!p.is_empty() && p.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b)) => "Invalid TOML key: {p}");
            p.into()
        };
        out.push(k);
    }
    Ok(out)
}
fn val(s: &str) -> Res<Value> {
    let s = s.trim();
    let wrap = |a, b| s.strip_prefix(a).and_then(|r| r.strip_suffix(b));
    let items = |r| {
        split(r, b',', true)
            .into_iter()
            .filter(|p| !p.trim().is_empty())
    };
    if let Some(r) = wrap('\'', '\'') {
        chk!(!r.contains('\'') => "Bad TOML string: {s}");
        Ok(Value::String(r.into()))
    } else if let Some(r) = wrap('[', ']') {
        Ok(Value::Array(items(r).map(val).collect::<Res<_>>()?))
    } else if let Some(r) = wrap('{', '}') {
        let mut m = Map::new();
        for p in items(r) {
            let kv = split(p, b'=', true);
            chk!(kv.len() == 2 => "Invalid inline table: {p}");
            put(&mut m, &keys(kv[0])?, val(kv[1])?)?;
        }
        Ok(Value::Object(m))
    } else if let Ok(v) = serde_json::from_str::<Value>(s) {
        chk!(!v.is_null() => "Bad TOML value: {s}");
        Ok(v)
    } else {
        let n = need!(s.replace('_', "").parse::<i64>().ok() => "Bad TOML value: {s}");
        Ok(Value::Number(n.into()))
    }
}
fn tbl<'a>(mut cur: &'a mut Map<String, Value>, ks: &[String]) -> Res<&'a mut Map<String, Value>> {
    for k in ks {
        cur = need!(cur.entry(k.clone()).or_insert_with(|| json!({})).as_object_mut() => "TOML table conflict on {k}");
    }
    Ok(cur)
}
fn put(t: &mut Map<String, Value>, ks: &[String], v: Value) -> Res {
    let (cur, last) = (tbl(t, &ks[..ks.len() - 1])?, ks.last().unwrap());
    chk!(cur.insert(last.clone(), v).is_none() => "Duplicate TOML key: {last}");
    Ok(())
}
/// Minimal TOML parser covering `Cargo.toml`, `extension.toml`, and `rust-toolchain.toml`.
pub fn parse(input: &str) -> Res<Value> {
    let (mut root, mut path, mut buf) = (Map::new(), Vec::new(), String::new());
    for raw in input.lines() {
        let clean = split(raw, b'#', false)[0].trim();
        buf.push_str(clean);
        if clean.is_empty() || split(&buf, b'[', false).len() > split(&buf, b']', false).len() {
            let _ = (!buf.is_empty()).then(|| buf.push(' '));
            continue;
        }
        let line = std::mem::take(&mut buf);
        if line.starts_with('[') {
            let arr = line.starts_with("[[");
            let (p, s) = if arr { ("[[", "]]") } else { ("[", "]") };
            let body = need!(line.strip_prefix(p).and_then(|x| x.strip_suffix(s)) => "Unterminated TOML header: {line}");
            let ks = keys(body)?;
            let (head, last) = (&ks[..ks.len() - 1], ks.last().unwrap());
            let par = tbl(&mut root, head)?;
            let idx = if arr {
                let list = need!(par.entry(last.clone()).or_insert_with(|| json!([])).as_array_mut() => "TOML array conflict on {last}");
                list.push(json!({}));
                Some(list.len() - 1)
            } else {
                tbl(par, std::slice::from_ref(last))?;
                None
            };
            path = head.iter().map(|k| (k.clone(), None)).collect();
            path.push((last.clone(), idx));
        } else {
            let kv = split(&line, b'=', true);
            chk!(kv.len() == 2 => "Invalid TOML assignment: {line}");
            let mut cur = &mut root;
            for (k, idx) in &path {
                let v = need!(cur.get_mut(k) => "Missing TOML table {k}");
                cur = need!(match idx { Some(i) => v.as_array_mut().and_then(|a| a.get_mut(*i)), None => Some(v) }.and_then(Value::as_object_mut) => "Missing TOML table {k}");
            }
            put(cur, &keys(kv[0])?, val(kv[1])?)?;
        }
    }
    chk!(buf.is_empty() => "Unterminated TOML container");
    Ok(Value::Object(root))
}
