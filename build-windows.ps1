$ErrorActionPreference = "Stop"
Push-Location $PSScriptRoot
try {
    $platform = 'x86_64-pc-windows-msvc'
    cargo build --locked --release --target $platform -p zedis-gui --bin tinybadis
    if ($LASTEXITCODE -ne 0) { throw "Windows build failed." }
    $targetDir = if ($env:CARGO_TARGET_DIR) { $env:CARGO_TARGET_DIR } else { "target" }
    $app = Join-Path $targetDir "$platform/release/tinybadis.exe"
    if (!(Test-Path $app)) { throw "Missing tinybadis.exe" }
    Get-FileHash -Algorithm SHA256 $app
} finally {
    Pop-Location
}
