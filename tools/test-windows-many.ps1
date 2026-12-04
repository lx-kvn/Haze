param([int]$Count = 30, [int]$W = 240, [int]$H = 150)
# 一次開很多個測試視窗（同一個程式），給「鎖幾十個再一次全部解開」用（實驗 11，examples/stress_many.rs）。
# 標題是「Haze 測試視窗 M001」這種，內容是假資料，排成格子（放不下就疊在一起）。
# 跟 test-window.ps1 不一樣：關閉時不問、沒有按鈕；全部關掉程式才結束。
#
# 用法（PowerShell 7）：
#   Start-Process pwsh -ArgumentList "-NoProfile","-File","tools/test-windows-many.ps1","-Count","30"
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()

$area = [System.Windows.Forms.Screen]::PrimaryScreen.WorkingArea
$stepX = [Math]::Max(60, [int]($W * 0.75)); $stepY = [Math]::Max(40, [int]($H * 0.75))
$cols = [Math]::Max(1, [int][Math]::Floor(($area.Width - $W) / $stepX) + 1)
$rows = [Math]::Max(1, [int][Math]::Floor(($area.Height - $H) / $stepY) + 1)

$ctx = New-Object Windows.Forms.ApplicationContext
$script:open = 0
$labels = New-Object System.Collections.ArrayList
for ($i = 1; $i -le $Count; $i++) {
    $n = $i - 1
    $layer = [int][Math]::Floor($n / ($cols * $rows))
    $c = $n % $cols; $r = [int][Math]::Floor(($n % ($cols * $rows)) / $cols)
    $f = New-Object Windows.Forms.Form
    $f.Text = "Haze 測試視窗 M{0:D3}" -f $i
    $f.StartPosition = "Manual"
    $f.Location = New-Object Drawing.Point(($area.X + $c * $stepX + $layer * 18), ($area.Y + $r * $stepY + $layer * 18))
    $f.Size = New-Object Drawing.Size($W, $H)
    $f.BackColor = [Drawing.Color]::FromArgb(255, (80 + ($i * 53) % 170), (80 + ($i * 97) % 170), (80 + ($i * 31) % 170))
    $l = New-Object Windows.Forms.Label
    $l.Font = New-Object Drawing.Font("Consolas", 14); $l.AutoSize = $true
    $l.Location = New-Object Drawing.Point(10, 10)
    $f.Controls.Add($l); [void]$labels.Add(@($l, $i))
    $f.Add_FormClosed({ $script:open--; if ($script:open -le 0) { $ctx.ExitThread() } })
    $script:open++
    $f.Show()
}
# 每秒更新時鐘：鎖住期間內容會變，解鎖後看得出是活的
$t = New-Object Windows.Forms.Timer; $t.Interval = 1000
$t.Add_Tick({ $now = (Get-Date).ToString("HH:mm:ss"); foreach ($p in $labels) { $p[0].Text = "M{0:D3}  {1}" -f $p[1], $now } })
$t.Start()
[System.Windows.Forms.Application]::Run($ctx)
