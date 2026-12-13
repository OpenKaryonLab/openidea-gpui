# Usage: pwsh .github/scripts/windows-app-cases.ps1   (after packaging/windows/package.ps1)
# Windows cases that need the real app and real input, on an interactive Windows runner, each in its own
# disposable project and data folders like packaging/windows/smoke.ps1:
#   1. a project path with spaces and non-ASCII letters opens and runs with Ctrl+R;
#   2. Ctrl+F2 stops the run and its child process;
#   3. in the terminal: Ctrl+V pastes, Ctrl+Left moves a word back, Ctrl+E stays with the shell;
#   4. AltGr characters (Polish ł ó ś, German } @) reach the editor and do not run the Ctrl+Alt shortcuts.
# Every case runs even when an earlier one failed; the script fails if any did. Screenshots go to
# $RUNNER_TEMP/openidea-cases-results.
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or !$env:RUNNER_TEMP) { throw 'These cases need a Windows runner' }
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
Add-Type @'
using System;
using System.Runtime.InteropServices;
public static class CaseWindow {
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr window, out uint id);
    [DllImport("user32.dll")] public static extern IntPtr GetKeyboardLayout(uint thread);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr LoadKeyboardLayout(string id, uint flags);
    [DllImport("user32.dll")] public static extern bool PostMessage(IntPtr window, uint message, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern void keybd_event(byte vk, byte scan, uint flags, UIntPtr extra);
    [DllImport("user32.dll")] public static extern uint MapVirtualKey(uint code, uint mapType);
}
'@

# The display adapters the runner has: with no GPU, DirectX renders on the Basic Render Driver (WARP).
Get-CimInstance Win32_VideoController | ForEach-Object { Write-Host "display adapter: $($_.Name) ($($_.VideoProcessor))" }

$evidence = Join-Path $env:RUNNER_TEMP 'openidea-cases-results'
New-Item -ItemType Directory -Force -Path $evidence | Out-Null
$archive = Get-Item "$PSScriptRoot/../../dist/*.zip"
$appDir = Join-Path $env:RUNNER_TEMP ([guid]::NewGuid())
Expand-Archive -LiteralPath $archive.FullName -DestinationPath $appDir
$exe = (Get-Item "$appDir/*/openidea-gpui.exe").FullName
$results = [ordered]@{}

function Wait-Case([string]$Name, [scriptblock]$Check, [int]$Seconds = 20) {
    $end = [datetime]::UtcNow.AddSeconds($Seconds)
    do {
        $script:app.Refresh()
        if ($script:app.HasExited) { throw "OpenIDEA exited with code $($script:app.ExitCode) while waiting for $Name" }
        if (& $Check) { Write-Host "Verified $Name"; return }
        Start-Sleep -Milliseconds 250
    } while ([datetime]::UtcNow -lt $end)
    throw "Timed out waiting for $Name"
}

function Send-Keys([string]$Keys) {
    if ([CaseWindow]::GetForegroundWindow() -ne $script:main) { throw "OpenIDEA lost focus before the keys $Keys" }
    [System.Windows.Forms.SendKeys]::SendWait($Keys)
}

# AltGr as the keyboard sends it: the right Alt key (extended), which Windows turns into Ctrl+Alt for the
# layout. SendKeys cannot press the right Alt key.
function Send-AltGr([int[]]$Keys) {
    if ([CaseWindow]::GetForegroundWindow() -ne $script:main) { throw 'OpenIDEA lost focus before the AltGr keys' }
    $extended, $up = 1, 2
    foreach ($vk in $Keys) {
        $scan = [byte][CaseWindow]::MapVirtualKey($vk, 0)
        [CaseWindow]::keybd_event(0xA5, 0x38, $extended, [UIntPtr]::Zero)
        [CaseWindow]::keybd_event([byte]$vk, $scan, 0, [UIntPtr]::Zero)
        [CaseWindow]::keybd_event([byte]$vk, $scan, $up, [UIntPtr]::Zero)
        [CaseWindow]::keybd_event(0xA5, 0x38, $extended -bor $up, [UIntPtr]::Zero)
        Start-Sleep -Milliseconds 100
    }
}

function Save-Screen([string]$Name) {
    Start-Sleep -Milliseconds 400
    $bounds = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $image = [System.Drawing.Bitmap]::new($bounds.Width, $bounds.Height)
    try {
        $graphics = [System.Drawing.Graphics]::FromImage($image)
        try { $graphics.CopyFromScreen($bounds.Left, $bounds.Top, 0, 0, $image.Size) } finally { $graphics.Dispose() }
        $image.Save("$evidence/$Name.png", [System.Drawing.Imaging.ImageFormat]::Png)
    } finally { $image.Dispose() }
}

# Start-App <project name> <main.rs body>: a trusted Cargo project in fresh folders, opened with src/main.rs.
function Start-App([string]$Name, [string]$Main) {
    $root = Join-Path $env:RUNNER_TEMP ([guid]::NewGuid())
    $script:project = Join-Path $root $Name
    New-Item -ItemType Directory -Path "$project/src", "$root/data" -Force | Out-Null
    @{ projects = @($project); locations = @(); restricted = @() } | ConvertTo-Json |
        Set-Content -LiteralPath "$root/data/project-trust.json" -Encoding utf8NoBOM
    Set-Content -LiteralPath "$project/Cargo.toml" @('[package]', 'name = "sample"', 'version = "0.1.0"', 'edition = "2021"') -Encoding utf8NoBOM
    Set-Content -LiteralPath "$project/src/main.rs" $Main -Encoding utf8NoBOM
    $environment = @{
        OPENIDEA_GPUI_CONFIG_DIR = "$root/config"
        OPENIDEA_GPUI_DATA_DIR = "$root/data"
        CARGO_NET_OFFLINE = 'true'
        CARGO_TARGET_DIR = "$root/target"
        RUST_LOG = 'info'
    }
    $log = Join-Path $evidence (($Name -replace '[^A-Za-z0-9]+', '-') + '.log')
    $script:app = Start-Process $exe -ArgumentList "`"$project`" `"$project/src/main.rs`"" -Environment $environment -PassThru `
        -RedirectStandardError $log -RedirectStandardOutput "$log.out"
    # Checks run inside Wait-Case, whose own $Name would hide this one.
    $windowTitle = "$Name * OpenIDEA GPUI"
    Wait-Case "the window of $Name" { $script:app.MainWindowTitle -like $windowTitle -and $script:app.Responding } 60
    $script:main = $script:app.MainWindowHandle
    $null = [CaseWindow]::SetForegroundWindow($script:main)
    Wait-Case 'foreground IDE window' { [CaseWindow]::GetForegroundWindow() -eq $script:main }
    # The project title appears before Cargo run configurations have been discovered.
    Start-Sleep -Seconds 5
    # The renderer: the runner has no GPU, so DirectX 11 runs on an adapter like the Basic Render Driver (WARP).
    $gpu = Select-String -LiteralPath $log -Pattern 'Using GPU' -SimpleMatch | Select-Object -First 1
    if ($gpu) { Write-Host $gpu.Line } else {
        Write-Host "no 'Using GPU' line in $log ($((Get-Item -LiteralPath $log).Length) bytes); its first lines:"
        Get-Content -LiteralPath $log -TotalCount 15 | ForEach-Object { Write-Host "  $_" }
    }
}

function Stop-App {
    if ($script:app -and !$script:app.HasExited) {
        $null = $script:app.CloseMainWindow()
        if (!$script:app.WaitForExit(10000)) { $script:app.Kill($true) }
    }
}

function Invoke-Case([string]$Name, [scriptblock]$Body) {
    Write-Host "::group::$Name"
    try {
        & $Body
        $results[$Name] = 'passed'
    } catch {
        $results[$Name] = "FAILED: $($_.Exception.Message)"
        Write-Host "::error::$Name failed: $($_.Exception.Message)"
        try { Save-Screen ("failed-" + ($Name -replace '[^A-Za-z0-9]+', '-')) } catch { Write-Host "no screenshot: $_" }
    } finally {
        Stop-App
        Write-Host '::endgroup::'
    }
}

$runMain = @'
fn main() {
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/run.txt"), "rust-ok").unwrap();
}
'@

Invoke-Case 'project path with spaces and non-ASCII letters runs with Ctrl+R' {
    Start-App 'Žluťoučký Проект Ünï' $runMain
    Save-Screen 'path-01-project'
    Send-Keys '^r'
    Wait-Case 'Ctrl+R running the project' {
        (Test-Path -LiteralPath "$project/run.txt") -and (Get-Content -LiteralPath "$project/run.txt" -Raw) -eq 'rust-ok'
    } 120
    Save-Screen 'path-02-run'
}

Invoke-Case 'Ctrl+F2 stops the run and its child process' {
    Start-App 'Stop Sample' @'
fn main() {
    let dir = env!("CARGO_MANIFEST_DIR");
    let child = std::process::Command::new("powershell.exe")
        .args(["-NoProfile", "-Command", "Start-Sleep -Seconds 600"])
        .spawn()
        .unwrap();
    std::fs::write(format!("{dir}/pids.txt"), format!("{} {}", std::process::id(), child.id())).unwrap();
    std::thread::sleep(std::time::Duration::from_secs(600));
}
'@
    Send-Keys '^r'
    Wait-Case 'the program and its child running' { Test-Path -LiteralPath "$project/pids.txt" } 120
    $ids = (Get-Content -LiteralPath "$project/pids.txt" -Raw).Trim() -split ' ' | ForEach-Object { [int]$_ }
    Wait-Case 'both processes alive' { @(Get-Process -Id $ids -ErrorAction SilentlyContinue).Count -eq 2 }
    Save-Screen 'stop-01-running'
    Send-Keys '^{F2}'
    try {
        Wait-Case 'Ctrl+F2 ending the program and its child' { @(Get-Process -Id $ids -ErrorAction SilentlyContinue).Count -eq 0 } 20
    } finally {
        Save-Screen 'stop-02-after-ctrl-f2'
        Get-Process -Id $ids -ErrorAction SilentlyContinue | ForEach-Object { Write-Host "still running: $($_.Id) $($_.ProcessName)"; $_.Kill($true) }
    }
}

Invoke-Case 'terminal: Ctrl+V pastes, Ctrl+Left moves a word back, Ctrl+E stays with the shell' {
    Start-App 'Terminal Sample' $runMain
    Send-Keys '%{F12}'
    Start-Sleep -Seconds 4
    Set-Clipboard -Value 'Set-Content pastefile pasted'
    Send-Keys '^v'
    Send-Keys '{ENTER}'
    Wait-Case 'Ctrl+V pasting a command into the terminal' {
        (Test-Path -LiteralPath "$project/pastefile") -and (Get-Content -LiteralPath "$project/pastefile" -Raw).Trim() -eq 'pasted'
    }
    Send-Keys 'Set-Content leftfile'
    Send-Keys '^{LEFT}'
    Send-Keys '-Value moved -Path '
    Send-Keys '{ENTER}'
    Wait-Case 'Ctrl+Left moving the caret one word back' {
        (Test-Path -LiteralPath "$project/leftfile") -and (Get-Content -LiteralPath "$project/leftfile" -Raw).Trim() -eq 'moved'
    }
    # Ctrl+E opens Recent Files elsewhere; in the terminal it belongs to the shell, so the line still runs.
    Send-Keys 'Set-Content efile kept'
    Send-Keys '^e'
    Start-Sleep -Milliseconds 500
    Save-Screen 'terminal-01-after-ctrl-e'
    Send-Keys '{ENTER}'
    Wait-Case 'Ctrl+E leaving the command line to the shell' {
        (Test-Path -LiteralPath "$project/efile") -and (Get-Content -LiteralPath "$project/efile" -Raw).Trim() -eq 'kept'
    }
    Save-Screen 'terminal-02'
}

# Input locales: Polish (Programmers) types ł ó ś with AltGr+L/O/S, German } and @ with AltGr+0/Q. The
# app shortcuts Ctrl+Alt+O (Optimize Imports), Ctrl+Alt+S (Settings) and Ctrl+Alt+0 (Reset Zoom) share
# those keys. A new process starts with the user's default input locale.
foreach ($locale in @(
        @{ Tag = 'pl-PL'; Layout = '0415:00000415'; Keys = @(0x4C, 0x4F, 0x53); Text = 'łóś' },
        @{ Tag = 'de-DE'; Layout = '0407:00000407'; Keys = @(0x30, 0x51); Text = '}@' })) {
    Invoke-Case "AltGr characters $($locale.Text) on the $($locale.Tag) keyboard reach the editor" {
        $languages = New-WinUserLanguageList $locale.Tag
        $languages[0].InputMethodTips.Clear()
        $languages[0].InputMethodTips.Add($locale.Layout)
        Set-WinUserLanguageList $languages -Force
        Set-WinDefaultInputMethodOverride -InputTip $locale.Layout
        Start-App "AltGr $($locale.Tag)" @'
fn main() {
    let typed = "";
}
'@
        # Also ask the window itself to switch (WM_INPUTLANGCHANGEREQUEST), in case it started with another layout.
        $layout = [CaseWindow]::LoadKeyboardLayout($locale.Layout.Split(':')[1], 1)
        $null = [CaseWindow]::PostMessage($script:main, 0x0050, [IntPtr]::Zero, $layout)
        Start-Sleep -Milliseconds 500
        $owner = [uint32]0
        $thread = [CaseWindow]::GetWindowThreadProcessId($script:main, [ref]$owner)
        $active = [CaseWindow]::GetKeyboardLayout($thread).ToInt64() -band 0xffff
        Write-Host ("keyboard layout of the IDE window: {0:x4}" -f $active)
        if ($active -ne [Convert]::ToInt32($locale.Layout.Substring(0, 4), 16)) {
            throw "environment: the runner did not switch the IDE window to the $($locale.Tag) keyboard (layout $('{0:x4}' -f $active)); not an app result"
        }
        # Into the string literal: Ctrl+Home, then the caret before the closing quote of line 2.
        Send-Keys '^{HOME}{DOWN}{END}{LEFT}{LEFT}'
        Send-AltGr $locale.Keys
        Start-Sleep -Milliseconds 500
        Save-Screen "altgr-$($locale.Tag)-01-typed"
        Send-Keys '^s'
        Wait-Case "the editor holding $($locale.Text)" {
            (Get-Content -LiteralPath "$project/src/main.rs" -Raw -Encoding utf8) -match [regex]::Escape("`"$($locale.Text)`"")
        } 10
    }
}
Set-WinUserLanguageList (New-WinUserLanguageList en-US) -Force

$results.GetEnumerator() | ForEach-Object { "{0,-8} {1}" -f $(if ($_.Value -eq 'passed') { 'passed' } else { 'FAILED' }), $_.Key } |
    Tee-Object -FilePath "$evidence/results.txt"
if ($env:GITHUB_STEP_SUMMARY) {
    "### Windows app cases`n" | Add-Content $env:GITHUB_STEP_SUMMARY
    $results.GetEnumerator() | ForEach-Object { "- **$($_.Value -replace ':.*', '')** $($_.Key)$(if ($_.Value -ne 'passed') { ' — ' + ($_.Value -replace '^FAILED: ', '') })" } |
        Add-Content $env:GITHUB_STEP_SUMMARY
}
if ($results.Values | Where-Object { $_ -ne 'passed' }) { exit 1 }
