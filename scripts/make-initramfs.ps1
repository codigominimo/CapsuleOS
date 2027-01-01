# Crea un initramfs con una consola BusyBox para `capsule boot-linux`.
# Uso: .\scripts\make-initramfs.ps1 -BusyBox <ruta a busybox estatico x86-64> [-Output initramfs.cpio]
param(
    [Parameter(Mandatory)][string]$BusyBox,
    [string]$Output = "initramfs.cpio"
)
$ErrorActionPreference = "Stop"

. "$PSScriptRoot\cpio.ps1"

$init = @'
#!/bin/busybox sh
/bin/busybox --install -s /bin
mount -t proc proc /proc
mount -t sysfs sys /sys
mount -t devtmpfs dev /dev
echo "Consola de CapsuleOS. Escribe 'poweroff -f' para salir."
exec setsid cttyhack sh
'@

foreach ($dir in "bin", "dev", "proc", "sys") { Add-CpioEntry $dir $DirMode }
Add-CpioEntry "bin/busybox" $ExeMode ([IO.File]::ReadAllBytes((Resolve-Path $BusyBox)))
Add-CpioEntry "init" $ExeMode (Get-UnixScript $init)
Save-Cpio $Output
