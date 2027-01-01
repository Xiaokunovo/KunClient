//! 按用户角色控制功能可用性。
//!
//! 背景：这个工具以前是「登录了就什么都能用」——`licensed` 恒为 true、
//! `enforced` 恒为 false，`set_user()` 甚至把 role 参数直接丢掉（`_role`）。
//! 于是「管理员」和「普通用户」在客户端没有任何区别。
//!
//! 现在按服务器下发的角色（user / admin / developer）给每个功能定级：
//!   · 普通用户：日常刷机、读表、擦写分区、投屏、重启 —— 全部可用；
//!   · 管理员：额外可用「危险但合法」的整盘操作、格式化、批量维护；
//!   · 开发者：额外可用诊断/调试入口。
//!
//! 设计原则：
//!   1. **最小惊讶**：普通刷机流程不因角色受限，否则用户会以为工具坏了；
//!   2. **只读操作永不拦**：查端口、读信息、读分区表对谁都不设限；
//!   3. **拒绝要给出原因和出路**，不能只弹「无权限」；
//!   4. 权限判断是**纯函数**，便于单测穷举所有角色 × 功能组合。

use serde::{Deserialize, Serialize};

/// 用户角色（与服务器 `normalize_role` 对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Role {
    /// 未知 / 未登录 —— 按最保守处理。
    Unknown,
    /// 普通用户。
    User,
    /// 管理员。
    Admin,
    /// 开发者（最高）。
    Developer,
}

impl Role {
    /// 解析服务器下发的角色字符串。
    ///
    /// 服务器 `normalize_role` 只认 admin / developer / 其余归 user；
    /// 2026-12-31：「订阅用户」(subscriber) 是订阅自动授予的展示角色，权限仍按普通用户处理，
    /// 不能落到 Unknown（否则订阅用户会被当成未登录/无权限）。
    /// 这里保持一致，但**多余的未知值不当作 developer**（宁可保守）。
    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_lowercase().as_str() {
            "developer" => Role::Developer,
            "admin" => Role::Admin,
            "subscriber" | "订阅用户" => Role::User,
            "user" => Role::User,
            _ => Role::Unknown,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Role::Developer => "开发者",
            Role::Admin => "管理员",
            // 2026-12-14 用户要求：三种角色叫「开发者 / 管理员 / 普通用户」。
            Role::User => "普通用户",
            Role::Unknown => "未登录",
        }
    }

    /// 是否至少达到某个等级。
    pub fn at_least(self, need: Role) -> bool {
        self >= need
    }
}

/// 功能分类，决定需要什么角色。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    /// 只读：查端口、读信息、读分区表。**任何人都能用**，包括未登录。
    ReadOnly,
    /// 日常刷机：选资料、刷分区、擦分区、投屏、重启。
    Normal,
    /// 危险维护：整盘清零、格式化、强制解锁。
    Dangerous,
    /// 诊断调试：导诊断包、看内部状态。
    Diagnostic,
}

/// 某功能需要的最低角色。
pub fn required_role(feature: Feature) -> Role {
    match feature {
        // 只读永远不设限：查个端口不该要管理员。
        Feature::ReadOnly => Role::Unknown,
        Feature::Normal => Role::User,
        Feature::Dangerous => Role::Admin,
        Feature::Diagnostic => Role::Developer,
    }
}

/// 权限判定结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// 允许。
    Allow,
    /// 拒绝，附带给用户看的原因和出路。
    Deny { reason: String, hint: String },
}

impl Verdict {
    pub fn is_allowed(&self) -> bool {
        matches!(self, Verdict::Allow)
    }
}

/// 判定「这个角色能不能用这个功能」。
///
/// `logged_in` 单独传：未登录时连 Normal 都不给（只读除外），
/// 因为刷机要连服务器校验账号状态。
pub fn check(role: Role, logged_in: bool, feature: Feature) -> Verdict {
    // 只读操作对所有人开放，未登录也能用。
    if feature == Feature::ReadOnly {
        return Verdict::Allow;
    }
    if !logged_in || role == Role::Unknown {
        return Verdict::Deny {
            reason: "请先登录后再使用该功能".to_string(),
            hint: "在「设置 → 账号」登录后即可使用".to_string(),
        };
    }
    let need = required_role(feature);
    if role.at_least(need) {
        return Verdict::Allow;
    }
    let (reason, hint) = match feature {
        Feature::Dangerous => (
            format!("该操作需要{}权限", need.label()),
            "整盘清零/格式化会毁掉全部分区，仅管理员可用；普通刷机请用「写分区」".to_string(),
        ),
        Feature::Diagnostic => (
            format!("该功能需要{}权限", need.label()),
            "诊断工具面向开发者，用于排查固件与协议问题".to_string(),
        ),
        // Normal 只会因为未登录被拦，这里兜底。
        _ => (
            "当前账号无权使用该功能".to_string(),
            "请确认账号状态是否正常".to_string(),
        ),
    };
    Verdict::Deny { reason, hint }
}

/// 把 EDL 子命令归类到功能等级。
///
/// 归类依据是**破坏范围**，不是命令名字：
///   · 只读 → ReadOnly；
///   · 动到用户数据的刷写/擦除 → Normal；
///   · 抹掉整块存储/改分区表结构 → Dangerous。
pub fn feature_of_edl_sub(sub: &str) -> Feature {
    match sub {
        // 只读：不碰设备内容
        //
        // 注意 `baseband-backup` **不**在这里：它虽然主要是读，但会写文件、
        // 且 CLI 侧的闸门把它算作需要检查的动作。两边必须一致，
        // 否则会出现「UI 放行但 CLI 拒绝」的割裂（有测试守着）。
        "ports" | "reset" | "info" | "read-gpt" | "read-version" | "storage-info"
        | "chip-info" | "sample" | "check-bcb" | "ping" | "read-partition" => {
            Feature::ReadOnly
        }
        // 危险：整盘 / 分区表结构 / 强制解锁
        "format-disk" | "erase-lun" | "write-gpt" | "oem-unlock" | "factory-reset" => {
            Feature::Dangerous
        }
        // 其余（flash / erase-partitions / reboot / clear-bcb …）是日常刷机
        _ => Feature::Normal,
    }
}

/// 把界面动作命令（`m:xxx`）归类到功能等级。
pub fn feature_of_action(command: &str) -> Feature {
    let cmd = command.trim().trim_start_matches("m:");
    // 诊断类
    if matches!(cmd, "export-diag" | "diag" | "getvar-all") {
        return Feature::Diagnostic;
    }
    // 危险类
    if matches!(
        cmd,
        "factory-reset" | "format-disk" | "erase-lun" | "oem-unlock" | "mi-factory-reset"
    ) {
        return Feature::Dangerous;
    }
    // 只读类
    if matches!(
        cmd,
        "device-info" | "tools-check" | "scan-ports" | "edl-ports" | "storage-info"
            | "chip-info" | "edl-info" | "read-version" | "check-bcb" | "fb-read-partitions"
            | "fb-devices"
    ) {
        return Feature::ReadOnly;
    }
    Feature::Normal
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_parsing_is_conservative() {
        assert_eq!(Role::parse("admin"), Role::Admin);
        assert_eq!(Role::parse("ADMIN"), Role::Admin);
        assert_eq!(Role::parse(" developer "), Role::Developer);
        assert_eq!(Role::parse("user"), Role::User);
        // 订阅用户：展示为「订阅用户」，权限同普通用户（不能变成 Unknown 被拦）。
        assert_eq!(Role::parse("subscriber"), Role::User);
        assert_eq!(Role::parse("订阅用户"), Role::User);
        // 🔴 未知值绝不能升级成高权限
        assert_eq!(Role::parse("superadmin"), Role::Unknown);
        assert_eq!(Role::parse(""), Role::Unknown);
        assert_eq!(Role::parse("root"), Role::Unknown);
    }

    #[test]
    fn unknown_role_never_outranks_admin() {
        assert!(!Role::Unknown.at_least(Role::Admin));
        assert!(!Role::User.at_least(Role::Admin));
        assert!(Role::Admin.at_least(Role::Admin));
        assert!(Role::Developer.at_least(Role::Admin));
        // 反过来开发者也满足 user
        assert!(Role::Developer.at_least(Role::User));
    }

    #[test]
    fn read_only_is_open_to_everyone_even_logged_out() {
        for role in [Role::Unknown, Role::User, Role::Admin, Role::Developer] {
            for logged_in in [false, true] {
                assert!(
                    check(role, logged_in, Feature::ReadOnly).is_allowed(),
                    "只读操作不该被拦：role={role:?} logged_in={logged_in}"
                );
            }
        }
    }

    #[test]
    fn normal_flashing_needs_login_but_not_admin() {
        // 普通用户登录后就能刷机 —— 这是产品前提
        assert!(check(Role::User, true, Feature::Normal).is_allowed());
        // 未登录不给
        assert!(!check(Role::User, false, Feature::Normal).is_allowed());
        assert!(!check(Role::Unknown, true, Feature::Normal).is_allowed());
    }

    #[test]
    fn dangerous_operations_need_admin() {
        assert!(check(Role::Admin, true, Feature::Dangerous).is_allowed());
        assert!(check(Role::Developer, true, Feature::Dangerous).is_allowed());
        let v = check(Role::User, true, Feature::Dangerous);
        assert!(!v.is_allowed());
        // 拒绝必须带原因和出路，不能只说「无权限」
        match v {
            Verdict::Deny { reason, hint } => {
                assert!(reason.contains("管理员"), "reason={reason}");
                assert!(!hint.is_empty(), "必须给用户出路");
            }
            _ => panic!("普通用户用危险功能必须被拒"),
        }
    }

    #[test]
    fn diagnostic_is_developer_only() {
        assert!(check(Role::Developer, true, Feature::Diagnostic).is_allowed());
        assert!(!check(Role::Admin, true, Feature::Diagnostic).is_allowed());
        assert!(!check(Role::User, true, Feature::Diagnostic).is_allowed());
    }

    #[test]
    fn edl_subcommands_are_classified_by_blast_radius() {
        // 只读
        assert_eq!(feature_of_edl_sub("read-gpt"), Feature::ReadOnly);
        assert_eq!(feature_of_edl_sub("ports"), Feature::ReadOnly);
        assert_eq!(feature_of_edl_sub("info"), Feature::ReadOnly);
        // 日常刷机
        assert_eq!(feature_of_edl_sub("flash"), Feature::Normal);
        assert_eq!(feature_of_edl_sub("erase-partitions"), Feature::Normal);
        assert_eq!(feature_of_edl_sub("reboot"), Feature::Normal);
        // 整盘级破坏
        assert_eq!(feature_of_edl_sub("format-disk"), Feature::Dangerous);
        assert_eq!(feature_of_edl_sub("erase-lun"), Feature::Dangerous);
        assert_eq!(feature_of_edl_sub("write-gpt"), Feature::Dangerous);
        assert_eq!(feature_of_edl_sub("oem-unlock"), Feature::Dangerous);
    }

    #[test]
    fn unknown_edl_subcommand_defaults_to_normal_not_readonly() {
        // 🔴 默认必须是 Normal：未知命令当作只读会让危险命令绕过登录检查。
        assert_eq!(feature_of_edl_sub("some-new-dangerous-thing"), Feature::Normal);
    }

    #[test]
    fn action_commands_are_classified() {
        assert_eq!(feature_of_action("m:device-info"), Feature::ReadOnly);
        assert_eq!(feature_of_action("m:fb-read-partitions"), Feature::ReadOnly);
        assert_eq!(feature_of_action("m:reboot-system"), Feature::Normal);
        assert_eq!(feature_of_action("m:factory-reset"), Feature::Dangerous);
        assert_eq!(feature_of_action("m:format-disk"), Feature::Dangerous);
    }

    #[test]
    fn required_role_ladder_is_monotonic() {
        assert_eq!(required_role(Feature::ReadOnly), Role::Unknown);
        assert_eq!(required_role(Feature::Normal), Role::User);
        assert_eq!(required_role(Feature::Dangerous), Role::Admin);
        assert_eq!(required_role(Feature::Diagnostic), Role::Developer);
        // 递增：后面的等级不能比前面低
        let ladder = [
            required_role(Feature::ReadOnly),
            required_role(Feature::Normal),
            required_role(Feature::Dangerous),
            required_role(Feature::Diagnostic),
        ];
        for pair in ladder.windows(2) {
            assert!(pair[1] >= pair[0], "权限阶梯必须单调：{ladder:?}");
        }
    }

    /// 角色缓存必须能读回来 —— 否则重启后管理员退回普通权限。
    #[test]
    fn role_survives_persist_and_restore() {
        let root = std::env::temp_dir().join(format!("kc-role-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        // SAFETY: 测试内独占设置该环境变量，且同一时刻只有一个测试跑这段。
        unsafe { std::env::set_var("KUN_STATE_ROOT", &root) };

        for (role, expect) in [
            (Role::Admin, Role::Admin),
            (Role::Developer, Role::Developer),
            (Role::User, Role::User),
        ] {
            crate::billing_service::persist_role(role);
            crate::billing_service::prime_role_from_cache(true);
            assert_eq!(
                crate::billing_service::current_role(),
                expect,
                "restore {role:?} 失败"
            );
        }

        // 未登录时不得恢复任何特权
        crate::billing_service::persist_role(Role::Admin);
        crate::billing_service::prime_role_from_cache(false);
        assert_eq!(
            crate::billing_service::current_role(),
            Role::Unknown,
            "未登录却恢复了管理员权限"
        );
        // 未登录还会清掉缓存文件
        assert!(std::fs::read_to_string(root.join("account-role.json")).is_err());

        let _ = std::fs::remove_dir_all(&root);
    }
}
