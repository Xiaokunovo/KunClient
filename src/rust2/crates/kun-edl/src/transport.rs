//! Transport — C++ `SerialTransport` 的同抽象（协议层不依赖真实串口，可单测）。
//!
//! 真机后端在 M2 里以 feature `serial` 挂载；测试用 `VecTransport`（内存脚本设备）。

use kun_core::{Error, Result};

/// 虚拟 I/O 边界。所有方法均为阻塞语义，`timeout_ms` 单位毫秒。
pub trait Transport {
    fn is_open(&self) -> bool;
    /// 丢弃已缓冲的未交付字节（C++ `clear()`：getstorageinfo 失败后丢迟到帧）。
    fn clear(&mut self);
    fn write_all(&mut self, data: &[u8], timeout_ms: u64) -> Result<()>;
    /// 读取 `size` 字节但**不消费**（Sahara Hello 重同步用）。
    fn peek_exactly(&mut self, size: usize, timeout_ms: u64) -> Result<Vec<u8>>;
    fn read_exactly(&mut self, size: usize, timeout_ms: u64) -> Result<Vec<u8>>;
    /// 把 `size` 字节读进调用方给的缓冲（**不分配新 Vec**）。
    ///
    /// 读路径的大头是「读 GPT / 回读校验」：1 MiB 一块、几十块。
    /// 默认实现是 `read_exactly` 再拷贝一遍 —— 正确但多一次分配+拷贝；
    /// 串口后端覆写成「读进内部缓冲 → 拷进 out」，省掉中间那次分配。
    ///
    /// 返回实际读到的字节数（`size` 字节全部到齐才返回 `size`）。
    fn read_into(&mut self, out: &mut [u8], timeout_ms: u64) -> Result<usize> {
        let block = self.read_exactly(out.len(), timeout_ms)?;
        out.copy_from_slice(&block);
        Ok(out.len())
    }
    /// 读到 `marker` 出现为止（含 marker）；超过 `max_size` 或 `timeout_ms` 报错。
    fn read_until(&mut self, marker: &[u8], max_size: usize, timeout_ms: u64) -> Result<Vec<u8>>;
    /// 已收到但未交付的字节数（连接探测：peek 超时后仍 >0 说明 Hello 正在到达）。
    fn buffered_bytes(&self) -> usize;
}

/// 内存脚本设备：测试用。按「预置字节流 + 记录写入」工作。
///
/// 不模拟时序：`timeout_ms` 被忽略，读操作要么立刻拿到预置字节，要么报错。
/// 协议逻辑（帧切分、重同步、ACK 等待）全部在真实代码路径上跑。
#[derive(Default)]
pub struct VecTransport {
    rx: Vec<u8>,
    rx_pos: usize,
    tx: Vec<u8>,
    pub clear_calls: usize,
}

impl VecTransport {
    pub fn new(preloaded: &[u8]) -> Self {
        Self {
            rx: preloaded.to_vec(),
            rx_pos: 0,
            tx: Vec::new(),
            clear_calls: 0,
        }
    }

    pub fn pushed(&self) -> &[u8] {
        &self.tx
    }

    /// 测试里模拟「设备在运行途中又吐出更多字节」。
    pub fn push_rx(&mut self, bytes: &[u8]) {
        self.rx.extend_from_slice(bytes);
    }
}

impl Transport for VecTransport {
    fn is_open(&self) -> bool {
        true
    }

    fn clear(&mut self) {
        self.clear_calls += 1;
        self.rx_pos = self.rx.len();
    }

    fn write_all(&mut self, data: &[u8], _timeout_ms: u64) -> Result<()> {
        self.tx.extend_from_slice(data);
        Ok(())
    }

    fn peek_exactly(&mut self, size: usize, _timeout_ms: u64) -> Result<Vec<u8>> {
        let available = self.rx.len().saturating_sub(self.rx_pos);
        if available < size {
            return Err(Error::timeout(format!(
                "等待设备数据超时（需要 {size} 字节，缓冲区仅 {available} 字节）"
            )));
        }
        Ok(self.rx[self.rx_pos..self.rx_pos + size].to_vec())
    }

    fn read_exactly(&mut self, size: usize, _timeout_ms: u64) -> Result<Vec<u8>> {
        let available = self.rx.len().saturating_sub(self.rx_pos);
        if available < size {
            return Err(Error::timeout(format!(
                "等待设备数据超时（需要 {size} 字节，缓冲区仅 {available} 字节）"
            )));
        }
        let out = self.rx[self.rx_pos..self.rx_pos + size].to_vec();
        self.rx_pos += size;
        Ok(out)
    }

    fn read_until(&mut self, marker: &[u8], max_size: usize, _timeout_ms: u64) -> Result<Vec<u8>> {
        let start = self.rx_pos;
        let buf = &self.rx[start..];
        let limit = buf.len().min(max_size);
        match find_subslice(&buf[..limit], marker) {
            Some(index) => {
                let end = index + marker.len();
                let out = buf[..end].to_vec();
                self.rx_pos += end;
                Ok(out)
            }
            None => {
                if buf.len() >= max_size {
                    Err(Error::protocol(format!(
                        "读帧超过上限（{max_size} 字节）仍未见到结束标记"
                    )))
                } else {
                    Err(Error::timeout("等待设备数据超时（未见帧结束标记）"))
                }
            }
        }
    }

    fn read_into(&mut self, out: &mut [u8], _timeout_ms: u64) -> Result<usize> {
        let available = self.rx.len().saturating_sub(self.rx_pos);
        if available < out.len() {
            return Err(Error::timeout(format!(
                "等待设备数据超时（需要 {} 字节，缓冲区仅 {available} 字节）",
                out.len()
            )));
        }
        out.copy_from_slice(&self.rx[self.rx_pos..self.rx_pos + out.len()]);
        self.rx_pos += out.len();
        Ok(out.len())
    }

    fn buffered_bytes(&self) -> usize {
        self.rx.len().saturating_sub(self.rx_pos)
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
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

    /// `read_into` 必须与 `read_exactly` 读到**完全相同**的字节并被消费。
    ///
    /// 这是读路径优化的正确性底线：读 GPT / 回读校验改走 read_into，
    /// 读错位置或没消费都会让后续帧错位。
    #[test]
    fn read_into_matches_read_exactly_and_consumes() {
        let payload: Vec<u8> = (0..64u8).collect();
        let mut a = VecTransport::new(&payload);
        let mut b = VecTransport::new(&payload);

        let expect = a.read_exactly(32, 100).unwrap();
        let mut buf = [0u8; 32];
        let n = b.read_into(&mut buf, 100).unwrap();
        assert_eq!(n, 32);
        assert_eq!(&buf[..], &expect[..], "read_into 必须与 read_exactly 一致");

        // 两者都应消费掉 32 字节，剩余 32
        assert_eq!(a.buffered_bytes(), 32);
        assert_eq!(b.buffered_bytes(), 32);
        // 后续读取从同一位置继续
        assert_eq!(a.read_exactly(32, 100).unwrap(), b.read_exactly(32, 100).unwrap());
    }

    /// 数据不足时必须报超时，不能返回部分数据（否则调用方当作完整块）。
    #[test]
    fn read_into_reports_timeout_when_short() {
        let mut t = VecTransport::new(&[1, 2, 3]);
        let mut buf = [0u8; 8];
        let err = t.read_into(&mut buf, 100).unwrap_err();
        assert!(err.message.contains("超时"), "应报超时：{}", err.message);
        // 不应消费任何字节
        assert_eq!(t.buffered_bytes(), 3);
    }
}
