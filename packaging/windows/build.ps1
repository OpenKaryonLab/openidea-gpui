# Build the Windows GUI with version metadata and the product icon.
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$root/target" }
$manifest = Get-Content -LiteralPath "$root/crates/ide-gpui/Cargo.toml" -Raw
if ($manifest -notmatch '(?m)^version\s*=\s*"((\d+\.\d+\.\d+)[-.a-zA-Z0-9]*)"') { throw 'Missing version' }
$version = $Matches[1]
$numbers = $Matches[2].Replace('.', ',')
$rc = Get-Command rc.exe -ErrorAction SilentlyContinue
if (!$rc) {
    $rc = Get-ChildItem "${env:ProgramFiles(x86)}/Windows Kits/10/bin/*/x64/rc.exe" |
        Sort-Object FullName -Descending | Select-Object -First 1
}
if (!$rc) { throw 'Windows SDK resource compiler is required' }
$rcPath = if ($rc.Path) { $rc.Path } else { $rc.FullName }
$folder = New-Item -ItemType Directory -Force -Path "$target/karyoforge-resources"
$resource = Join-Path $folder.FullName 'product.res'
@"
1 ICON "karyoforge.ico"
1 VERSIONINFO
FILEVERSION $numbers,0
PRODUCTVERSION $numbers,0
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904b0"
  BEGIN
   VALUE "ProductName", "KaryoForge"
   VALUE "FileDescription", "KaryoForge"
   VALUE "CompanyName", "OpenKaryon"
   VALUE "FileVersion", "$version"
   VALUE "ProductVersion", "$version"
   VALUE "OriginalFilename", "karyoforge.exe"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x409, 1200
 END
END
"@ | Set-Content -Encoding ascii -LiteralPath "$folder/product.rc"
Copy-Item -LiteralPath "$root/crates/ide-gpui/branding/karyoforge.ico" -Destination $folder -Force
Push-Location $folder
try {
    & $rcPath /nologo /fo product.res product.rc
    if ($LASTEXITCODE) { throw 'Resource compilation failed' }
} finally { Pop-Location }
Push-Location $root
try {
    cargo rustc --release --locked -p ide-gpui --bin openidea-gpui -- -C "link-arg=$resource"
    if ($LASTEXITCODE) { throw 'Client build failed' }
    cargo build --release --locked -p ide-host --bin openidea-server
    if ($LASTEXITCODE) { throw 'Server build failed' }
} finally { Pop-Location }
