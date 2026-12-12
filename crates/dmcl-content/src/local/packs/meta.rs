//! `pack.mcmeta` 里与展示相关的字段。

use serde_json::Value;

/// 读取资源包描述：文本组件摊平成纯文本，并去掉旧版格式码。
pub(crate) fn description(bytes: &[u8]) -> Option<String> {
    let root: Value = serde_json::from_slice(bytes).ok()?;
    let mut text = String::new();
    flatten(root.get("pack")?.get("description")?, &mut text);
    let text = strip_formatting(text.trim());
    (!text.is_empty()).then_some(text)
}

fn flatten(value: &Value, out: &mut String) {
    match value {
        Value::String(text) => out.push_str(text),
        Value::Array(items) => items.iter().for_each(|item| flatten(item, out)),
        Value::Object(map) => {
            if let Some(Value::String(text)) = map.get("text") {
                out.push_str(text);
            }
            if let Some(extra) = map.get("extra") {
                flatten(extra, out);
            }
        }
        _ => {}
    }
}

/// 去掉 `§` 加一个字符的旧版格式码。
fn strip_formatting(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        if ch == '§' {
            chars.next();
        } else {
            out.push(ch);
        }
    }
    out
}
