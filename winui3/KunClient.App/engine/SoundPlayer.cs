// ─────────────────────────────────────────────────────────────────────────────
//  SoundPlayer —— 刷机成功提示音（chime.wav）
//    · 复制自 Qt 版 resources/sounds/chime.wav（winmm 直播的等价物）
//    · WinUI 3：Windows.Media.Playback.MediaPlayer，absolute file:// URI
//    · 静默失败（无外放设备/音频服务停掉时不会崩）
//    · 受设置 sound/flash 控制（默认开）
// ─────────────────────────────────────────────────────────────────────────────
using System;
using Windows.Media.Core;
using Windows.Media.Playback;

namespace KunClient.WinUI.Engine;

internal static class SoundPlayer
{
    public static void PlayFlashSuccessIfEnabled()
    {
        if (!SettingsStore.GetFlashSound()) return;
        try
        {
            string path = System.IO.Path.Combine(AppContext.BaseDirectory, "Assets", "sounds", "chime.wav");
            var player = new MediaPlayer();
            player.Source = MediaSource.CreateFromUri(new Uri(path));
            player.Volume = 0.9;
            player.Play();
            // 播放完由 GC 回收 player（MediaPlayer 停在作用域外也能完成一次短 chime）
        }
        catch { /* 音频环境不可用时静默 */ }
    }
}
