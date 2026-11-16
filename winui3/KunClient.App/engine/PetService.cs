// ─────────────────────────────────────────────────────────────────────────────
//  PetService —— 阿鲲（状态栏宠物）的 XP / 等级 / 颜色 逻辑
//    · 每次刷写成功 +3 XP，每 25 XP 升一级（对齐 Qt PetWidget / AppSettings pet/xp）
//    · 体色按等级旋转：215° 灰蓝 → 每级 +37° 色相，饱和度/明度逐级走高
//    · 全部走 SettingsStore 持久化（pet/enabled, pet/xp）
// ─────────────────────────────────────────────────────────────────────────────
using System;

namespace KunClient.WinUI.Engine;

internal static class PetService
{
    public const int XpPerLevel = 25;
    public const int XpPerFlash = 3;

    public static int Xp => SettingsStore.GetPetXp();

    public static int Level => Xp / XpPerLevel + 1;

    public static int XpInLevel => Xp % XpPerLevel;

    public static int XpToNextLevel => XpPerLevel - XpInLevel;

    /// <summary>刷写/写入成功：蹭一口 XP。FlashHistory 记 ok 时调用。</summary>
    public static int AddXp(int amount)
    {
        if (amount <= 0) return Xp;
        int next = Xp + amount;
        SettingsStore.SetPetXp(next);
        return next;
    }

    /// <summary>戳一下自己玩：QPainter 的颜色逻辑（HSV 由 bodyColor 消费）。</summary>
    public static (byte H, byte S, byte V) BodyHsv()
    {
        int level = Level;
        int hue = (215 + (level - 1) * 37) % 360;
        int sat = Math.Min(150 + (level - 1) * 18, 235);
        int val = Math.Min(185 + (level - 1) * 14, 245);
        return ((byte)hue, (byte)sat, (byte)val);
    }

    private static readonly string[] Quips =
    {
        "阿鲲已刷过了",
        "每天都要刷",
        "9008 等你进组",
        "成功率高才帅",
        "GPT 也是我的奶妈",
    };

    /// <summary>戳一戳它说话（输出从界面层决定字体/时机）。</summary>
    public static string RandomQuip() => Quips[Random.Shared.Next(Quips.Length)];
}
