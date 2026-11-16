// ─────────────────────────────────────────────────────────────────────────────
//  PetSprite —— 阿鲲（状态栏宠物）
//    · 体色随等级 HSV 旋转（灰蓝 → 每等级 +37°）
//    · 每次刷写成功 +3 XP；25 XP 升一级（持久化 pet/xp 见 PetService）
//    · 120ms 一次 tick：呼吸 / 眨眼 / 戳戳跳 / 爱心 / 「Lv.N」文字
//    · 点它弹随机台词
// ─────────────────────────────────────────────────────────────────────────────
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;
using Windows.UI;
using KunClient.WinUI.Engine;

namespace KunClient.WinUI.Views;

public sealed partial class PetSprite : UserControl
{
    private static readonly Color BodyInk = Color.FromArgb(0xFF, 0x24, 0x1F, 0x2E);

    private readonly DispatcherTimer _tick;
    private double _phase;
    private long _heartStartMs = -1;
    private long _pokeStartMs = -1;
    private long _pokeUntilMs;
    private int _lastKnownXp = -1;
    private int _pollCounter;

    public PetSprite()
    {
        InitializeComponent();
        _tick = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(120) };
        _tick.Tick += (_, _) => OnTick();
        _tick.Start();

        Loaded += (_, _) =>
        {
            ApplyFromSettings();
            RefreshTooltip();
        };
        PointerPressed += (_, _) => Poke();
    }

    /// <summary>显示/隐藏随设置（pet/enabled）即时生效。</summary>
    public void ApplyFromSettings()
        => Visibility = SettingsStore.GetPetEnabled() ? Visibility.Visible : Visibility.Collapsed;

    private static long NowMs() => DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();

    private void OnTick()
    {
        _phase += 0.22;
        _pollCounter++;
        if (_pollCounter >= 8)                 // 约 1 秒一次 XP 轮询
        {
            _pollCounter = 0;
            int xp = PetService.Xp;
            if (xp != _lastKnownXp)
            {
                if (_lastKnownXp >= 0 && xp > _lastKnownXp) _heartStartMs = NowMs();
                _lastKnownXp = xp;
                RefreshTooltip();
                LevelText.Text = $"Lv.{PetService.Level}";
            }
        }

        double breath = Math.Sin(_phase) * 0.9;
        double bounce = ComputeBounce();
        double scale = 1.0 + (breath * 0.6) / 7.6;

        var (H, S, V) = PetService.BodyHsv();
        Color body = Hsv(H, S, V);
        var bodyBrush = new SolidColorBrush(body);
        var edgeBrush = new SolidColorBrush(Hsv(H, S, (byte)Math.Max(0, V - 55)));

        // 整体变换：呼吸缩放 + 戳戳跳 + 爱心上浮
        BodyTransform.ScaleX = scale;
        BodyTransform.ScaleY = scale;
        BodyTransform.TranslateY = bounce;

        // 体色 = 身体（耳朵共享同色）
        EarL.Fill = bodyBrush; EarL.Stroke = edgeBrush;
        EarR.Fill = bodyBrush; EarR.Stroke = edgeBrush;
        BodyEllipse.Fill = bodyBrush; BodyEllipse.Stroke = edgeBrush;

        // 眼睛 / 眨眼
        bool blink = (Math.Floor(_phase / 3.4) % 7) == 0 && (_phase % 3.4) < 0.45;
        EyesOpenLayer.Visibility = blink ? Visibility.Collapsed : Visibility.Visible;
        EyesBlinkLayer.Visibility = blink ? Visibility.Visible : Visibility.Collapsed;

        // 爱心：透明度随年龄衰减，位置整体上移
        long age = _heartStartMs < 0 ? long.MaxValue : NowMs() - _heartStartMs;
        double t = Math.Clamp(age / 900.0, 0, 1.0);
        double alpha = 1.0 - t;
        double rise = t * 9.0;
        Heart1.Opacity = alpha;
        Heart1.RenderTransform = new TranslateTransform { Y = -rise };
        Heart2.Opacity = alpha;
        Heart2.RenderTransform = new TranslateTransform { Y = -rise - 1.6 };
        Heart3.Opacity = alpha;
        Heart3.RenderTransform = new TranslateTransform { Y = -rise - 1.6 };
    }

    private double ComputeBounce()
    {
        double now = NowMs();
        double start = -1, dur = 650;
        if (now < _pokeUntilMs) { start = _pokeStartMs; dur = 650; }
        else if (_heartStartMs > 0 && now - _heartStartMs < 900) { start = _heartStartMs; dur = 900; }
        if (start < 0) return 0;
        double t = Math.Clamp((now - start) / dur, 0, 1.0);
        return -5.0 * Math.Sin(t * Math.PI * 2) * (1 - t * 0.4);
    }

    private void Poke()
    {
        long now = NowMs();
        _pokeStartMs = now;
        _pokeUntilMs = now + 650;
        _heartStartMs = now;
        ToolTipService.SetToolTip(this, PetService.RandomQuip());
    }

    private void RefreshTooltip()
        => ToolTipService.SetToolTip(this,
            $"阿鲲 · Lv.{PetService.Level}\n经验 {PetService.XpInLevel}/{PetService.XpPerLevel}，距下一级还差 {PetService.XpToNextLevel} XP\n每次刷写成功喂一口（+3 XP）");

    private static Color Hsv(double h, double s, double v)
    {
        double sf = s / 255.0, vf = v / 255.0;
        double c = vf * sf, x = c * (1 - Math.Abs((h / 60.0) % 2 - 1)), m = vf - c;
        (double r, double g, double b) = ((int)(h / 60.0)) switch
        {
            0 => (c, x, 0.0),
            1 => (x, c, 0.0),
            2 => (0.0, c, x),
            3 => (0.0, x, c),
            4 => (x, 0.0, c),
            _ => (c, 0.0, x),
        };
        return Color.FromArgb(0xFF,
            (byte)Math.Round((r + m) * 255),
            (byte)Math.Round((g + m) * 255),
            (byte)Math.Round((b + m) * 255));
    }
}
