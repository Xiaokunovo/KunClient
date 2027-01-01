//! `kun-storage` — 镜像/分区表解析（GPT、LunCapacity、sparse、payload、rawprogram …）。
//! 纯 Rust 实现，不调用 C++；错误统一走 kun_core::Error（ErrorKind::Unsupported 明确标记未移植点）。

pub mod gpt;
pub mod lun_capacity;
pub mod sparse;
pub mod payload;
pub mod rawprogram;
pub mod dynamicsuper;
pub mod oplus_super;
pub mod ocdt;
pub mod sysver;
pub mod sampler;
pub mod backup_resume;
pub mod maintenance;
pub mod bootimg;
pub mod avb;
pub mod imagefs;
pub mod device_codes;
pub mod oppackage;
pub mod senspart;
pub mod lpunpack;
pub mod ofp;
pub mod gptbuild;
pub mod patch;
pub mod rom_package;
pub(crate) mod util;

pub use gpt::parse_gpt;
pub use lun_capacity::{parse_lun_sizes, resolve_sector_expression};
pub use patch::{
    plan_patch_ops, plan_patch_value, resolve_patch_expression, sectors_for_bytes, PatchOp,
    PatchOpValue, PatchValuePlan,
};
