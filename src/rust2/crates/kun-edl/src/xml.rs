//! XML 扫描器已上移到 `kun-core::xml`（`kun-edl` 与 `kun-storage` 共用）。
//! 本模块保留 `crate::xml::` 路径兼容既有代码。
pub use kun_core::xml::{XmlStartElement, scan_start_elements};
