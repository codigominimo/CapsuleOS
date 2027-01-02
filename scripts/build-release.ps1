# Compila capsule.exe para publicarlo: tamano minimo y sin rutas del equipo.
# Uso: .\scripts\build-release.ps1
#
# Con un kernel y un initramfs de Alpine usa ademas optimizacion guiada por perfil (PGO): la CPU
# emulada va bastante mas rapida. Tarda unos minutos mas y necesita `rustup component add
# llvm-tools-preview`.
#      .\scripts\build-release.ps1 -TrainKernel vmlinuz-virt -TrainInitramfs alpine-initramfs
param(
    [string]$TrainKernel,
    [string]$TrainInitramfs
)
$ErrorActionPreference = "Stop"
$root = Split-Path $PSScriptRoot
if ([bool]$TrainKernel -ne [bool]$TrainInitramfs) { throw "-TrainKernel y -TrainInitramfs van juntos" }

# RUSTFLAGS sustituye a .cargo/config.toml, por eso se repite crt-static. La variante codificada
# separa las opciones con el caracter 31 y admite rutas con espacios.
$flags = @("-C", "target-feature=+crt-static",
    "--remap-path-prefix=$env:USERPROFILE=~", "--remap-path-prefix=$root=.")

function Invoke-Build([string[]]$Extra, [string]$TargetDir) {
    $env:CARGO_ENCODED_RUSTFLAGS = ($flags + $Extra) -join [char]31
    cargo build --profile dist --locked --target-dir $TargetDir
    if ($LASTEXITCODE) { throw "fallo la compilacion" }
}

# Arranca Alpine con la CPU emulada hasta la consola y lo apaga: es lo que se quiere acelerar.
function Invoke-Training([string]$Exe, [string]$Kernel, [string]$Initramfs, [string]$Disk) {
    $stream = [IO.File]::Create($Disk)
    $stream.SetLength(256MB)
    $stream.Close()
    $info = New-Object Diagnostics.ProcessStartInfo $Exe, "boot-linux `"$Kernel`" `"$Initramfs`" --disk `"$Disk`""
    $info.UseShellExecute = $false
    $info.RedirectStandardInput = $true
    $info.RedirectStandardOutput = $true
    $env:CAPSULE_BACKEND = "software"
    $process = [Diagnostics.Process]::Start($info)
    try {
        $clock = [Diagnostics.Stopwatch]::StartNew()
        $buffer = New-Object char[] 4096
        $tail = ""
        $read = $process.StandardOutput.ReadAsync($buffer, 0, $buffer.Length)
        while ($tail -notmatch "capsule:~#") {
            if ($clock.Elapsed.TotalMinutes -gt 15) { throw "el arranque de entrenamiento no llego a la consola" }
            if (-not $read.Wait(1000)) { continue }
            if ($read.Result -eq 0) { throw "el arranque de entrenamiento termino antes de tiempo" }
            $tail += New-Object string $buffer, 0, $read.Result
            if ($tail.Length -gt 200) { $tail = $tail.Substring($tail.Length - 200) }
            $read = $process.StandardOutput.ReadAsync($buffer, 0, $buffer.Length)
        }
        $process.StandardInput.Write("poweroff`n")
        $process.StandardInput.Flush()
        # Se sigue leyendo para que el guest no se bloquee; el perfil se escribe al salir.
        $read.Wait() | Out-Null
        $rest = $process.StandardOutput.ReadToEndAsync()
        if (-not $process.WaitForExit(300000)) { throw "el arranque de entrenamiento no se apago" }
    } finally {
        if (-not $process.HasExited) { $process.Kill() }
    }
}

$previous = $env:CARGO_ENCODED_RUSTFLAGS
$previousBackend = $env:CAPSULE_BACKEND
Push-Location $root
try {
    $extra = @()
    if ($TrainKernel) {
        $profdata = Join-Path (rustc --print sysroot) "lib\rustlib\x86_64-pc-windows-msvc\bin\llvm-profdata.exe"
        if (-not (Test-Path $profdata)) { throw "falta llvm-profdata: rustup component add llvm-tools-preview" }
        $kernel = (Resolve-Path $TrainKernel).ProviderPath
        $initramfs = (Resolve-Path $TrainInitramfs).ProviderPath
        $work = Join-Path $root "target\pgo"
        if (Test-Path "$work\raw") { Remove-Item -Recurse -Force "$work\raw" }
        New-Item -ItemType Directory -Force "$work\raw" | Out-Null

        Invoke-Build @("-Cprofile-generate=$work\raw") "$work\build"
        "entrenando con un arranque emulado (unos minutos)..."
        Invoke-Training "$work\build\dist\capsule.exe" $kernel $initramfs "$work\train.img"
        Remove-Item "$work\train.img*" -Force
        & $profdata merge -o "$work\capsule.profdata" "$work\raw"
        if ($LASTEXITCODE) { throw "no se pudo unir el perfil" }
        $extra = @("-Cprofile-use=$work\capsule.profdata")
    }
    Invoke-Build $extra (Join-Path $root "target")
} finally {
    Pop-Location
    $env:CARGO_ENCODED_RUSTFLAGS = $previous
    $env:CAPSULE_BACKEND = $previousBackend
}
$exe = Join-Path $root "target\dist\capsule.exe"
"$exe ($((Get-Item $exe).Length) bytes)"
(Get-FileHash $exe -Algorithm SHA256).Hash.ToLower()
