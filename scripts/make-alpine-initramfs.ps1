# Crea el initramfs que instala Alpine en un disco virtio y arranca desde el.
# Solo incluye BusyBox, los modulos necesarios y el sistema base.
# Uso: .\scripts\make-alpine-initramfs.ps1 -Kernel vmlinuz-virt -Initramfs initramfs-virt -Modloop modloop-virt -RootFs alpine-minirootfs.tar.gz -BusyBox busybox
param(
    [Parameter(Mandatory)][string]$Kernel,     # netboot/vmlinuz-virt de Alpine
    [Parameter(Mandatory)][string]$Initramfs,  # netboot/initramfs-virt (solo para extraer los modulos)
    [Parameter(Mandatory)][string]$Modloop,    # netboot/modloop-virt (solo para extraer los modulos)
    [Parameter(Mandatory)][string]$RootFs,     # alpine-minirootfs-*.tar.gz
    [Parameter(Mandatory)][string]$BusyBox,    # BusyBox estatico x86-64
    [string]$Output = "alpine-initramfs",
    [string]$Capsule = "$PSScriptRoot\..\target\release\capsule.exe"
)
$ErrorActionPreference = "Stop"

$work = Join-Path ([IO.Path]::GetTempPath()) "capsule-modules-$([guid]::NewGuid())"
New-Item -ItemType Directory $work | Out-Null

# --- 1. Extraer los modulos dentro de una maquina virtual (Windows no lee squashfs) ---
. "$PSScriptRoot\cpio.ps1"
$extract = @'
#!/usr/bin/busybox sh
bb=/usr/bin/busybox
$bb mount -t devtmpfs dev /dev
$bb mount -t proc proc /proc
$bb mount -t sysfs sys /sys
$bb dmesg -n 1
$bb modprobe loop
$bb modprobe squashfs
$bb mkdir -p /modloop /out
$bb mount -t squashfs -o loop,ro /modloop-virt /modloop
$bb mount --bind /modloop/modules /usr/lib/modules
before=$($bb cut -d' ' -f1 /proc/modules)
for m in virtio_blk virtio_net af_packet ext4 simpledrm; do $bb modprobe $m; done
# /proc/modules lista primero el ultimo cargado: se invierte para respetar dependencias.
for m in $($bb cut -d' ' -f1 /proc/modules | $bb sed '1!G;h;$!d'); do
    echo "$before" | $bb grep -qx "$m" && continue
    # modules.dep da la ruta de cada modulo; en los nombres, "-" y "_" son equivalentes.
    pattern=$($bb echo $m | $bb sed 's/_/[-_]/g')
    file=$($bb cut -d: -f1 /usr/lib/modules/*/modules.dep | $bb grep "/$pattern\.ko" | $bb head -n 1)
    case "$file" in
        *.gz) $bb zcat /usr/lib/modules/$($bb uname -r)/$file > "/out/$m.ko" ;;
        *.ko) $bb cp /usr/lib/modules/$($bb uname -r)/$file "/out/$m.ko" ;;
    esac
    echo "$m.ko" >> /out/order
done
echo CAPSULE-BEGIN
$bb tar -cf - -C /out . | $bb gzip | $bb base64
echo CAPSULE-END
$bb poweroff -f
'@
Add-CpioEntry "init" $ExeMode (Get-UnixScript $extract)
Add-CpioEntry "modloop-virt" $ExeMode ([IO.File]::ReadAllBytes((Resolve-Path $Modloop)))
Save-Cpio "$work\extract.cpio" ([IO.File]::ReadAllBytes((Resolve-Path $Initramfs))) | Out-Null

$log = ('' | & $Capsule boot-linux (Resolve-Path $Kernel).Path "$work\extract.cpio") -join "`n"
$match = [regex]::Match($log, '(?s)CAPSULE-BEGIN\s+(.*?)\s+CAPSULE-END')
if (-not $match.Success) { throw "No se pudieron extraer los modulos:`n$log" }
[IO.File]::WriteAllBytes("$work\modules.tar.gz", [Convert]::FromBase64String(($match.Groups[1].Value -replace '\s', '')))
New-Item -ItemType Directory "$work\modules" | Out-Null
tar.exe -xzf "$work\modules.tar.gz" -C "$work\modules"
if ($LASTEXITCODE) { throw "No se pudieron descomprimir los modulos" }
if (Get-ChildItem "$work\modules" -File | Where-Object Length -eq 0) { throw "Algun modulo se extrajo vacio" }

# --- 2. El initramfs definitivo ---
. "$PSScriptRoot\cpio.ps1"   # empieza un archivo nuevo

$init = @'
#!/busybox.static sh
bb=/busybox.static
$bb mount -t devtmpfs dev /dev
$bb mount -t proc proc /proc
$bb mount -t sysfs sys /sys
fail() { echo "capsule: $1"; exec $bb sh; }

while read -r module; do
    $bb insmod "/modules/$module" || fail "no se pudo cargar $module"
done < /modules/order
[ -b /dev/vda ] || fail "no hay disco virtio (usa --disk <imagen>)"

if ! $bb mount -t ext4 /dev/vda /newroot 2>/dev/null; then
    # Solo se formatea un disco cuyo comienzo esta vacio.
    used=$($bb dd if=/dev/vda bs=4096 count=1 2>/dev/null | $bb tr -d '\000' | $bb wc -c)
    [ "$used" -eq 0 ] || fail "el disco tiene datos que no se reconocen; no se toca"
    echo "capsule: formateando el disco..."
    $bb mke2fs /dev/vda >/dev/null || fail "no se pudo formatear"
    $bb mount -t ext4 /dev/vda /newroot || fail "no se pudo montar el disco"
fi

if [ ! -f /newroot/.capsule-installed ]; then
    echo "capsule: instalando Alpine en el disco..."
    $bb tar -xzf /rootfs.tar.gz -C /newroot || fail "no se pudo instalar"
    # Apagado que no pierde datos.
    echo 'poweroff() { sync; mount -o remount,ro /; /sbin/poweroff -f; }' > /newroot/etc/profile.d/capsule.sh
    : > /newroot/.capsule-installed
    $bb sync
fi

# Se copia en cada arranque para que los discos ya instalados reciban los cambios.
$bb cp /capsule-init /newroot/sbin/capsule-init
# /keymap lo añade CapsuleOS al arrancar, según el teclado de Windows.
$bb rm -f /newroot/etc/capsule.keymap
[ -f /keymap ] && $bb cp /keymap /newroot/etc/capsule.keymap
$bb umount /dev /proc /sys
exec $bb switch_root /newroot /sbin/capsule-init
'@

$capsuleInit = @'
#!/bin/sh
mount -t devtmpfs dev /dev
mount -t proc proc /proc
mount -t sysfs sys /sys
hostname capsule
if [ -e /sys/class/net/eth0 ]; then
    ip link set lo up
    ip link set eth0 up
    udhcpc -i eth0 -q -n >/dev/null 2>&1 || echo "capsule: sin red"
fi
echo "Alpine $(cat /etc/alpine-release) en CapsuleOS. Escribe 'poweroff' para salir."
tty=ttyS0
# Si la máquina tiene pantalla (capsule --window), la sesión va en ella.
if grep -q 'console=tty0' /proc/cmdline; then
    tty=tty1
    if [ -s /etc/capsule.keymap ] && dumpkmap </dev/tty1 >/tmp/keymap; then
        while read -r offset low high; do
            printf "\\$low\\$high" | dd of=/tmp/keymap bs=1 seek=$offset conv=notrunc 2>/dev/null
        done </etc/capsule.keymap
        loadkmap </tmp/keymap || echo "capsule: no se pudo cargar el teclado"
    fi
fi
while true; do
    if [ $tty = tty1 ]; then
        setsid -c sh -l </dev/tty1 >/dev/tty1 2>&1
        continue
    fi
    # El puerto serie no informa del tamaño: resize se lo pregunta a la consola de Windows.
    setsid -c sh -c 'resize >/dev/null; exec sh -l' </dev/ttyS0 >/dev/ttyS0 2>&1
done
'@

foreach ($dir in "dev", "proc", "sys", "newroot", "modules") { Add-CpioEntry $dir $DirMode }
Add-CpioEntry "init" $ExeMode (Get-UnixScript $init)
Add-CpioEntry "capsule-init" $ExeMode (Get-UnixScript $capsuleInit)
Add-CpioEntry "busybox.static" $ExeMode ([IO.File]::ReadAllBytes((Resolve-Path $BusyBox)))
foreach ($file in Get-ChildItem "$work\modules" -File) {
    Add-CpioEntry "modules/$($file.Name)" $ExeMode ([IO.File]::ReadAllBytes($file.FullName))
}
Add-CpioEntry "rootfs.tar.gz" $ExeMode ([IO.File]::ReadAllBytes((Resolve-Path $RootFs)))
Save-Cpio $Output -Compress
Remove-Item -Recurse -Force $work
