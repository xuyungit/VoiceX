# Driven by the ignored Rust test. All mutations are local to this form.
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms
$form = New-Object System.Windows.Forms.Form
$form.Text = 'VoiceX post-edit fixture'
$form.Width = 440
$form.Height = 160
$editor = if ($env:VOICEX_FIXTURE_KIND -eq 'rich') {
    New-Object System.Windows.Forms.RichTextBox
} else {
    New-Object System.Windows.Forms.TextBox
}
$editor.Dock = 'Top'
$editor.Text = 'left right'
$editor.Select(5, 0)
$form.Controls.Add($editor)
$secure = New-Object System.Windows.Forms.TextBox
$secure.UseSystemPasswordChar = $true
$secure.Dock = 'Bottom'
$form.Controls.Add($secure)
$timer = New-Object System.Windows.Forms.Timer
$timer.Interval = 20
$elapsed = New-Object System.Diagnostics.Stopwatch
$lifetime = [Diagnostics.Stopwatch]::StartNew()
$form.Add_Shown({
    $form.Activate()
    $null = $editor.Focus()
    $editor.Select(5, 0)
    [IO.File]::WriteAllText('ready', '')
    $timer.Start()
})
$timer.Add_Tick({
    if ([IO.File]::Exists('start') -and !$elapsed.IsRunning) {
        $editor.SelectedText = 'VoiceX A'
        $elapsed.Start()
    }
    if ($elapsed.ElapsedMilliseconds -ge 300 -and $editor.Text -eq 'left VoiceX Aright') {
        $editor.Select(12, 1)
        $editor.SelectedText = 'B'
    }
    if ($elapsed.ElapsedMilliseconds -ge 950 -and $editor.TextLength -gt 0) {
        $editor.Clear()
    }
    if ([IO.File]::Exists('switch') -and !$secure.Focused) {
        $null = $secure.Focus()
        [IO.File]::WriteAllText('switched', '')
    }
    if ([IO.File]::Exists('stop') -or $lifetime.ElapsedMilliseconds -gt 10000) {
        $form.Close()
    }
})
try { [Windows.Forms.Application]::Run($form) }
finally { $timer.Dispose(); $form.Dispose() }
