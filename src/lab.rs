// Local experiments on the displayed text, never fetch or rewrite the Redis value.
use serde_json::Value;
use std::collections::BTreeSet;

pub fn snapshot(text: &str, old: Option<&str>) -> String {
    if text.len() > 65536 {
        return "Preview > 64 KiB".into();
    }
    let mut summary = format!("UTF-8 {} B", text.len());
    if let Ok(bytes) = snap::raw::Encoder::new().compress_vec(text.as_bytes()) {
        summary += &format!("   ·   Snappy {} B", bytes.len());
    }
    if let Ok(json) = serde_json::from_str::<Value>(text) {
        if let Ok(buf) = serde_json::to_vec(&json) {
            summary += &format!("   ·   JSON {} B", buf.len());
        }
        if let Ok(buf) = rmp_serde::to_vec_named(&json) {
            summary += &format!("   ·   MessagePack {} B", buf.len());
        }
        if let Some(before) = old.filter(|v| v.len() <= 65536)
            && let Ok(Value::Object(prev)) = serde_json::from_str::<Value>(before)
            && let Value::Object(next) = json
        {
            let diff = prev
                .keys()
                .chain(next.keys())
                .filter(|k| prev.get(*k) != next.get(*k))
                .collect::<BTreeSet<_>>();
            let shown = diff
                .iter()
                .take(5)
                .map(|k| k.chars().filter(|c| !c.is_control()).take(24).collect::<String>())
                .collect::<Vec<_>>()
                .join(", ");
            if !diff.is_empty() {
                summary += &format!("  ·  Δ {} [{}]", diff.len(), shown);
            }
        }
    }
    summary
}
pub fn plan(n: u64, complete: bool, bytes: Option<u64>, ttl: Option<(u64, u64)>, zh: bool) -> String {
    let mut note = if !complete || n >= 10000 || bytes.is_some_and(|b| b >= 100 * 1024 * 1024) {
        if zh {
            "高影响或未扫完，建议拆分前缀"
        } else {
            "High or partial impact, narrow the prefix"
        }
    } else if zh {
        "仅预览，执行时匹配项可能变化"
    } else {
        "Preview only, matches can change"
    }
    .to_string();
    if let Some((lo, hi)) = ttl {
        let mean = n as f64 / ((hi - lo) as f64 + 1.);
        let msg = if zh {
            "按均匀分布预计到期"
        } else {
            "Uniform expiry estimate"
        };
        note += &format!(" · {msg} {mean:.2} keys/s ({lo}–{hi}s)");
    }
    note
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn field_delta() {
        let s = snapshot(r#"{"x":"SECRET","y":2}"#, Some(r#"{"x":"abc","z":2}"#));
        assert!(s.contains("Δ 3 [x, y, z]") && !s.contains("SECRET") && s.contains("MessagePack"));
        assert!(snapshot(&"z".repeat(65537), None).contains("64 KiB"));
    }
    #[test]
    fn impact() {
        assert!(plan(500, false, None, Some((100, 104)), true).contains("100.00 keys/s"));
        assert!(plan(1, true, Some(104857600), None, false).contains("High"));
    }
}
