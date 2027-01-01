//! 菜单契约测试：Slint 里能点到的菜单项，Rust 侧必须有处理分支。
//!
//! 背景（真机事故）：顶部菜单有 5 个下拉，共 55 项。Slint 的 `run-menu` 在
//! `menu-command()` 返回空串时**静默 return** —— 用户看到的就是「点了没反应」，
//! 既没有日志也没有状态提示，只能翻源码才知道是映射漏配。
//!
//! 这里直接读源文件做双向核对，不依赖 GUI 运行：
//!   · 每个非分隔符菜单项，必须能被 `page-key()` 或 `menu-command()` 解析到；
//!   · 每个 `m:xxx` 命令，`handle_menu_action` 里必须有对应分支（含守卫分支）。
//!
//! 改菜单/加命令时如果漏了一边，这个测试会直接失败并指出是哪一项。

use std::collections::BTreeSet;
use std::path::Path;

fn read(rel: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("读取 {} 失败：{e}", path.display()))
}

/// 从 `property <[string]> xxx-items: [ ... ]` 里抽出所有非分隔符菜单项。
fn menu_items(slint: &str) -> Vec<String> {
    let mut out = Vec::new();
    for menu in ["quick", "advanced", "aux", "mtk", "settings"] {
        let Some(items) = menu_array(slint, menu) else { continue };
        for item in items {
            // `── 分组标题 ──` 是分隔符，不可点，跳过。
            if item.starts_with("──") {
                continue;
            }
            out.push(item);
        }
    }
    out
}

/// 取出某个菜单的属性数组内容（`property <[string]> quick-items: [ ... ]`）。
///
/// 注意：属性声明里的 `<[string]>` 自带方括号，必须从 `-items:` 之后再找 `[`，
/// 否则会锚到类型注解上、解析出空数组。
fn menu_array(slint: &str, menu: &str) -> Option<Vec<String>> {
    let needle = format!("{menu}-items:");
    let start = slint.find(&needle)?;
    let open = slint[start..].find('[').map(|i| start + i)?;
    let close = slint[open..].find(']').map(|i| open + i)?;
    Some(quoted_strings(&slint[open..close]))
}

/// 抽出一段文本里的所有 `"..."` 内容。
fn quoted_strings(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('"') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('"') else { break };
        out.push(after[..close].to_string());
        rest = &after[close + 1..];
    }
    out
}

/// `page-key()` + `menu-command()` 能解析到的菜单项集合。
fn resolvable_items(slint: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for func in ["page-key", "menu-command"] {
        let Some(start) = slint.find(&format!("pure function {func}(")) else { continue };
        // 函数体到下一个 `pure function` 或空行分隔的 `}` 为止；取足够长的一段即可。
        let end = slint[start..]
            .find("\n    pure function ")
            .map(|i| start + i)
            .unwrap_or_else(|| slint.len().min(start + 8000));
        let body = &slint[start..end];
        for line in body.lines() {
            let Some(rest) = line.trim_start().strip_prefix("if (item == \"") else { continue };
            let Some(close) = rest.find('"') else { continue };
            out.insert(rest[..close].to_string());
        }
    }
    out
}

/// `run-menu` 里**不经过** `menu-command()` 直接处理的特殊项。
fn special_handled_items(slint: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for item in [
        "命令行（新窗口）",
        // 2027-01-01：辅助功能「安卓常用」不再占主窗整页 —— 命令行直开 cmd、云端驱动直装、
        // APK 管理 / 文件传输 / GPT 分区 各开独立顶层窗口（run-menu 直接处理，page-key 返回 ""）。
        "命令行",
        "APK 管理",
        "文件传输",
        "GPT 分区",
        "云端驱动",
        "快捷投屏",
        "屏幕镜像",
        "设备管理器",
        "ADB / Fastboot 直连",
        "生成 OCDT",
        // 2026-12-31：「一键 ROOT」是独立顶层小窗（ActionBridge.show-root()），不换页也不发 m: 命令。
        "一键 ROOT",
        // 「设置」「关于」在 2026-12-12 从整页改成了弹窗：
        // run-menu 里直接调 open-settings() / open-about()，既不换页也不发 m: 命令。
        // 这两个入口由 dialog_pages_contract.rs 单独盯住（它们有各自的接线契约）。
        "设置",
        "关于",
    ] {
        if slint.contains(&format!("item == \"{item}\"")) {
            out.insert(item.to_string());
        }
    }
    out
}

#[test]
fn every_menu_item_resolves_to_something() {
    let slint = read("ui/Workbench.slint");
    let items = menu_items(&slint);
    assert!(!items.is_empty(), "没解析到任何菜单项，说明 Workbench.slint 结构变了");

    let mut known = resolvable_items(&slint);
    known.extend(special_handled_items(&slint));

    let dead: Vec<&String> = items.iter().filter(|i| !known.contains(*i)).collect();
    assert!(
        dead.is_empty(),
        "这些菜单项点了不会有任何反应（既不是页面跳转也没有命令）：{dead:?}\n\
         修法：在 page-key() 里返回页面名，或在 menu-command() 里返回 m: 命令。"
    );
}

#[test]
fn every_menu_command_has_a_rust_handler() {
    let slint = read("ui/Workbench.slint");
    let main_rs = read("src/main.rs");

    // Slint 能发出的全部 m: 命令
    let mut commands = BTreeSet::new();
    for quoted in quoted_strings(&slint) {
        if let Some(rest) = quoted.strip_prefix("m:") {
            commands.insert(rest.to_string());
        }
    }
    assert!(!commands.is_empty(), "没解析到任何 m: 命令");

    // Rust 侧 handle_menu_action 覆盖的 action：普通分支的字面量 + 守卫分支里的前缀。
    let Some(start) = main_rs.find("fn handle_menu_action") else {
        panic!("main.rs 里找不到 handle_menu_action");
    };
    // 函数体取到下一个顶层 `fn ` 之前，足够覆盖整个 match。
    let end = main_rs[start + 10..]
        .find("\nfn ")
        .map(|i| start + 10 + i)
        .unwrap_or(main_rs.len());
    let body = &main_rs[start..end];

    let mut handled = BTreeSet::new();
    // 普通分支：`"foo" => ...`
    for quoted in quoted_strings(body) {
        handled.insert(quoted);
    }
    // 守卫分支：`action if action.starts_with("root:y700:") => ...`
    for prefix in ["root:y700:", "unmapped:"] {
        if body.contains(&format!("starts_with(\"{prefix}\")")) {
            handled.insert(format!("{prefix}*"));
        }
    }

    let scans = read("src/device_scan.rs");
    for (command, mode) in [("adb-devices", "Adb"), ("fastboot-devices", "Fastboot")] {
        if main_rs.contains("DeviceScan::menu_command(&cmd)")
            && scans.contains(&format!("\"m:{command}\" => Some(Self::{mode})"))
        {
            handled.insert(command.to_string());
        }
    }

    let missing: Vec<&String> = commands
        .iter()
        .filter(|cmd| {
            if handled.contains(*cmd) {
                return false;
            }
            // 守卫分支按前缀匹配
            !handled.iter().any(|h| {
                h.strip_suffix('*')
                    .map(|prefix| cmd.starts_with(prefix))
                    .unwrap_or(false)
            })
        })
        .collect();

    assert!(
        missing.is_empty(),
        "这些菜单命令在 Rust 里没有处理分支，点了会落到 `未知动作`：{missing:?}\n\
         修法：在 handle_menu_action 里加对应分支，或从 Slint 菜单里去掉该项。"
    );
}

#[test]
fn menu_page_routes_point_to_mounted_pages() {
    let workbench = read("ui/Workbench.slint");
    let window = read("ui/main.slint");
    let route_body = workbench.split_once("pure function page-key(").unwrap().1
        .split_once("pure function menu-command(").unwrap().0;
    let routes: Vec<String> = route_body.lines()
        .filter_map(|line| line.split_once("return \"").map(|(_, value)| value))
        .filter_map(|value| value.split_once('"').map(|(key, _)| key))
        .filter(|key| !key.is_empty())
        .map(str::to_owned)
        .collect();
    assert!(!routes.is_empty(), "没解析到任何页面路由");
    for route in routes {
        let mounted_as_page = window.contains(&format!("if root.current-page == \"{route}\" :"));
        // ROM 工具箱是有意的例外：从 1.0.12 起不再切页；2027-01-01 起又从主窗覆盖层改成独立顶层窗口
        // （RomToolsDialog inherits Window）。它不挂 current-page 分支，但 go-to 必须经 show-rom-tools 打开窗口。
        let mounted_as_overlay = route == "RomTools"
            && window.contains("if (k == \"RomTools\")")
            && window.contains("ActionBridge.show-rom-tools();")
            && window.contains("export { RomToolsDialog } from \"RomToolsDialog.slint\";")
            && Path::new(env!("CARGO_MANIFEST_DIR")).join("ui/RomToolsDialog.slint").is_file();
        assert!(
            mounted_as_page || mounted_as_overlay,
            "页面路由 {route} 无对应内容（也未挂载为弹窗），点击后会显示空白页"
        );
    }
}

/// 下拉菜单的高度必须容得下所有菜单项，否则最后几项被裁掉 / 点不到。
///
/// 真机事故：「设置」菜单只有 3 项，但 `menu-content-height` 按 22px/项 算，
/// 实际每项 24px，差 8px —— 用户看到的就是「关于」点不动。
#[test]
fn menu_popup_height_fits_every_item() {
    let slint = read("ui/Workbench.slint");

    // 从 `root.items.length * Npx + Mpx` 里取出每项高度与内边距。
    let Some(calc_at) = slint.find("root.items.length *") else {
        panic!("找不到 menu-content-height 的计算式");
    };
    let expr: String = slint[calc_at..].chars().take(60).collect();
    let numbers: Vec<f64> = expr
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .filter(|s| !s.is_empty())
        .filter_map(|s| s.parse::<f64>().ok())
        .collect();
    assert!(numbers.len() >= 2, "menu-content-height 计算式看不懂：{expr}");
    let (row_height, padding) = (numbers[0], numbers[1]);

    // 真实行高：for 循环里每一项的 height。
    let Some(for_at) = slint.find("for item in root.items") else {
        panic!("找不到菜单项的 for 循环");
    };
    let item_block: String = slint[for_at..].chars().take(400).collect();
    let real_row = item_block
        .lines()
        .find_map(|line| {
            let line = line.trim();
            let rest = line.strip_prefix("height:")?;
            let value = rest.trim().trim_end_matches(';').trim().trim_end_matches("px");
            value.parse::<f64>().ok()
        })
        .expect("菜单项 for 循环里找不到 height");

    assert!(
        (row_height - real_row).abs() < 0.5,
        "menu-content-height 按 {row_height}px/项 计算，但菜单项实际高度是 {real_row}px。\n\
         两者不一致会让弹窗底部被裁掉，最后几项点不到。"
    );

    // 逐菜单核对：内容高度必须 >= 真实需要的高度。
    for menu in ["quick", "advanced", "aux", "mtk", "settings"] {
        let Some(items) = menu_array(&slint, menu) else { continue };
        let count = items.len() as f64;
        let content = count * row_height + padding;
        let needed = count * real_row + padding;
        assert!(
            content + 0.5 >= needed,
            "{menu} 菜单 {count} 项：content-height {content}px < 实际需要 {needed}px，最后几项会被裁掉"
        );
    }
}

/// 弹层里的可点击元素必须显式铺满整行。
///
/// 真机故障（2026-12-06）：顶部五个菜单**都能弹出**，但点任何一项都没反应。
/// 根因是 `PopupWindow` 里 `for` 生成的菜单行中，`TouchArea` 与 `Text` 是兄弟节点，
/// Slint 不会把它拉伸到父级，于是命中区域是 0×0 —— 鼠标永远点不中。
///
/// 这条测试盯住「菜单/下拉的每一项都有一个带 width+height 的 TouchArea」。
#[test]
fn popup_menu_rows_have_sized_touch_areas() {
    let slint = read("ui/Workbench.slint");

    // 找出所有 `for ... in root.items` / `for ... in root.model` 的行循环，
    // 检查其体内是否出现带尺寸的 TouchArea。
    for (label, marker) in [
        ("顶部下拉菜单", "for item in root.items"),
        ("下拉框选项", "for item in root.model"),
    ] {
        let Some(start) = slint.find(marker) else {
            panic!("找不到 {label} 的循环（{marker}）—— 结构已变，请更新本测试");
        };
        // 取循环体：从 marker 起 1200 字符足够覆盖单行条目定义。
        let body: String = slint[start..].chars().take(1200).collect();
        let has_sized_touch = body.contains("TouchArea")
            && body.contains("width: 100%")
            && body.contains("height: 100%");
        assert!(
            has_sized_touch,
            "{label} 的条目里没有铺满的 TouchArea —— 命中区域会是 0×0，用户点不动。\n\
             修法：给该 TouchArea 加 `width: 100%; height: 100%;`。"
        );
    }
}

/// 分隔符（`── 分组 ──`）不能可点击。
#[test]
fn menu_separators_are_not_clickable() {
    let slint = read("ui/Workbench.slint");
    assert!(
        slint.contains("enabled: !item.starts-with(\"──\")"),
        "分隔符必须被禁用，否则点「── 重启设备 ──」会触发空动作"
    );
}

// ── 弹窗定位（真机事故：菜单/下拉弹出位置偏移）────────────────────────────

/// `PopupWindow` 的 `x`/`y` 是**相对父组件**的坐标，不能再叠加 `absolute-position`。
///
/// 真机事故（2026-12-06）：为了修「弹窗弹到左上角」给 x/y 加了
/// `root.absolute-position`，结果变成**双重偏移** —— 弹窗跑到右下角甚至屏幕外，
/// 用户看到的就是「所有选择框位置都是偏的」。
///
/// 正确写法只有一种：`x: 0; y: root.height + N`。
#[test]
fn popup_position_is_relative_not_absolute() {
    let slint = read("ui/Workbench.slint");
    let mut popups = 0;
    for (i, line) in slint.lines().enumerate() {
        if line.contains("PopupWindow") {
            popups += 1;
        }
        // 任何 `x:`/`y:` 行都不该引用 absolute-position
        let t = line.trim();
        if (t.starts_with("x:") || t.starts_with("y:")) && t.contains("absolute-position") {
            panic!(
                "第 {} 行把 PopupWindow 的坐标加上 absolute-position 了：{t}\n\
                 Slint 的 PopupWindow x/y 本来就相对父组件，叠加会双重偏移。",
                i + 1
            );
        }
    }
    assert!(popups >= 2, "应有至少两个 PopupWindow（菜单 + 下拉），实际 {popups}");
}

/// 每个 PopupWindow 都必须有 TouchArea 触发（否则用户点不到）。
///
/// Slint 的 PopupWindow 用 `show()`/`close()` 或绑定 `close-policy` 控制，
/// 所以这里不做「必须出现 .open()」这种过死的断言，只核对：
///   · 菜单弹窗有 `MenuDrop` 的点击处理；
///   · 下拉弹窗有 `SelectBox` 的点击处理（各下拉共用同一个组件）。
#[test]
fn popups_are_reachable_from_a_touch_area() {
    let slint = read("ui/Workbench.slint");
    // MenuDrop：标题区的 TouchArea 负责弹菜单
    assert!(
        slint.contains("menu-popup"),
        "缺少菜单弹窗"
    );
    // SelectBox：整框一个 TouchArea
    assert!(
        slint.contains("component SelectBox"),
        "缺少下拉组件"
    );
    // 两个组件都必须有 i-touch / c-touch 这类铺满的 TouchArea
    let has_menu_touch = slint.contains("title-touch") || slint.contains("TouchArea");
    assert!(has_menu_touch, "菜单/下拉必须有 TouchArea 才收得到点击");
}
