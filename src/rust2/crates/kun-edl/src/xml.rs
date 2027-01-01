//! XML 扫描器在 `kun-core::xml`（`kun-edl` 与 `kun-storage` 共用）。
//!
//! 本模块只是**路径别名**，让 `crate::xml::…` 的写法继续可用。
//! 新代码请直接 `use kun_core::xml::…`，不要再往这里加东西。
pub use kun_core::xml::{XmlStartElement, scan_start_elements};
