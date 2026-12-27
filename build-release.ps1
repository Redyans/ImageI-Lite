param([switch]$Offline)
$ErrorActionPreference = 'Stop'
$cargo = Join-Path $env:USERPROFILE '.cargo\bin\cargo.exe'
if (-not (Test-Path -LiteralPath $cargo)) { throw 'Rust stable toolchain is not installed.' }
$previousFlags = $env:RUSTFLAGS
Push-Location -LiteralPath $PSScriptRoot
try {
    $env:RUSTFLAGS = '-C target-feature=+crt-static'
    $buildArgs = @('build', '--release', '--locked')
    if ($Offline) { $buildArgs += '--offline' }
    & $cargo @buildArgs
    if ($LASTEXITCODE -ne 0) { throw "Cargo failed with exit code $LASTEXITCODE" }
    New-Item -ItemType Directory -Force -Path dist | Out-Null
    Copy-Item -LiteralPath 'target\release\imagei_lite.exe' -Destination 'dist\ImageI-Lite.exe' -Force
    Get-Item -LiteralPath 'dist\ImageI-Lite.exe' | Select-Object FullName, Length
} finally {
    $env:RUSTFLAGS = $previousFlags
    Pop-Location
}
