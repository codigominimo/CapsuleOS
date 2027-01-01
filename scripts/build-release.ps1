# Compila capsule.exe para publicarlo: tamano minimo y sin rutas del equipo.
# Uso: .\scripts\build-release.ps1
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot
$previous = $env:RUSTFLAGS
# RUSTFLAGS sustituye a .cargo/config.toml, por eso se repite crt-static.
$env:RUSTFLAGS = "-C target-feature=+crt-static --remap-path-prefix=$env:USERPROFILE=~ --remap-path-prefix=$root=."
Push-Location $root
try {
    cargo build --profile dist --locked
    if ($LASTEXITCODE) { throw "fallo la compilacion" }
} finally {
    Pop-Location
    $env:RUSTFLAGS = $previous
}
$exe = Join-Path $root "target\dist\capsule.exe"
"$exe ($((Get-Item $exe).Length) bytes)"
(Get-FileHash $exe -Algorithm SHA256).Hash.ToLower()