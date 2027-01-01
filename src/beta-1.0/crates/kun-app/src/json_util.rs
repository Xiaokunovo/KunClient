//! JSON 取值小工具（`kun-app` 内部共用）。
//!
//! `str_field` / `first_nonempty` 原先在 `auth`、`billing_service`、`diag`、`update`
//! 四个模块里各抄一份（`update` 那份多一个 `trim`）。放在这里统一实现，
//! 各模块保留同名薄包装，调用点不用改。

use serde_json::Value;

/// 取字符串字段；缺失或不是字符串时返回空串。
pub fn str_field(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").to_string()
}

/// 取字符串字段并 `trim`（签名清单这类来源会带换行/空格）。
pub fn str_field_trimmed(v: &Value, key: &str) -> String {
    v.get(key).and_then(Value::as_str).unwrap_or("").trim().to_string()
}

/// `a` 为空则取 `b`，否则保留 `a`。
pub fn first_nonempty(a: String, b: String) -> String {
    if a.is_empty() { b } else { a }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn str_field_handles_missing_and_non_string() {
        let v = json!({ "a": "x ", "b": 1, "c": null });
        assert_eq!(str_field(&v, "a"), "x ");
        assert_eq!(str_field_trimmed(&v, "a"), "x");
        assert_eq!(str_field(&v, "b"), "");
        assert_eq!(str_field(&v, "c"), "");
        assert_eq!(str_field(&v, "missing"), "");
    }

    #[test]
    fn first_nonempty_prefers_left_when_present() {
        assert_eq!(first_nonempty("a".into(), "b".into()), "a");
        assert_eq!(first_nonempty(String::new(), "b".into()), "b");
    }
}
