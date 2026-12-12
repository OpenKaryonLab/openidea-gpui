# After cargo build --release --locked -p ide-gpui, run pwsh packaging/windows/package.ps1.
$ErrorActionPreference = 'Stop'
$root = (Resolve-Path "$PSScriptRoot/../..").Path
$target = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "$root/target" }
$binary = "$target/release/openidea-gpui.exe"
if (!(Test-Path -LiteralPath $binary -PathType Leaf)) { throw "Missing $binary" }
$manifest = Get-Content -LiteralPath "$root/crates/ide-gpui/Cargo.toml" -Raw
if ($manifest -notmatch '(?m)^version\s*=\s*"([0-9]+\.[0-9]+\.[0-9]+[-.a-zA-Z0-9]*)"') {
    throw "Cannot read ide-gpui version"
}
$version = $Matches[1]
$name = "OpenIDEA-GPUI-$version-windows-x86_64.zip"
$out = "$root/dist/$name"
$stage = New-Item -ItemType Directory -Path (Join-Path ([IO.Path]::GetTempPath()) ([guid]::NewGuid()))
try {
    $app = New-Item -ItemType Directory -Path "$stage/openidea-gpui-$version"
    Copy-Item -LiteralPath $binary, "$root/LICENSE", "$root/NOTICE", "$root/THIRD_PARTY_LICENSES.md" -Destination $app
    New-Item -ItemType Directory -Force -Path "$root/dist" | Out-Null
    Compress-Archive -LiteralPath $app.FullName -DestinationPath $out -Force
    $hash = (Get-FileHash -LiteralPath $out -Algorithm SHA256).Hash.ToLowerInvariant()
    Set-Content -LiteralPath "$out.sha256" -Encoding ascii -Value "$hash  $name"
    Write-Host "Built $out"
} finally {
    Remove-Item -LiteralPath $stage.FullName -Recurse -Force
}
