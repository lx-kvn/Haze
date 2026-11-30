using System;
using System.Windows.Interop;
using System.Windows.Media;

namespace HazeExp03;

public partial class App : System.Windows.Application
{
    public App()
    {
        // 設 HAZE_WPF_SOFTWARE=1 就改用純 CPU 繪圖，跟 Slint 的 software 模式公平比較
        if (Environment.GetEnvironmentVariable("HAZE_WPF_SOFTWARE") == "1")
            RenderOptions.ProcessRenderMode = RenderMode.SoftwareOnly;
    }
}
