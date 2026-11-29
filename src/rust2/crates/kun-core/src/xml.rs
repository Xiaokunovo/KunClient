//! 极简 XML 扫描器 —— 只做 Firehose 需要的那件事：抽出**起始标签及其属性**。
//!
//! 替代 C++ 的 `QXmlStreamReader` / 历史 Rust 栈的属性扫描。不做 schema 验证、不建 DOM。
//! 设计目标：
//!   · 容忍 `<?xml …?>`、注释 `<!-- … -->`、CDATA、`<!DOCTYPE …>`；
//!   · 属性值支持 `&amp; &lt; &gt; &quot; &apos;` 与 `&#NN;` / `&#xNN;` 数字实体；
//!   · 属性名按调用方需求大小写不敏感匹配（见 [`XmlStartElement::attr`]）；
//!   · 坏 XML（引号未闭合、标签未闭合）返回 `ErrorKind::Protocol`，不静默吞掉。
//!
//! Firehose 帧形态固定：`<?xml …?><data><log value="…" /></data>`，本实现按字节扫描，
//! 属性值中的 `<`/`>` 按 XML 规范不可能出现（必须转义），扫描不会越界。

use crate::{Error, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XmlStartElement {
    pub name: String,
    pub attributes: Vec<(String, String)>,
    pub self_closing: bool,
}

impl XmlStartElement {
    /// 属性查找：名字大小写不敏感（Firehose 各 programmer 对 `value`/`rawmode` 等大小写不统一）。
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

/// 扫描输入里的全部起始标签。文本内容被跳过。
pub fn scan_start_elements(input: &[u8]) -> Result<Vec<XmlStartElement>> {
    let mut elements = Vec::new();
    let mut i = 0usize;
    let n = input.len();
    while i < n {
        let Some(rel) = find_byte(&input[i..], b'<') else { break };
        i += rel;
        let rest = &input[i..];
        if rest.starts_with(b"<?") {
            i += find_seq(&input[i..], b"?>").map(|p| p + 2)
                .ok_or_else(|| Error::protocol("XML 处理指令未闭合（缺 `?>`）"))?;
            continue;
        }
        if rest.starts_with(b"<!--") {
            i += find_seq(&input[i..], b"-->").map(|p| p + 3)
                .ok_or_else(|| Error::protocol("XML 注释未闭合（缺 `-->`）"))?;
            continue;
        }
        if rest.starts_with(b"<![CDATA[") {
            i += find_seq(&input[i..], b"]]>").map(|p| p + 3)
                .ok_or_else(|| Error::protocol("CDATA 未闭合（缺 `]]>`）"))?;
            continue;
        }
        if rest.starts_with(b"<!") {
            i += find_byte(&input[i..], b'>').map(|p| p + 1)
                .ok_or_else(|| Error::protocol("XML 声明未闭合（缺 `>`）"))?;
            continue;
        }
        if rest.starts_with(b"</") {
            i += find_byte(&input[i..], b'>').map(|p| p + 1)
                .ok_or_else(|| Error::protocol("XML 结束标签未闭合（缺 `>`）"))?;
            continue;
        }
        let (element, next) = parse_start_tag(input, i)?;
        elements.push(element);
        i = next;
    }
    Ok(elements)
}

fn parse_start_tag(input: &[u8], start: usize) -> Result<(XmlStartElement, usize)> {
    let n = input.len();
    let mut j = start + 1; // 跳过 '<'
    let name_start = j;
    while j < n && !is_name_terminator(input[j]) {
        j += 1;
    }
    let name = std::str::from_utf8(&input[name_start..j])
        .map_err(|_| Error::protocol("XML 标签名不是合法 UTF-8"))?
        .trim()
        .to_string();
    if name.is_empty() {
        return Err(Error::protocol("XML 存在空标签名"));
    }

    let mut attributes = Vec::new();
    loop {
        j = skip_ws(input, j);
        if j >= n {
            return Err(Error::protocol(format!("XML 标签 <{name}> 未闭合")));
        }
        match input[j] {
            b'>' => return Ok((XmlStartElement { name, attributes, self_closing: false }, j + 1)),
            b'/' => {
                if input.get(j + 1) == Some(&b'>') {
                    return Ok((XmlStartElement { name, attributes, self_closing: true }, j + 2));
                }
                return Err(Error::protocol(format!("XML 标签 <{name}> 中出现意外的 '/'")));
            }
            _ => {}
        }
        let attr_start = j;
        while j < n && input[j] != b'=' && !is_ws(input[j]) && input[j] != b'>' && input[j] != b'/' {
            j += 1;
        }
        let attr_name = std::str::from_utf8(&input[attr_start..j])
            .map_err(|_| Error::protocol("XML 属性名不是合法 UTF-8"))?
            .trim()
            .to_string();
        j = skip_ws(input, j);
        if input.get(j) != Some(&b'=') {
            return Err(Error::protocol(format!(
                "XML 属性 {attr_name} 缺少 '='（标签 <{name}>）"
            )));
        }
        j += 1;
        j = skip_ws(input, j);
        let quote = match input.get(j) {
            Some(&q @ (b'"' | b'\'')) => q,
            _ => return Err(Error::protocol(format!("XML 属性 {attr_name} 的值没有引号"))),
        };
        j += 1;
        let value_start = j;
        while j < n && input[j] != quote {
            j += 1;
        }
        if j >= n {
            return Err(Error::protocol(format!("XML 属性 {attr_name} 的值未闭合")));
        }
        let raw_value = &input[value_start..j];
        let value = unescape_entities(raw_value)?;
        j += 1; // 跳过引号
        if !attr_name.is_empty() {
            attributes.push((attr_name, value));
        }
    }
}

fn unescape_entities(raw: &[u8]) -> Result<String> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| Error::protocol("XML 属性值不是合法 UTF-8"))?;
    if !text.contains('&') {
        return Ok(text.to_string());
    }
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        let after = &rest[pos + 1..];
        let end = after
            .find(';')
            .ok_or_else(|| Error::protocol("XML 实体缺少 ';'"))?;
        let entity = &after[..end];
        match entity {
            "amp" => out.push('&'),
            "lt" => out.push('<'),
            "gt" => out.push('>'),
            "quot" => out.push('"'),
            "apos" => out.push('\''),
            _ => {
                if let Some(hex) = entity.strip_prefix("#x").or_else(|| entity.strip_prefix("#X")) {
                    let code = u32::from_str_radix(hex, 16)
                        .map_err(|_| Error::protocol(format!("XML 数字实体 &{entity}; 非法")))?;
                    out.push(char::from_u32(code).ok_or_else(|| {
                        Error::protocol(format!("XML 数字实体 &{entity}; 超出 Unicode 范围"))
                    })?);
                } else if let Some(dec) = entity.strip_prefix('#') {
                    let code = dec
                        .parse::<u32>()
                        .map_err(|_| Error::protocol(format!("XML 数字实体 &{entity}; 非法")))?;
                    out.push(char::from_u32(code).ok_or_else(|| {
                        Error::protocol(format!("XML 数字实体 &{entity}; 超出 Unicode 范围"))
                    })?);
                } else {
                    // 未知实体：按原样保留（浏览器式宽容），Firehose 只产生上述五种
                    out.push('&');
                    out.push_str(entity);
                    out.push(';');
                }
            }
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    Ok(out)
}

fn is_ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

fn is_name_terminator(b: u8) -> bool {
    is_ws(b) || b == b'>' || b == b'/'
}

fn skip_ws(input: &[u8], mut i: usize) -> usize {
    while i < input.len() && is_ws(input[i]) {
        i += 1;
    }
    i
}

fn find_byte(haystack: &[u8], needle: u8) -> Option<usize> {
    haystack.iter().position(|&b| b == needle)
}

fn find_seq(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || haystack.len() < needle.len() {
        return None;
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_firehose_ack_frame() {
        let frame = br#"<?xml version="1.0" ?><data><response value="ACK" rawmode="true" MaxPayloadSizeToTargetInBytes="8388608" /></data>"#;
        let elements = scan_start_elements(frame).unwrap();
        let response = elements.iter().find(|e| e.name == "response").unwrap();
        assert_eq!(response.attr("value"), Some("ACK"));
        assert_eq!(response.attr("rawmode"), Some("true"));
        assert_eq!(response.attr("MaxPayloadSizeToTargetInBytes"), Some("8388608"));
        assert!(response.self_closing);
    }

    #[test]
    fn attribute_name_lookup_is_case_insensitive() {
        let frame = br#"<data><LOG VALUE="NAK"/></data>"#;
        let elements = scan_start_elements(frame).unwrap();
        let log = elements.iter().find(|e| e.name == "LOG").unwrap();
        assert_eq!(log.attr("value"), Some("NAK"));
    }

    #[test]
    fn decodes_entities_in_values() {
        let frame = br#"<data><log value="a &amp; b &lt;c&gt; &quot;q&quot; &#65;&#x42;"/></data>"#;
        let elements = scan_start_elements(frame).unwrap();
        let log = elements.iter().find(|e| e.name == "log").unwrap();
        assert_eq!(log.attr("value"), Some("a & b <c> \"q\" AB"));
    }

    #[test]
    fn skips_comments_cdata_and_doctype() {
        let frame = br#"<!DOCTYPE data><!-- c --><data><![CDATA[<log value="ignored"/>]]><log value="kept"/></data>"#;
        let elements = scan_start_elements(frame).unwrap();
        let logs: Vec<_> = elements.iter().filter(|e| e.name == "log").collect();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].attr("value"), Some("kept"));
    }

    #[test]
    fn unterminated_attribute_is_protocol_error() {
        let frame = br#"<data><log value="never ends</data>"#;
        let err = scan_start_elements(frame).unwrap_err();
        assert_eq!(err.kind, crate::ErrorKind::Protocol);
    }

    #[test]
    fn tolerates_single_quoted_attributes() {
        let frame = br#"<data><log value='single'/></data>"#;
        let elements = scan_start_elements(frame).unwrap();
        assert_eq!(elements[1].attr("value"), Some("single"));
    }
}
