// ─────────────────────────────────────────────────────────────────────────────
//  ShortcutModel —— 快捷指令（纯逻辑，对齐 Qt ShortcutModel.{h,cpp}）
//    · 动作表（枚举 ↔ 中文名 ↔ 是否需要参数）三处共用一份口径
//    · 一行一条的自定义文本：`名称 | 标签1,标签2 | 动作1:参数1; 动作2:参数2`
//    · 执行器：注入 StepFn，失败即中止
// ─────────────────────────────────────────────────────────────────────────────
using System.Text;
using System.Collections.Generic;

namespace KunClient.WinUI.Engine;

public enum ShortcutAction { Connect, ReadGpt, BackupAll, FlashXml, VerifyChecksum, Reboot, Wait }

public sealed record ShortcutStep(ShortcutAction Action, string Parameter = "");
public sealed record Shortcut(string Name, IReadOnlyList<string> Tags, IReadOnlyList<ShortcutStep> Steps);
public sealed record ShortcutRunResult(bool Ok, int CompletedSteps, string FailedStep, string Error);

public static class ShortcutModel
{
    private static readonly IReadOnlyList<ShortcutAction> AllActions = new[]
    {
        ShortcutAction.Connect, ShortcutAction.ReadGpt, ShortcutAction.BackupAll,
        ShortcutAction.FlashXml, ShortcutAction.VerifyChecksum, ShortcutAction.Reboot, ShortcutAction.Wait,
    };

    public static IReadOnlyList<ShortcutAction> AllShortcutActions() => AllActions;

    public static string ActionName(ShortcutAction action) => action switch
    {
        ShortcutAction.Connect => "连接设备",
        ShortcutAction.ReadGpt => "读取 GPT",
        ShortcutAction.BackupAll => "回读全部分区",
        ShortcutAction.FlashXml => "XML 刷机",
        ShortcutAction.VerifyChecksum => "校验文件摘要",
        ShortcutAction.Reboot => "重启设备",
        ShortcutAction.Wait => "等待",
        _ => "",
    };

    public static bool ActionFromName(string name, out ShortcutAction action)
    {
        string trimmed = (name ?? "").Trim();
        foreach (ShortcutAction a in AllActions)
        {
            if (string.Equals(ActionName(a), trimmed, StringComparison.OrdinalIgnoreCase))
            {
                action = a;
                return true;
            }
        }
        action = default;
        return false;
    }

    public static bool NeedsParameter(ShortcutAction action)
        => action is ShortcutAction.BackupAll or ShortcutAction.FlashXml or ShortcutAction.VerifyChecksum or ShortcutAction.Reboot or ShortcutAction.Wait;

    public static string ParameterHint(ShortcutAction action) => action switch
    {
        ShortcutAction.BackupAll => "输出目录",
        ShortcutAction.FlashXml => "XML 路径",
        ShortcutAction.VerifyChecksum => "文件路径",
        ShortcutAction.Reboot => "system / edl",
        ShortcutAction.Wait => "秒数",
        _ => "",
    };

    // ── 序列化（一行一条，名|标签,标签|动作:参数; 动作:参数） ─────────────

    public static string Format(Shortcut s)
    {
        var sb = new StringBuilder();
        sb.Append(Escape(s.Name, "|;:"));
        if (s.Tags.Count > 0)
        {
            sb.Append(" | ");
            sb.Append(string.Join(",", s.Tags.Select(t => Escape(t, "|;:,"))));
        }
        sb.Append(" | ");
        sb.Append(string.Join("; ", s.Steps.Select(StepText)));
        return sb.ToString();
    }

    public static IEnumerable<string> FormatList(IEnumerable<Shortcut> shortcuts, string title = "快捷指令")
    {
        yield return title;
        yield return new string('-', title.Length);
        foreach (Shortcut s in shortcuts)
        {
            yield return "";
            yield return $"# {s.Name}" + (s.Tags.Count > 0 ? $"  [{string.Join(",", s.Tags)}]" : "");
            foreach (string line in DescribePlan(s)) yield return "  " + line;
            yield return "  -> " + Format(s);
        }
        yield return "";
    }

    public static bool TryParse(string line, out Shortcut? outShortcut)
    {
        outShortcut = null;
        if (string.IsNullOrWhiteSpace(line)) return false;

        int firstPipe = line.IndexOf('|');
        if (firstPipe < 0) return false;
        string name = Unescape(line[..firstPipe].Trim());

        string afterFirst = line[(firstPipe + 1)..];
        int secondPipe = afterFirst.IndexOf('|');
        if (secondPipe < 0)
        {
            // 没有标签段：name | steps
            string stepsText = afterFirst.Trim();
            return BuildFromSteps(name, Array.Empty<string>(), stepsText, out outShortcut);
        }

        string tagsRaw = afterFirst[..secondPipe].Trim();
        string stepsRaw = afterFirst[(secondPipe + 1)..].Trim();

        string[] tags = tagsRaw.Length == 0
            ? Array.Empty<string>()
            : tagsRaw.Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries)
                     .Select(Unescape)
                     .ToArray();

        return BuildFromSteps(name, tags, stepsRaw, out outShortcut);
    }

    private static bool BuildFromSteps(string name, string[] tags, string stepsText, out Shortcut? outShortcut)
    {
        outShortcut = null;
        var steps = new List<ShortcutStep>();
        foreach (string rawStep in stepsText.Split(';', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries))
        {
            string token = rawStep.Trim();
            if (token.Length == 0) continue;

            int colon = token.IndexOf(':');
            if (colon < 0)
            {
                if (!ActionFromName(token, out ShortcutAction a1) || !NeedsParameter(a1))
                {
                    if (!ActionFromName(token, out ShortcutAction a2)) return false;
                    steps.Add(new ShortcutStep(a2, ""));
                    continue;
                }
                return false;   // 需要参数却没给
            }
            string actionName = token[..colon].Trim();
            string parameter = token[(colon + 1)..].Trim();
            if (!ActionFromName(actionName, out ShortcutAction action)) return false;
            steps.Add(new ShortcutStep(action, Unescape(parameter)));
        }
        if (steps.Count == 0) return false;
        var tagList = tags.Where(t => t.Length > 0).ToList();
        outShortcut = new Shortcut(name, tagList, steps);
        return true;
    }

    public static Shortcut? ParseSingle(string line)
    {
        return TryParse(line, out Shortcut? s) ? s : null;
    }

    public static IReadOnlyList<Shortcut> ParseList(string text)
    {
        var result = new List<Shortcut>();
        foreach (string rawLine in (text ?? "").Split(new[] { '\r', '\n' }, StringSplitOptions.RemoveEmptyEntries))
        {
            string line = rawLine.Trim();
            if (line.Length == 0 || line.StartsWith('#')) continue;
            if (TryParse(line, out Shortcut? s) && s is not null) result.Add(s);
        }
        return result;
    }

    public static bool Validate(Shortcut shortcut, out string? error)
    {
        error = null;
        if (string.IsNullOrWhiteSpace(shortcut.Name)) { error = "名称不能为空"; return false; }
        if (shortcut.Steps.Count == 0) { error = "至少需要一个步骤"; return false; }
        return true;
    }

    public static IReadOnlyList<string> DescribePlan(Shortcut shortcut)
    {
        var lines = new List<string> { $"1. {ActionName(shortcut.Steps[0].Action)}{FormatParam(shortcut.Steps[0].Parameter)}" };
        for (int i = 1; i < shortcut.Steps.Count; i++)
            lines.Add($"{i + 1}. {ActionName(shortcut.Steps[i].Action)}{FormatParam(shortcut.Steps[i].Parameter)}");
        return lines;
    }

    private static string FormatParam(string parameter)
        => string.IsNullOrWhiteSpace(parameter) ? "" : " · " + parameter;

    // 执行器：同步（调用方负责 Async）
    public static ShortcutRunResult Run(Shortcut shortcut, Func<ShortcutStep, string?, string?> stepRunner)
    {
        int completed = 0;
        foreach (ShortcutStep step in shortcut.Steps)
        {
            string? error = stepRunner(step, DescribeStep(step));
            if (error is not null)
                return new ShortcutRunResult(false, completed, DescribeStep(step), error);
            completed++;
        }
        return new ShortcutRunResult(true, completed, "", "");
    }

    public static string DescribeStep(ShortcutStep step)
    {
        string baseName = ActionName(step.Action);
        return string.IsNullOrWhiteSpace(step.Parameter) ? baseName : baseName + " · " + step.Parameter;
    }

    // ── 转义 ─────────────────────────────────────────────────────────────

    private static string Escape(string text, string escapeChars)
    {
        var sb = new StringBuilder(text.Length + 8);
        foreach (char ch in text)
        {
            if (ch == '\r' || ch == '\n') { sb.Append(' '); continue; }
            if (ch == '%') { sb.Append("%25"); continue; }
            if (escapeChars.IndexOf(ch) >= 0) { sb.Append('%'); sb.Append(((int)ch).ToString("X2")); continue; }
            sb.Append(ch);
        }
        return sb.ToString();
    }

    private static string Unescape(string text)
    {
        var sb = new StringBuilder(text.Length);
        for (int i = 0; i < text.Length; i++)
        {
            char ch = text[i];
            if (ch == '%' && i + 2 < text.Length)
            {
                int hi = DecodeHex(text[i + 1]);
                int lo = DecodeHex(text[i + 2]);
                if (hi >= 0 && lo >= 0)
                {
                    int code = hi * 16 + lo;
                    if (code == 0x25) { sb.Append('%'); i += 2; continue; }
                    if (code == 0x7C) { sb.Append('|'); i += 2; continue; }
                    if (code == 0x3B) { sb.Append(';'); i += 2; continue; }
                    if (code == 0x3A) { sb.Append(':'); i += 2; continue; }
                    if (code == 0x2C) { sb.Append(','); i += 2; continue; }
                }
            }
            sb.Append(ch);
        }
        return sb.ToString();
    }

    private static int DecodeHex(char ch)
    {
        if (ch >= '0' && ch <= '9') return ch - '0';
        if (ch >= 'a' && ch <= 'f') return ch - 'a' + 10;
        if (ch >= 'A' && ch <= 'F') return ch - 'A' + 10;
        return -1;
    }

    private static string StepText(ShortcutStep step)
        => ActionName(step.Action) + (string.IsNullOrWhiteSpace(step.Parameter) ? "" : ":" + Escape(step.Parameter, ";:|"));
}
