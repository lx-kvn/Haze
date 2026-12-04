param([string]$Name = "A", [int]$X = 200, [int]$Y = 150, [switch]$ModalForm, [switch]$Sound)
# Haze 實測用的測試視窗（Windows Forms）。內容是假的機密資料，拿來代替使用者的程式。
# 有時鐘（看霧化底圖是不是靜態的）、「5 秒後自己叫出來」（測守衛）、「5 秒後跳對話框」（測對話框也要藏）、
# 關閉時會問一下（測「解鎖後關閉」）。
#
# 用法（PowerShell 7）：
#   Start-Process pwsh -WindowStyle Minimized -ArgumentList "-NoProfile","-File","tools/test-window.ps1","-Name","A","-X","200","-Y","150"
#
# 注意：
# - 不要用 -WindowStyle Hidden 開：第一個顯示的視窗會吃到「隱藏」，測試視窗就看不到了。
# - 工作列上的 PowerShell 視窗是它背後的程式，關掉測試視窗就跟著不見。
# - 這是不懂螢幕縮放的舊式程式，剛好拿來測 DPI 相關的問題（見 ADR-0002）。
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
[System.Windows.Forms.Application]::EnableVisualStyles()

$f = New-Object Windows.Forms.Form
$f.Text = "Haze 測試視窗 $Name"
$f.StartPosition = "Manual"; $f.Location = New-Object Drawing.Point($X, $Y)
$f.Size = New-Object Drawing.Size(720, 480)
$f.BackColor = if ($Name -eq "A") { [Drawing.Color]::FromArgb(255, 214, 102) } else { [Drawing.Color]::FromArgb(120, 200, 255) }

$big = New-Object Windows.Forms.Label
$big.Text = "機密內容 $Name：帳號 test-$Name / 餘額 123,456"
$big.Font = New-Object Drawing.Font("Microsoft JhengHei UI", 20, [Drawing.FontStyle]::Bold)
$big.AutoSize = $true; $big.Location = New-Object Drawing.Point(24, 24)
$f.Controls.Add($big)

$clock = New-Object Windows.Forms.Label
$clock.Font = New-Object Drawing.Font("Consolas", 28); $clock.AutoSize = $true
$clock.Location = New-Object Drawing.Point(24, 90)
$f.Controls.Add($clock)
$t = New-Object Windows.Forms.Timer; $t.Interval = 500
$t.Add_Tick({ $clock.Text = (Get-Date).ToString("HH:mm:ss") }); $t.Start()

$box = New-Object Windows.Forms.TextBox
$box.Multiline = $true; $box.Size = New-Object Drawing.Size(400, 120)
$box.Location = New-Object Drawing.Point(24, 160); $box.Text = "可以在這裡打字，解鎖後確認內容還在。"
$f.Controls.Add($box)

function New-Btn($text, $y, $action) {
    $b = New-Object Windows.Forms.Button
    $b.Text = $text; $b.Size = New-Object Drawing.Size(240, 40)
    $b.Location = New-Object Drawing.Point(450, $y); $b.Add_Click($action); $f.Controls.Add($b)
}
# 測守衛：程式自己把視窗叫出來（ADR-0002）
New-Btn "5 秒後自己叫出來" 160 {
    $d = New-Object Windows.Forms.Timer; $d.Interval = 5000
    $d.Add_Tick({ $this.Stop(); $f.Show(); $f.WindowState = "Normal"; $f.Activate() }.GetNewClosure()); $d.Start()
}
# 測對話框：鎖住期間跳出來的對話框也要藏（ADR-0002 最後一點）
New-Btn "5 秒後跳對話框" 210 {
    $d = New-Object Windows.Forms.Timer; $d.Interval = 5000
    $d.Add_Tick({ $this.Stop(); [void][Windows.Forms.MessageBox]::Show($f, "這是 $Name 的對話框，鎖住時不該看得到", "測試對話框") }.GetNewClosure()); $d.Start()
}
# 測「解鎖後關閉」：真視窗收到關閉要求時先問一下
$f.Add_FormClosing({
    $r = [Windows.Forms.MessageBox]::Show($f, "要關閉測試視窗 $Name 嗎？", "確認", "YesNo")
    if ($r -ne "Yes") { $_.Cancel = $true }
})

# 照用法用 -WindowStyle Minimized 開時，「縮小」會套到第一個顯示的視窗，也就是這個測試視窗本身，
# 不是背後的主控台（2026-12-04 實驗 10 踩到）。顯示後強制回到一般大小。
$f.Add_Shown({ $f.WindowState = "Normal" })

# -Sound：一直重複播系統音效，測上鎖靜音、解鎖恢復聲音（ADR-0005）
if ($Sound) { (New-Object System.Media.SoundPlayer "$env:WINDIR\Media\Alarm01.wav").PlayLooping() }

# 預設像一般程式那樣開（Application.Run）：被 Haze 藏起來不會有任何反應。
# 加 -ModalForm 改用 ShowDialog：這種窗口被外部藏起來時，WinForms 會自己當成要關閉、
# 觸發上面那個「要關閉嗎？」（2026-12-02 實測；用自己寫的小窗口確認過，Application.Run 不會）。
# 拿來測「程式在被藏起來時自己跳對話框」的情境，藏的那一瞬間守衛會讓它閃零點幾秒。
if ($ModalForm) { [void]$f.ShowDialog() } else { [System.Windows.Forms.Application]::Run($f) }
