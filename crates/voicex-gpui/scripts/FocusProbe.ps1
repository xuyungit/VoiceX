# Interactive, separate WinForms editor with synthetic text and system input.
param([string]$Tag="editor",[string]$Mode="--smoke --hidden")
$ErrorActionPreference="Stop"
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public class LabInput {
 [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
 [DllImport("user32.dll")] public static extern uint GetDpiForSystem();
 [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
 [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint p);
 public static uint ForegroundPID() {uint p; GetWindowThreadProcessId(GetForegroundWindow(),out p); return p;}
 [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr h);
 [DllImport("user32.dll")] public static extern void mouse_event(uint flags,uint x,uint y,uint delta,UIntPtr extra);
 [DllImport("user32.dll")] public static extern void keybd_event(byte key,byte scan,uint flags,UIntPtr extra);
}
'@
[void][LabInput]::SetThreadDpiAwarenessContext([IntPtr](-4))
$scale=[LabInput]::GetDpiForSystem()/96
$screen=[Windows.Forms.Screen]::PrimaryScreen.WorkingArea
$form=New-Object Windows.Forms.Form
$form.Text='VoiceX Lab - External editor'
$form.StartPosition='Manual'
$form.Width=[int](600*$scale)
$form.Height=[int](190*$scale)
$form.Left=[int]($screen.Left+($screen.Width-$form.Width)/2)
$form.Top=[int]($screen.Bottom-$form.Height)
$editor=New-Object Windows.Forms.TextBox
$editor.Multiline=$true
$editor.Dock='Fill'
$editor.Font=New-Object Drawing.Font('Consolas',12)
$editor.Text=(("VoiceX Lab / Synthetic editor sample for focus and click."+[Environment]::NewLine)*12)
$editor.Add_MouseDown({$script:clicks++})
$form.Controls.Add($editor)
$metadata = cargo metadata --locked --offline --no-deps --format-version 1 | ConvertFrom-Json
if ($LASTEXITCODE -ne 0) { throw 'Cannot locate Cargo target directory' }
$lab = Join-Path $metadata.target_directory 'VoiceX Lab\voicex-gpui.exe'
$live=$Mode.Contains('--live-test')
if ($live) {
  $sample=Start-Process $lab -ArgumentList $Mode -PassThru
  Start-Sleep -Milliseconds 1300
}
$form.Show()
[void][LabInput]::SetForegroundWindow($form.Handle)
[void]$editor.Focus()
$editor.Select(7,3)
$script:clicks=0
$original=[Windows.Forms.Cursor]::Position
$base=(Get-Location).Path
$file="$base\$Tag-editor.log"
"pid=$PID hwnd=$($form.Handle) scale=$scale screens=$([Windows.Forms.Screen]::AllScreens.Count) work=$screen" | Set-Content $file -Encoding utf8
function Wait-Editor([int]$Ms) {
  $timer=[Diagnostics.Stopwatch]::StartNew()
  while ($timer.ElapsedMilliseconds -lt $Ms){[Windows.Forms.Application]::DoEvents();Start-Sleep -Milliseconds 10}
}
function Test-Front {return ([LabInput]::GetForegroundWindow() -eq $form.Handle -and $editor.Focused)}
function Write-Probe($Phase){
 $frontPid=[LabInput]::ForegroundPID()
 $processName=(Get-Process -Id $frontPid -ErrorAction SilentlyContinue).ProcessName
 "$Phase pid=$frontPid name=$processName hwnd=$([LabInput]::GetForegroundWindow()) front=$(Test-Front) selection=$($editor.SelectionStart),$($editor.SelectionLength) clicks=$script:clicks elapsed=$($clock.ElapsedMilliseconds)"| Add-Content $file -Encoding utf8
}
function Send-ProbeKey($Key,$Flags){
 if ($live -and (Test-Front)) { [LabInput]::keybd_event($Key,0,$Flags,[UIntPtr]::Zero) }
}
function Send-ProbeClick($X){
 if (!(Test-Front)){return}
 $point=New-Object Drawing.Point([int]($screen.Left+$screen.Width/2+$X*$scale),[int]($screen.Bottom-44*$scale))
 [Windows.Forms.Cursor]::Position=$point
 Wait-Editor 30
 if ((Test-Front) -and $editor.RectangleToScreen($editor.ClientRectangle).Contains([Windows.Forms.Cursor]::Position)){
    [LabInput]::mouse_event(2,0,0,0,[UIntPtr]::Zero)
    [LabInput]::mouse_event(4,0,0,0,[UIntPtr]::Zero)
 }
}
Wait-Editor 250
$clock=[Diagnostics.Stopwatch]::StartNew()
Write-Probe "initial"
if (!$live) {
 $sample=Start-Process $lab -ArgumentList $Mode -PassThru
 Wait-Editor 1200
}
Write-Probe "after-startup"
if(!$sample.HasExited){
 Send-ProbeKey 119 0
 Wait-Editor 650
 Write-Probe "no-click"
 Send-ProbeClick 0
 Wait-Editor 220
 Write-Probe "solid"
 Send-ProbeClick 136
 Wait-Editor 220
 Write-Probe "edge"
 Send-ProbeKey 119 2
 Wait-Editor 850
 Write-Probe "released"
 Send-ProbeKey 119 0
 Wait-Editor 950
 Write-Probe "second"
 Send-ProbeKey 27 0
 Send-ProbeKey 27 2
 Wait-Editor 200
 Send-ProbeKey 119 2
 Wait-Editor 500
 Write-Probe "cancel"
 if(Test-Front){[Windows.Forms.Cursor]::Position=$original}
}
while (!$sample.HasExited){Wait-Editor 150}
Write-Probe "closed"
$form.Close()
$trace=Get-ChildItem "$env:LOCALAPPDATA\com.voicex.gpui-lab\trace-*-$($sample.Id).tsv"|Select-Object -First 1
Copy-Item $trace.FullName "$base\$Tag.tsv"
