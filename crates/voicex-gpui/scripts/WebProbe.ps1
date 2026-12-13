# Run inside the interactive Windows session. This creates a separate WebView2 profile.
param([string]$Sdk, [string]$Root = (Get-Location).Path)
$ErrorActionPreference = 'Stop'
if (!$Sdk) {
  $Sdk = (Get-ChildItem "$env:ProgramFiles\Microsoft Office\root\Office16\ADDINS" -Recurse -Filter Microsoft.Web.WebView2.WinForms.dll | Select-Object -First 1).DirectoryName
}
$env:PATH = "$Sdk;$env:PATH"
Add-Type -AssemblyName System.Windows.Forms,System.Drawing
Add-Type -Path "$Sdk\Microsoft.Web.WebView2.Core.dll","$Sdk\Microsoft.Web.WebView2.WinForms.dll"
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public class WebProbeScale {
  [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr context);
  [DllImport("user32.dll")] public static extern uint GetDpiForSystem();
}
'@
[void][WebProbeScale]::SetThreadDpiAwarenessContext([IntPtr](-4))
$scale = [WebProbeScale]::GetDpiForSystem()/96
$screen = [Windows.Forms.Screen]::PrimaryScreen.WorkingArea
$form = New-Object Windows.Forms.Form
$form.FormBorderStyle = 'None'
$form.StartPosition = 'Manual'
$form.Width = [int](0.8*$screen.Width + 40*$scale)
$form.Height = [int](152*$scale)
$form.Left = [int]($screen.Left+($screen.Width-$form.Width)/2)
$form.Top = [int]($screen.Bottom-$form.Height-4*$scale)
$web = New-Object Microsoft.Web.WebView2.WinForms.WebView2
$web.Dock = 'Fill'
$web.CreationProperties = New-Object Microsoft.Web.WebView2.WinForms.CoreWebView2CreationProperties
$web.CreationProperties.UserDataFolder = Join-Path $Root 'web-lab-profile'
$form.Controls.Add($web)
$web.add_WebMessageReceived({
    param($sender,$eventArgs)
    [IO.File]::WriteAllText("$Root\web.json",$eventArgs.TryGetWebMessageAsString())
    $form.Close()
})
$web.add_CoreWebView2InitializationCompleted({
    param($sender,$eventArgs)
    if (!$eventArgs.IsSuccess) { $eventArgs.InitializationException.ToString() | Out-File "$Root\web-error.log"; $form.Close() }
})
$web.Source = [Uri]::new("$Root\hud.html")
$timer = New-Object Windows.Forms.Timer
$timer.Interval = 48000
$timer.add_Tick({$form.Close()})
$timer.Start()
[Windows.Forms.Application]::Run($form)
$timer.Dispose()
$web.Dispose()
if (!(Test-Path "$Root\web.json")) {throw 'Missing WebView2 timings'}
