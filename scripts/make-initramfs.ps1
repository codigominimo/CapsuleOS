# Crea un initramfs con una consola BusyBox para `capsule boot-linux`.
# Uso: .\scripts\make-initramfs.ps1 -BusyBox <ruta a busybox estatico x86-64> [-Output initramfs.cpio]
param(
    [Parameter(Mandatory)][string]$BusyBox,
    [string]$Output = "initramfs.cpio"
)
$ErrorActionPreference = "Stop"

$stream = New-Object IO.MemoryStream
$inode = 0

function Add-Entry([string]$Name, [int]$Mode, [byte[]]$Data = @()) {
    $script:inode++
    $nameBytes = [Text.Encoding]::ASCII.GetBytes("$Name`0")
    # Formato cpio "newc": ino, mode, uid, gid, nlink, mtime, size, 4 x dev, namesize, check
    $fields = [int[]]@($script:inode, $Mode, 0, 0, 1, 0, $Data.Length, 0, 0, 0, 0, $nameBytes.Length, 0)
    $header = "070701" + (($fields | ForEach-Object { '{0:X8}' -f $_ }) -join '')
    $headerBytes = [Text.Encoding]::ASCII.GetBytes($header)
    $stream.Write($headerBytes, 0, $headerBytes.Length)
    $stream.Write($nameBytes, 0, $nameBytes.Length)
    while ($stream.Length % 4) { $stream.WriteByte(0) }
    if ($Data.Length) { $stream.Write($Data, 0, $Data.Length) }
    while ($stream.Length % 4) { $stream.WriteByte(0) }
}

$init = @'
#!/bin/busybox sh
/bin/busybox --install -s /bin
mount -t proc proc /proc
mount -t sysfs sys /sys
mount -t devtmpfs dev /dev
echo "Consola de CapsuleOS. Escribe 'poweroff -f' para salir."
exec setsid cttyhack sh
'@.Replace("`r`n", "`n") + "`n"

$dirMode = 0x41ED   # directorio 0755
$exeMode = 0x81ED   # fichero 0755
foreach ($dir in "bin", "dev", "proc", "sys") { Add-Entry $dir $dirMode }
Add-Entry "bin/busybox" $exeMode ([IO.File]::ReadAllBytes((Resolve-Path $BusyBox)))
Add-Entry "init" $exeMode ([Text.Encoding]::ASCII.GetBytes($init))
Add-Entry "TRAILER!!!" 0

$path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
[IO.File]::WriteAllBytes($path, $stream.ToArray())
"$path ($($stream.Length) bytes)"
