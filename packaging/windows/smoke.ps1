# Run on an interactive Windows runner. Exercise the unpacked app, with all project and IDE data isolated.
$ErrorActionPreference = 'Stop'
if (!$IsWindows -or !$env:RUNNER_TEMP) { throw 'This smoke test needs a Windows runner' }
Add-Type -AssemblyName System.Windows.Forms
Add-Type @'
using System;
using System.Runtime.InteropServices;
using System.Text;
public static class SmokeWindow {
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int Left, Top, Right, Bottom; }
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr window);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr window, out Rect rect);
    [DllImport("user32.dll")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint id);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    static extern int GetClassName(IntPtr window, StringBuilder name, int capacity);
    public static bool IsFolderDialog(IntPtr window, uint process) {
        GetWindowThreadProcessId(window, out uint id);
        var name = new StringBuilder(128);
        return id == process && GetClassName(window, name, name.Capacity) > 0 && name.ToString() == "#32770";
    }
}
'@

function Wait-SmokeCondition([string]$Name, [scriptblock]$Check, [int]$Seconds = 20) {
    $end = [datetime]::UtcNow.AddSeconds($Seconds)
    do {
        $app.Refresh()
        if ($app.HasExited) { throw "KaryoForge exited with code $($app.ExitCode) while waiting for $Name" }
        if (& $Check) { Write-Host "Verified $Name"; return }
        Start-Sleep -Milliseconds 250
    } while ([datetime]::UtcNow -lt $end)
    throw "Timed out waiting for $Name"
}

function Send-AppKeys([IntPtr]$Window, [string]$Keys) {
    if ($Window -eq [IntPtr]::Zero -or [SmokeWindow]::GetForegroundWindow() -ne $Window) {
        throw 'KaryoForge lost focus before keyboard input'
    }
    [System.Windows.Forms.SendKeys]::SendWait($Keys)
}

function Save-AppImage([IntPtr]$Window, [string]$Name) {
    Start-Sleep -Milliseconds 400
    $bounds = [SmokeWindow+Rect]::new()
    if ([SmokeWindow]::GetForegroundWindow() -ne $Window -or ![SmokeWindow]::GetWindowRect($Window, [ref]$bounds)) {
        throw "Cannot capture the foreground KaryoForge window for $Name"
    }
    $image = [System.Drawing.Bitmap]::new(($bounds.Right - $bounds.Left), ($bounds.Bottom - $bounds.Top))
    try {
        $graphics = [System.Drawing.Graphics]::FromImage($image)
        try { $graphics.CopyFromScreen($bounds.Left, $bounds.Top, 0, 0, $image.Size) }
        finally { $graphics.Dispose() }
        $image.Save("$evidence/$Name.png", [System.Drawing.Imaging.ImageFormat]::Png)
    } finally { $image.Dispose() }
}

$root = Join-Path $env:RUNNER_TEMP ([guid]::NewGuid())
$evidence = Join-Path $env:RUNNER_TEMP 'karyoforge-smoke-results'
$archive = Get-Item "$PSScriptRoot/../../dist/*.zip"
Expand-Archive -LiteralPath $archive.FullName -DestinationPath "$root/app"
$exe = Get-Item "$root/app/*/karyoforge.exe"
$project = Join-Path $root 'Rust Sample'
New-Item -ItemType Directory -Path "$project/src", "$root/data", $evidence -Force | Out-Null
# Trust only this generated, dependency-free fixture in the disposable data directory.
@{ projects = @($project); locations = @(); restricted = @() } | ConvertTo-Json |
    Set-Content -LiteralPath "$root/data/project-trust.json" -Encoding utf8NoBOM
Set-Content "$project/Cargo.toml" @('[package]', 'name = "sample"', 'version = "0.1.0"')
Set-Content "$project/src/main.rs" @'
fn main() {
    std::fs::write(concat!(env!("CARGO_MANIFEST_DIR"), "/run.txt"), "rust-ok").unwrap();
    println!("Hello from the Rust sample");
}
'@
$environment = @{
    KARYOFORGE_GPUI_CONFIG_DIR = "$root/config"
    KARYOFORGE_GPUI_DATA_DIR = "$root/data"
    CARGO_NET_OFFLINE = 'true'
    CARGO_TARGET_DIR = "$root/target"
}
$app = Start-Process $exe.FullName -ArgumentList "`"$project`" `"$project/src/main.rs`"" `
    -Environment $environment -PassThru
try {
    Wait-SmokeCondition 'Rust project window' {
        $app.MainWindowTitle -like 'Rust Sample * KaryoForge' -and $app.Responding
    } 60
    $main = $app.MainWindowHandle
    $null = [SmokeWindow]::SetForegroundWindow($main)
    Wait-SmokeCondition 'foreground IDE window' { [SmokeWindow]::GetForegroundWindow() -eq $main }
    # The project title appears before Cargo run configurations have been discovered.
    Start-Sleep -Seconds 5
    Save-AppImage $main '01-project'
    Send-AppKeys $main '^r'
    Wait-SmokeCondition 'Ctrl+R running the Rust sample' {
        (Test-Path "$project/run.txt") -and (Get-Content "$project/run.txt" -Raw) -eq 'rust-ok'
    } 90
    Save-AppImage $main '02-run'

    Send-AppKeys $main '^%+o'
    Wait-SmokeCondition 'Ctrl+Alt+Shift+O opening the native folder dialog' {
        $script:dialog = [SmokeWindow]::GetForegroundWindow()
        [SmokeWindow]::IsFolderDialog($script:dialog, $app.Id)
    }
    Save-AppImage $dialog '03-folder-dialog'
    Send-AppKeys $dialog '{ESC}'
    Wait-SmokeCondition 'return from the folder dialog' { [SmokeWindow]::GetForegroundWindow() -eq $main }

    Send-AppKeys $main '%{F12}'
    Start-Sleep -Seconds 3
    Send-AppKeys $main 'echo $env:term_program > terminal.txt{ENTER}'
    Wait-SmokeCondition 'Alt+F12 and command execution in the project terminal' {
        (Test-Path "$project/terminal.txt") -and ([string](Get-Content "$project/terminal.txt" -Raw)).Trim() -eq 'KaryoForge'
    }
    Save-AppImage $main '04-terminal'
} finally {
    if (!$app.HasExited) {
        $null = $app.CloseMainWindow()
        if (!$app.WaitForExit(10000)) { $app.Kill($true) }
    }
    $app.Dispose()
}
