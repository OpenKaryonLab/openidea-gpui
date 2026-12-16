# Installs lldb from the official LLVM msi into C:\lldb: bin\lldb*, bin\liblldb* and lib\site-packages.
# It needs python3.dll from a Python on PATH. Usage: get-lldb.ps1 <LLVM version>
param([Parameter(Mandatory)][string]$Version)
$ErrorActionPreference = 'Stop'
$tmp = Join-Path $env:RUNNER_TEMP "llvm-$Version"
New-Item -ItemType Directory -Force $tmp, C:\lldb\bin | Out-Null
$msi = "$tmp\llvm.msi"
curl.exe -sSLf -o $msi "https://github.com/llvm/llvm-project/releases/download/llvmorg-$Version/LLVM-$Version-win64.msi"
if ($LASTEXITCODE) { throw "download failed ($LASTEXITCODE)" }
# An administrative install unpacks the msi without installing it.
Start-Process msiexec -ArgumentList "/a `"$msi`" /qn TARGETDIR=`"$tmp\admin`"" -Wait
$bin = (Get-ChildItem "$tmp\admin" -Recurse -Filter lldb-dap.exe | Select-Object -First 1).Directory
if (-not $bin) { throw "no lldb-dap.exe in the msi" }
Get-ChildItem $bin.FullName | Where-Object { $_.Name -like 'lldb*' -or $_.Name -like 'liblldb*' } | Copy-Item -Destination C:\lldb\bin
$site = Join-Path $bin.Parent.FullName 'lib\site-packages'
if (Test-Path $site) { New-Item -ItemType Directory -Force C:\lldb\lib | Out-Null; Copy-Item $site C:\lldb\lib -Recurse }
Remove-Item $tmp -Recurse -Force
Get-ChildItem C:\lldb\bin | Select-Object Name, Length
