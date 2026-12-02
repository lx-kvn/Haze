# 開一個 WPF 測試視窗（內容是假的），用來重現「WPF 視窗藏不起來」。
# 用法：pwsh -File tools/test-wpf-window.ps1 [-PerPixel]
#   -PerPixel：開 AllowsTransparency（無邊框、自己管透明的那種 WPF 視窗）
param([switch]$PerPixel)

Add-Type -AssemblyName PresentationFramework

$w = [System.Windows.Window]::new()
$w.Title = 'Haze 測試 WPF'
$w.Width = 500
$w.Height = 350
$w.Left = 200
$w.Top = 150
if ($PerPixel) {
    $w.WindowStyle = 'None'
    $w.AllowsTransparency = $true
}
$t = [System.Windows.Controls.TextBlock]::new()
$t.Text = '假的機密內容（WPF）'
$t.FontSize = 28
$t.Margin = '24'
$w.Content = $t
$null = $w.ShowDialog()
