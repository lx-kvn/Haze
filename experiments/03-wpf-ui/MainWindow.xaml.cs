// 實驗 03：跟實驗 02 一樣的假解鎖畫面，改用 C# + WPF 做，用來比較。
// 底圖產生和模糊的演算法跟實驗 02 的 Rust 版一模一樣。
using System;
using System.Diagnostics;
using System.IO;
using System.Windows;
using System.Windows.Input;
using System.Windows.Media;
using System.Windows.Media.Imaging;

namespace HazeExp03;

public partial class MainWindow : Window
{
    const int W = 1920, H = 1080;

    public MainWindow()
    {
        InitializeComponent();

        var px = FakeWindowSnapshot();
        var sw = Stopwatch.StartNew();
        WhiteOverlay(px, 0.35f);
        GaussianLikeBlur(px, 12);
        Log($"blur_1920x1080_ms={sw.Elapsed.TotalMilliseconds:F1}");

        var bmp = BitmapSource.Create(W, H, 96, 96, PixelFormats.Bgra32, null, px, W * 4);
        bmp.Freeze();
        Backdrop.Source = bmp;
    }

    void OnContentRendered(object? sender, EventArgs e)
    {
        var since = DateTime.Now - Process.GetCurrentProcess().StartTime;
        Log($"first_frame_since_process_start_ms={since.TotalMilliseconds:F1}");
    }

    static void Log(string line)
    {
        var path = Environment.GetEnvironmentVariable("HAZE_LOG");
        if (!string.IsNullOrEmpty(path)) File.AppendAllText(path, line + Environment.NewLine);
    }

    void OnPwKeyDown(object sender, KeyEventArgs e) { if (e.Key == Key.Enter) Check(); }
    void OnUnlock(object sender, RoutedEventArgs e) => Check();
    void OnHello(object sender, RoutedEventArgs e) => Status.Text = "（實驗 03 還沒接 Windows Hello）";
    void Check() => Status.Text = Pw.Password == "haze" ? "密碼正確（實驗用）" : "密碼錯誤";

    // ---- 底圖：漸層 + 像文字的色條（BGRA） ----
    static byte[] FakeWindowSnapshot()
    {
        var px = new byte[W * H * 4];
        for (int y = 0; y < H; y++)
            for (int x = 0; x < W; x++)
            {
                int i = (y * W + x) * 4;
                px[i] = 180; px[i + 1] = (byte)(y * 255 / H); px[i + 2] = (byte)(x * 255 / W); px[i + 3] = 255;
            }
        uint seed = 12345;
        uint Rnd() { seed ^= seed << 13; seed ^= seed >> 17; seed ^= seed << 5; return seed; }
        for (int line = 0; line < 40; line++)
        {
            int y0 = 60 + line * 24, x = 80;
            while (x < W - 200)
            {
                int w = 20 + (int)(Rnd() % 90);
                byte r = (byte)(Rnd() % 255);
                for (int y = y0; y < y0 + 14; y++)
                    for (int xx = x; xx < Math.Min(x + w, W); xx++)
                    {
                        int i = (y * W + xx) * 4;
                        px[i] = 30; px[i + 1] = 30; px[i + 2] = r;
                    }
                x += w + 12;
            }
        }
        return px;
    }

    static void WhiteOverlay(byte[] px, float a)
    {
        for (int i = 0; i < px.Length; i += 4)
            for (int c = 0; c < 3; c++)
                px[i + c] = (byte)(px[i + c] * (1 - a) + 255 * a);
    }

    // 三次方框模糊（近似高斯）：水平三次、垂直三次
    static void GaussianLikeBlur(byte[] px, int r)
    {
        var tmp = new byte[px.Length];
        for (int k = 0; k < 3; k++) { BoxPass(px, tmp, r, H, W, W * 4, 4); (px, tmp) = (tmp, px); }
        for (int k = 0; k < 3; k++) { BoxPass(px, tmp, r, W, H, 4, W * 4); (px, tmp) = (tmp, px); }
        // 做了 6 次（偶數）交換，結果剛好回到原本的陣列
    }

    // lines 條線，每條 len 個像素；lineStride / step 是位元組間距
    static void BoxPass(byte[] src, byte[] dst, int r, int lines, int len, int lineStride, int step)
    {
        int win = 2 * r + 1;
        for (int l = 0; l < lines; l++)
        {
            int baseIdx = l * lineStride;
            int a0 = 0, a1 = 0, a2 = 0;
            for (int i = 0; i <= 2 * r; i++)
            {
                int p = baseIdx + Math.Min(Math.Max(i - r, 0), len - 1) * step;
                a0 += src[p]; a1 += src[p + 1]; a2 += src[p + 2];
            }
            for (int x = 0; x < len; x++)
            {
                int o = baseIdx + x * step;
                dst[o] = (byte)(a0 / win); dst[o + 1] = (byte)(a1 / win); dst[o + 2] = (byte)(a2 / win); dst[o + 3] = 255;
                int add = baseIdx + Math.Min(x + r + 1, len - 1) * step;
                int sub = baseIdx + Math.Max(x - r, 0) * step;
                a0 += src[add] - src[sub]; a1 += src[add + 1] - src[sub + 1]; a2 += src[add + 2] - src[sub + 2];
            }
        }
    }
}
