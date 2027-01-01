//! `patch*.xml` 的 `<patch>` 值表达式解析与操作规划（对应 C++ `core/PatchExpression.cpp`）。
//!
//! Qualcomm 的 patch XML 里 `value` 有四种写法：
//!   1. 纯十进制 / `0x` 十六进制常量（`value="0"`）；
//!   2. `NUM_DISK_SECTORS±N[.]`（需要该 LUN 的容量）；
//!   3. `CRC32(start_sector, num_bytes)` —— **主机按设备当前内容回读计算**；
//!   4. 其它（一律拒绝，不猜）。
//!
//! 🔴 `CRC32(...)` 不能在主机端静态求值：它算的是**设备上此刻**那一段字节的
//!    CRC-32。真实包的 patch0.xml 顺序是「先改 GPT 头字段 → 再算头 CRC →
//!    先清零 CRC 字段 → 再算 92 字节头 CRC」，所以必须按 XML 顺序逐条应用、
//!    每条 CRC32 前把设备内容读回来。
//!
//!    历史实现把 `CRC32(...)` 当成未知表达式：Rust 版直接跳过（真机包实测每包
//!    24 条全跳过），C++ 版更糟 —— 判整次刷写失败。两者都让 GPT 头 CRC 补不上，
//!    只能靠 loader 的 fixgpt 兜底；不支持 fixgpt 的机型会卡开机。
//!
//! 参数语义（已用真实 `gpt_main0.bin` 反算验证）：
//!   `CRC32(2,4096)` = 从**扇区 2** 起、长度 **4096 字节**的 CRC-32，
//!   与 GPT 头里存的 `partition array CRC` 逐位一致。

use crate::rawprogram::parse_unsigned;

/// `<patch>` 的 `value` 表达式计划。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchValuePlan {
    /// 常量或 `NUM_DISK_SECTORS±N`：交给调用方按 LUN 容量求值后原样下发。
    Scalar(String),
    /// `CRC32(start, num_bytes)`：调用方回读设备 `num_bytes` 字节后计算。
    Crc32 { start: String, num_bytes: u64 },
}

/// 解析 `value` 属性。只做**语法**判断，不做容量求值、不碰设备。
///
/// 未知形态（含 `FOO(1,2)` 这类）一律退回 [`PatchValuePlan::Scalar`]，由调用方
/// 的标量求值 fail-closed —— 保持与历史行为一致，不在这里替调用方下结论。
pub fn plan_patch_value(raw: &str) -> PatchValuePlan {
    let text = raw.trim();
    if let Some(inner) = crc32_inner(text) {
        // 语法坏掉的 CRC32 也当标量：调用方求值失败 → 明确报错，绝不静默当 0。
        if let Some((start, num_bytes)) = parse_crc32_args(inner) {
            return PatchValuePlan::Crc32 { start, num_bytes };
        }
    }
    PatchValuePlan::Scalar(text.to_string())
}

/// 剥掉 `CRC32(` … `)`，大小写不敏感；不是这个形态就返回 `None`。
fn crc32_inner(text: &str) -> Option<&str> {
    const HEAD: &str = "crc32(";
    if text.len() <= HEAD.len() || !text.is_char_boundary(HEAD.len()) {
        return None;
    }
    if !text[..HEAD.len()].eq_ignore_ascii_case(HEAD) || !text.ends_with(')') {
        return None;
    }
    Some(&text[HEAD.len()..text.len() - 1])
}

/// `start, num_bytes` 两参数。`start` 允许是 `NUM_DISK_SECTORS±N` 表达式，
/// 因此**原样保留**给调用方；`num_bytes` 必须是正整数。
fn parse_crc32_args(inner: &str) -> Option<(String, u64)> {
    let mut parts = inner.split(',');
    let start = parts.next()?.trim();
    let size = parts.next()?.trim();
    if parts.next().is_some() || start.is_empty() {
        return None;
    }
    let num_bytes = parse_unsigned(size)?;
    if num_bytes == 0 {
        return None;
    }
    Some((start.to_string(), num_bytes))
}

/// 回读 `num_bytes` 需要读多少个扇区（向上取整）。`0` 扇区大小视为非法。
pub fn sectors_for_bytes(num_bytes: u64, sector_size: u32) -> Option<u64> {
    if sector_size == 0 || num_bytes == 0 {
        return None;
    }
    Some(num_bytes.div_ceil(sector_size as u64))
}

/// 求值一条 patch 表达式（`start_sector` / `value` / CRC32 的起点都用它）。
///
/// 与 C++ `resolvePatchExpression` 同口径：
///   · 含 `NUM_DISK_SECTORS` 时必须拿到该 LUN 容量，否则返回 `None`（fail-closed）；
///   · 求值结果只放行纯十进制或 `0x` 十六进制 —— 这两类值会被**直接拼进
///     Firehose 的 XML 属性**，放行任意文本等于让 XML 注入改掉别的属性；
///   · 十六进制统一转成十进制再交出去。
pub fn resolve_patch_expression(expression: &str, capacity: Option<u64>) -> Option<String> {
    let mut text = expression.trim().trim_end_matches('.').trim().to_string();
    if text.to_ascii_uppercase().contains("NUM_DISK_SECTORS") {
        let cap = capacity?;
        let upper = text.to_ascii_uppercase();
        let rest = upper.strip_prefix("NUM_DISK_SECTORS")?.trim();
        if rest.is_empty() {
            text = cap.to_string();
        } else {
            // 按字符切运算符：非 ASCII 输入不能触发字节切片 panic。
            let mut chars = rest.chars();
            let op = chars.next()?;
            let operand = chars.as_str();
            let n = operand.trim_end_matches('.').trim().parse::<u64>().ok()?;
            text = match op {
                '-' if n <= cap => (cap - n).to_string(),
                '+' => cap.checked_add(n)?.to_string(),
                _ => return None,
            };
        }
    }
    if !text.is_empty() && text.chars().all(|c| c.is_ascii_digit()) {
        Some(text)
    } else if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok().map(|v| v.to_string())
    } else {
        None
    }
}

/// 一条待下发的 `<patch>` 操作（主机侧已把表达式求值完）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PatchOp {
    pub sector_size: u32,
    pub byte_offset: u64,
    pub lun: u32,
    pub size_in_bytes: u64,
    pub start_sector: u64,
    /// 要写进去的值：常量字符串，或「先回读设备再算 CRC」。
    pub value: PatchOpValue,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PatchOpValue {
    /// 直接下发的十进制字符串。
    Literal(String),
    /// 回读 `num_bytes` 字节（从 `start_sector` 起）算 CRC-32 再下发。
    Crc32 { start_sector: u64, num_bytes: u64 },
}

/// 把一份 patch XML 的元素列表规划成可执行操作，并收集跳过原因。
///
/// `capacity_of` 按 LUN 返回容量（扇区数）；返回 `None` 表示该 LUN 容量未知，
/// 依赖 `NUM_DISK_SECTORS` 的条目会被跳过而不是按 0 求值。
///
/// 跳过原因**带具体 LUN 与表达式**：以前只报一个总数，用户无从判断 GPT 是不是
/// 被写坏了。
pub fn plan_patch_ops(
    elements: &[kun_core::XmlStartElement],
    capacity_of: impl Fn(u32) -> Option<u64>,
) -> (Vec<PatchOp>, Vec<String>) {
    let mut ops = Vec::new();
    let mut skipped = Vec::new();
    for el in elements.iter().filter(|e| e.name.eq_ignore_ascii_case("patch")) {
        // 只处理写到设备上的 DISK patch；filename 指向镜像文件的条目是给本地
        // 镜像做补丁的，不属于本函数的职责。
        if !el
            .attr("filename")
            .map(|v| v.eq_ignore_ascii_case("DISK"))
            .unwrap_or(false)
        {
            continue;
        }
        let sector_size = parse_unsigned(el.attr("SECTOR_SIZE_IN_BYTES").unwrap_or("")).unwrap_or(0);
        let start_expr = el.attr("start_sector").unwrap_or("").trim().to_string();
        let value_expr = el.attr("value").unwrap_or("").trim().to_string();
        // byte_offset / physical_partition_number / size_in_bytes 解析失败绝不能
        // 静默当 0 —— 那会把补丁写到偏移 0（GPT 头）或 LUN0。缺省/非法一律跳过并给原因。
        let byte_offset_raw = el.attr("byte_offset").unwrap_or("").trim();
        let lun_raw = el.attr("physical_partition_number").unwrap_or("").trim();
        let size_raw = el.attr("size_in_bytes").unwrap_or("").trim();
        if sector_size == 0
            || start_expr.is_empty()
            || value_expr.is_empty()
            || byte_offset_raw.is_empty()
            || lun_raw.is_empty()
            || size_raw.is_empty()
        {
            skipped.push(format!(
                "LUN {lun_raw}：参数不全（SECTOR_SIZE_IN_BYTES / byte_offset / physical_partition_number / size_in_bytes / start_sector / value 有空值）"
            ));
            continue;
        }
        let (Some(byte_offset), Some(lun), Some(size_in_bytes)) = (
            parse_unsigned(byte_offset_raw),
            parse_unsigned(lun_raw),
            parse_unsigned(size_raw),
        ) else {
            skipped.push(format!(
                "LUN {lun_raw}：数值属性非法（byte_offset={byte_offset_raw}, physical_partition_number={lun_raw}, size_in_bytes={size_raw}）"
            ));
            continue;
        };
        if size_in_bytes == 0 {
            skipped.push(format!("LUN {lun_raw}：size_in_bytes 不能为 0"));
            continue;
        }
        let Ok(sector_size) = u32::try_from(sector_size) else {
            skipped.push(format!("LUN {lun_raw}：SECTOR_SIZE_IN_BYTES 超出 32 位"));
            continue;
        };
        let Ok(lun) = u32::try_from(lun) else {
            skipped.push(format!("LUN {lun_raw}：physical_partition_number 超出 32 位"));
            continue;
        };
        let capacity = capacity_of(lun);
        let Some(start_text) = resolve_patch_expression(&start_expr, capacity) else {
            skipped.push(format!(
                "LUN {lun}：start_sector={start_expr} 无法求值（容量 {capacity:?}）"
            ));
            continue;
        };
        let Ok(start_sector) = start_text.parse::<u64>() else {
            skipped.push(format!("LUN {lun}：start_sector={start_text} 超出范围"));
            continue;
        };
        let value = match plan_patch_value(&value_expr) {
            PatchValuePlan::Scalar(expr) => {
                let Some(text) = resolve_patch_expression(&expr, capacity) else {
                    skipped.push(format!(
                        "LUN {lun}：value={value_expr} 无法求值（容量 {capacity:?}）"
                    ));
                    continue;
                };
                PatchOpValue::Literal(text)
            }
            PatchValuePlan::Crc32 {
                start: crc_start_expr,
                num_bytes,
            } => {
                let Some(crc_text) = resolve_patch_expression(&crc_start_expr, capacity) else {
                    skipped.push(format!(
                        "LUN {lun}：CRC32 起点 {crc_start_expr} 无法求值（容量 {capacity:?}）"
                    ));
                    continue;
                };
                let Ok(crc_start) = crc_text.parse::<u64>() else {
                    skipped.push(format!("LUN {lun}：CRC32 起点 {crc_text} 超出范围"));
                    continue;
                };
                if sectors_for_bytes(num_bytes, sector_size).is_none() {
                    skipped.push(format!("LUN {lun}：CRC32 长度 {num_bytes} 非法"));
                    continue;
                }
                PatchOpValue::Crc32 {
                    start_sector: crc_start,
                    num_bytes,
                }
            }
        };
        ops.push(PatchOp {
            sector_size,
            byte_offset,
            lun,
            size_in_bytes,
            start_sector,
            value,
        });
    }
    (ops, skipped)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_values_stay_scalar() {
        assert_eq!(plan_patch_value("0"), PatchValuePlan::Scalar("0".into()));
        assert_eq!(
            plan_patch_value("NUM_DISK_SECTORS-6."),
            PatchValuePlan::Scalar("NUM_DISK_SECTORS-6.".into())
        );
        assert_eq!(
            plan_patch_value("0x1f4"),
            PatchValuePlan::Scalar("0x1f4".into())
        );
        // 前后空白被吃掉
        assert_eq!(plan_patch_value("  7  "), PatchValuePlan::Scalar("7".into()));
    }

    #[test]
    fn crc32_with_absolute_start() {
        assert_eq!(
            plan_patch_value("CRC32(2,4096)"),
            PatchValuePlan::Crc32 {
                start: "2".into(),
                num_bytes: 4096
            }
        );
        // 大小写不敏感 + 参数间空白
        assert_eq!(
            plan_patch_value("crc32( 1 , 92 )"),
            PatchValuePlan::Crc32 {
                start: "1".into(),
                num_bytes: 92
            }
        );
    }

    #[test]
    fn crc32_keeps_dynamic_start_for_caller() {
        // start 里的 NUM_DISK_SECTORS 由调用方按容量求值，这里原样保留。
        assert_eq!(
            plan_patch_value("CRC32(NUM_DISK_SECTORS-5.,4096)"),
            PatchValuePlan::Crc32 {
                start: "NUM_DISK_SECTORS-5.".into(),
                num_bytes: 4096
            }
        );
    }

    #[test]
    fn malformed_crc32_degrades_to_scalar_not_zero() {
        // 缺右括号 / 参数个数不对 / 空 start / 0 长度 → 都不是 CRC32，
        // 退回标量后由调用方 fail-closed，绝不当作「CRC=0」下发。
        for raw in [
            "CRC32(2,4096",
            "CRC32(2)",
            "CRC32(,4096)",
            "CRC32(2,4096,7)",
            "CRC32(2,0)",
            "CRC32",
        ] {
            assert_eq!(
                plan_patch_value(raw),
                PatchValuePlan::Scalar(raw.trim().to_string()),
                "{raw} 不应被当成合法 CRC32"
            );
        }
    }

    #[test]
    fn sectors_round_up_and_reject_invalid() {
        assert_eq!(sectors_for_bytes(4096, 4096), Some(1));
        assert_eq!(sectors_for_bytes(92, 4096), Some(1));
        assert_eq!(sectors_for_bytes(4097, 4096), Some(2));
        assert_eq!(sectors_for_bytes(92, 512), Some(1));
        assert_eq!(sectors_for_bytes(0, 4096), None);
        assert_eq!(sectors_for_bytes(4096, 0), None);
    }

    #[test]
    fn real_package_patch0_values_are_all_plannable() {
        // 取自真实 Lenovo TB-J607F QPST 包的 patch0.xml（DISK patch 的 value 全集）。
        let disk_values = [
            "NUM_DISK_SECTORS-6.",
            "NUM_DISK_SECTORS-1.",
            "NUM_DISK_SECTORS-5.",
            "CRC32(2,4096)",
            "CRC32(0,4096)",
            "CRC32(NUM_DISK_SECTORS-5.,4096)",
            "0",
            "CRC32(1,92)",
            "CRC32(4,92)",
            "CRC32(NUM_DISK_SECTORS-1.,92)",
        ];
        for value in disk_values {
            match plan_patch_value(value) {
                PatchValuePlan::Scalar(text) => assert_eq!(text, value),
                PatchValuePlan::Crc32 { num_bytes, .. } => assert!(num_bytes > 0),
            }
        }
    }

    // ── 表达式求值 ────────────────────────────────────────────────────────────

    #[test]
    fn resolve_expression_matches_cpp_semantics() {
        assert_eq!(resolve_patch_expression("2", None), Some("2".into()));
        assert_eq!(resolve_patch_expression("0", None), Some("0".into()));
        // 尾点（Trace32 写法）先去掉
        assert_eq!(resolve_patch_expression("5.", None), Some("5".into()));
        // 十六进制转十进制
        assert_eq!(resolve_patch_expression("0x1f4", None), Some("500".into()));
        // 动态表达式缺容量 → fail-closed
        assert_eq!(resolve_patch_expression("NUM_DISK_SECTORS-6.", None), None);
        assert_eq!(
            resolve_patch_expression("NUM_DISK_SECTORS-6.", Some(100)),
            Some("94".into())
        );
        assert_eq!(
            resolve_patch_expression("NUM_DISK_SECTORS", Some(100)),
            Some("100".into())
        );
        // 减到负数 → 拒绝，不吞成 0
        assert_eq!(
            resolve_patch_expression("NUM_DISK_SECTORS-500", Some(100)),
            None
        );
        // XML 注入面：非数字文本一律拒绝
        assert_eq!(resolve_patch_expression("abc", None), None);
        assert_eq!(resolve_patch_expression("5\" foo=\"bar", None), None);
        assert_eq!(resolve_patch_expression("", None), None);
    }

    fn el(attrs: &[(&str, &str)]) -> kun_core::XmlStartElement {
        kun_core::XmlStartElement {
            name: "patch".to_string(),
            attributes: attrs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            self_closing: true,
        }
    }

    #[test]
    fn plan_ops_keeps_crc32_as_device_read_back() {
        // 真实包里的两条：先改头字段，再算 CRC。
        let elements = vec![
            el(&[
                ("SECTOR_SIZE_IN_BYTES", "4096"),
                ("byte_offset", "88"),
                ("filename", "DISK"),
                ("physical_partition_number", "0"),
                ("size_in_bytes", "4"),
                ("start_sector", "1"),
                ("value", "CRC32(2,4096)"),
            ]),
            el(&[
                ("SECTOR_SIZE_IN_BYTES", "4096"),
                ("byte_offset", "16"),
                ("filename", "DISK"),
                ("physical_partition_number", "0"),
                ("size_in_bytes", "4"),
                ("start_sector", "NUM_DISK_SECTORS-1."),
                ("value", "CRC32(NUM_DISK_SECTORS-1.,92)"),
            ]),
        ];
        let (ops, skipped) =
            plan_patch_ops(&elements, |lun| if lun == 0 { Some(2048) } else { None });
        assert!(skipped.is_empty(), "不该有跳过：{skipped:?}");
        assert_eq!(ops.len(), 2);
        assert_eq!(
            ops[0].value,
            PatchOpValue::Crc32 {
                start_sector: 2,
                num_bytes: 4096
            }
        );
        assert_eq!(ops[0].start_sector, 1);
        assert_eq!(
            ops[1].value,
            PatchOpValue::Crc32 {
                start_sector: 2047,
                num_bytes: 92
            }
        );
        assert_eq!(ops[1].start_sector, 2047);
    }

    #[test]
    fn plan_ops_skips_with_reason_instead_of_silently_dropping() {
        let elements = vec![
            // 容量未知 + 动态表达式 → 跳过并给原因
            el(&[
                ("SECTOR_SIZE_IN_BYTES", "4096"),
                ("byte_offset", "88"),
                ("filename", "DISK"),
                ("physical_partition_number", "3"),
                ("size_in_bytes", "4"),
                ("start_sector", "1"),
                ("value", "CRC32(NUM_DISK_SECTORS-5.,4096)"),
            ]),
            // 参数不全 → 跳过并给原因
            el(&[
                ("SECTOR_SIZE_IN_BYTES", "0"),
                ("filename", "DISK"),
                ("physical_partition_number", "0"),
            ]),
            // filename 不是 DISK → 根本不是本函数的职责，静默略过（不算跳过）
            el(&[
                ("SECTOR_SIZE_IN_BYTES", "4096"),
                ("filename", "gpt_main0.bin"),
                ("physical_partition_number", "0"),
                ("size_in_bytes", "8"),
                ("start_sector", "2"),
                ("value", "NUM_DISK_SECTORS-6."),
            ]),
        ];
        let (ops, skipped) = plan_patch_ops(&elements, |_| None);
        assert!(ops.is_empty());
        assert_eq!(skipped.len(), 2, "跳过原因要逐条给出：{skipped:?}");
        assert!(skipped[0].contains("LUN 3") && skipped[0].contains("CRC32"));
        assert!(skipped[1].contains("参数不全"));
    }

    #[test]
    fn non_ascii_expressions_do_not_panic() {
        assert_eq!(resolve_patch_expression("NUM_DISK_SECTORS中", Some(100)), None);
        assert_eq!(resolve_patch_expression("NUM_DISK_SECTORS-中", Some(100)), None);
        assert_eq!(resolve_patch_expression("中文", None), None);
    }

    #[test]
    fn invalid_numeric_attributes_are_skipped_not_defaulted_to_zero() {
        // byte_offset / physical_partition_number 非法时绝不能落到偏移 0 / LUN0。
        let elements = vec![
            el(&[
                ("SECTOR_SIZE_IN_BYTES", "4096"),
                ("byte_offset", "0x1Z"),
                ("filename", "DISK"),
                ("physical_partition_number", "0"),
                ("size_in_bytes", "4"),
                ("start_sector", "1"),
                ("value", "0"),
            ]),
            el(&[
                ("SECTOR_SIZE_IN_BYTES", "4096"),
                ("byte_offset", "16"),
                ("filename", "DISK"),
                ("physical_partition_number", "abc"),
                ("size_in_bytes", "4"),
                ("start_sector", "1"),
                ("value", "0"),
            ]),
            el(&[
                ("SECTOR_SIZE_IN_BYTES", "4096"),
                ("byte_offset", "16"),
                ("filename", "DISK"),
                ("size_in_bytes", "4"),
                ("start_sector", "1"),
                ("value", "0"),
            ]),
        ];
        let (ops, skipped) = plan_patch_ops(&elements, |_| Some(2048));
        assert!(ops.is_empty(), "非法属性不应生成操作：{ops:?}");
        assert_eq!(skipped.len(), 3, "{skipped:?}");
        assert!(skipped[0].contains("非法") || skipped[0].contains("参数不全"));
        assert!(skipped.iter().any(|s| s.contains("数值属性非法")));
    }

    #[test]
    fn plan_ops_absolute_crc_works_without_capacity() {
        // 纯绝对扇区的 CRC32 不依赖容量 —— 空盘刷写时也必须能应用。
        let elements = vec![el(&[
            ("SECTOR_SIZE_IN_BYTES", "4096"),
            ("byte_offset", "88"),
            ("filename", "DISK"),
            ("physical_partition_number", "0"),
            ("size_in_bytes", "4"),
            ("start_sector", "1"),
            ("value", "CRC32(2,4096)"),
        ])];
        let (ops, skipped) = plan_patch_ops(&elements, |_| None);
        assert!(skipped.is_empty(), "{skipped:?}");
        assert_eq!(
            ops[0].value,
            PatchOpValue::Crc32 {
                start_sector: 2,
                num_bytes: 4096
            }
        );
    }
}
