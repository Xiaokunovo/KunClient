//! 小端读写辅助（替代 `qFromLittleEndian` / `QtEndian`）。
//! 越界一律返回 `None`，不 panic —— 协议层拿到坏数据应报 `Protocol` 错误而不是崩。

pub fn read_le_u16(data: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(offset..offset + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

pub fn read_le_u32(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

pub fn read_le_u64(data: &[u8], offset: usize) -> Option<u64> {
    let bytes: [u8; 8] = data.get(offset..offset + 8)?.try_into().ok()?;
    Some(u64::from_le_bytes(bytes))
}

pub fn push_le_u32(out: &mut Vec<u8>, value: u32) {
    out.extend_from_slice(&value.to_le_bytes());
}

pub fn push_le_u64(out: &mut Vec<u8>, value: u64) {
    out.extend_from_slice(&value.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn le_roundtrip() {
        let mut out = Vec::new();
        push_le_u32(&mut out, 0xDEAD_BEEF);
        push_le_u64(&mut out, 0x1122_3344_5566_7788);
        assert_eq!(&out, &[0xEF, 0xBE, 0xAD, 0xDE, 0x88, 0x77, 0x66, 0x55, 0x44, 0x33, 0x22, 0x11]);
        assert_eq!(read_le_u32(&out, 0), Some(0xDEAD_BEEF));
        assert_eq!(read_le_u64(&out, 4), Some(0x1122_3344_5566_7788));
        assert_eq!(read_le_u16(&out, 0), Some(0xBEEF));
    }

    #[test]
    fn out_of_bounds_is_none_not_panic() {
        assert_eq!(read_le_u64(&[1, 2, 3], 0), None);
        assert_eq!(read_le_u32(&[], 0), None);
    }
}
