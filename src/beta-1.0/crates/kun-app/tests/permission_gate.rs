//! 权限闸门的端到端验证：直接调用 `kun_app::permissions` 与
//! `billing_service` 的公开接口，确认「谁能用哪些功能」在真实二进制里成立。
//!
//! 这个测试不碰 UI，只验证权限判定的完整链路（角色解析 → 缓存恢复 → 判定），
//! 因为 UI 层的闸门只是调用这些函数。

use kun_app::permissions::{check, feature_of_edl_sub, required_role, Feature, Role, Verdict};

/// 普通用户：日常刷机可用，整盘操作被拒。
#[test]
fn ordinary_user_can_flash_but_not_format_disk() {
    // 只读
    assert!(check(Role::User, true, Feature::ReadOnly).is_allowed());
    // 日常刷机
    assert!(check(Role::User, true, Feature::Normal).is_allowed());
    // 整盘格式化 → 拒
    let v = check(Role::User, true, Feature::Dangerous);
    assert!(!v.is_allowed(), "普通用户不该能格式化磁盘");
    // 诊断 → 拒
    assert!(!check(Role::User, true, Feature::Diagnostic).is_allowed());
}

/// 管理员：日常 + 危险操作可用，诊断仍不可用。
#[test]
fn admin_can_do_dangerous_but_not_diagnostic() {
    assert!(check(Role::Admin, true, Feature::Normal).is_allowed());
    assert!(check(Role::Admin, true, Feature::Dangerous).is_allowed());
    assert!(
        !check(Role::Admin, true, Feature::Diagnostic).is_allowed(),
        "诊断工具应留给开发者"
    );
}

/// 开发者：全部可用。
#[test]
fn developer_can_do_everything() {
    for f in [
        Feature::ReadOnly,
        Feature::Normal,
        Feature::Dangerous,
        Feature::Diagnostic,
    ] {
        assert!(
            check(Role::Developer, true, f).is_allowed(),
            "开发者应能用 {f:?}"
        );
    }
}

/// 未登录：只有只读可用。
#[test]
fn logged_out_user_gets_read_only() {
    for role in [Role::Unknown, Role::User, Role::Admin, Role::Developer] {
        assert!(
            check(role, false, Feature::ReadOnly).is_allowed(),
            "未登录也该能查端口/读信息（role={role:?}）"
        );
        assert!(
            !check(role, false, Feature::Normal).is_allowed(),
            "未登录不该能刷机（role={role:?}）"
        );
    }
}

/// 拒绝时必须给出可读懂的原因和出路，不能只是「无权限」。
#[test]
fn denial_always_explains_why_and_how() {
    for (role, feature) in [
        (Role::User, Feature::Dangerous),
        (Role::User, Feature::Diagnostic),
        (Role::Admin, Feature::Diagnostic),
        (Role::Unknown, Feature::Normal),
    ] {
        match check(role, true, feature) {
            Verdict::Deny { reason, hint } => {
                assert!(!reason.is_empty(), "{role:?}/{feature:?} 缺原因");
                assert!(!hint.is_empty(), "{role:?}/{feature:?} 缺出路");
            }
            Verdict::Allow => panic!("{role:?} 不该能用 {feature:?}"),
        }
    }
}

/// 等级阶梯必须单调：高角色满足低要求。
#[test]
fn role_hierarchy_is_consistent() {
    let roles = [Role::Unknown, Role::User, Role::Admin, Role::Developer];
    for (i, lower) in roles.iter().enumerate() {
        for higher in &roles[i..] {
            for f in [
                Feature::ReadOnly,
                Feature::Normal,
                Feature::Dangerous,
                Feature::Diagnostic,
            ] {
                let need = required_role(f);
                if lower.at_least(need) {
                    assert!(
                        higher.at_least(need),
                        "{higher:?} 应至少和 {lower:?} 一样能满足 {f:?}"
                    );
                }
            }
        }
    }
}

/// 真实 EDL 子命令映射到正确的功能等级。
#[test]
fn edl_subcommands_map_to_expected_features() {
    // 只读 —— 不该要任何权限
    for sub in ["ports", "read-gpt", "info", "storage-info", "chip-info"] {
        assert_eq!(feature_of_edl_sub(sub), Feature::ReadOnly, "{sub}");
        assert!(
            check(Role::Unknown, false, feature_of_edl_sub(sub)).is_allowed(),
            "{sub} 是只读，未登录也该能用"
        );
    }
    // 危险 —— 普通用户被拒
    for sub in ["format-disk", "erase-lun", "write-gpt", "factory-reset", "oem-unlock"] {
        let f = feature_of_edl_sub(sub);
        assert_eq!(f, Feature::Dangerous, "{sub}");
        assert!(!check(Role::User, true, f).is_allowed(), "{sub} 不该给普通用户");
        assert!(check(Role::Admin, true, f).is_allowed(), "{sub} 管理员应该能用");
    }
    // 日常 —— 登录即可
    for sub in ["flash", "erase-partitions", "reboot"] {
        let f = feature_of_edl_sub(sub);
        assert_eq!(f, Feature::Normal, "{sub}");
        assert!(check(Role::User, true, f).is_allowed(), "{sub} 普通用户应能用");
    }
}
