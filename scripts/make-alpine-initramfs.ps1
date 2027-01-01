# Crea el initramfs que instala Alpine en un disco virtio y arranca desde el.
# Uso: .\scripts\make-alpine-initramfs.ps1 -Initramfs initramfs-virt -Modloop modloop-virt -RootFs alpine-minirootfs.tar.gz -BusyBox busybox
param(
    [Parameter(Mandatory)][string]$Initramfs,  # netboot/initramfs-virt de Alpine
    [Parameter(Mandatory)][string]$Modloop,    # netboot/modloop-virt (aporta el modulo ext4)
    [Parameter(Mandatory)][string]$RootFs,     # alpine-minirootfs-*.tar.gz
    [Parameter(Mandatory)][string]$BusyBox,    # BusyBox estatico (aporta mke2fs)
    [string]$Output = "alpine-initramfs"
)
$ErrorActionPreference = "Stop"
. "$PSScriptRoot\cpio.ps1"

$init = @'
#!/usr/bin/busybox sh
bb=/usr/bin/busybox
$bb mount -t devtmpfs dev /dev
$bb mount -t proc proc /proc
$bb mount -t sysfs sys /sys
fail() { echo "capsule: $1"; exec $bb sh; }

$bb modprobe virtio_blk
$bb modprobe virtio_net
$bb modprobe af_packet
# ext4 no va en el kernel ni en el initramfs: se carga desde el modloop.
$bb modprobe loop
$bb modprobe squashfs
$bb mkdir -p /modloop
$bb mount -t squashfs -o loop,ro /modloop-virt /modloop || fail "no se pudo abrir el modloop"
$bb mount --bind /modloop/modules /usr/lib/modules
$bb modprobe ext4 || fail "no se pudo cargar ext4"
[ -b /dev/vda ] || fail "no hay disco virtio (usa --disk <imagen>)"

$bb mkdir -p /newroot
if ! $bb mount -t ext4 /dev/vda /newroot 2>/dev/null; then
    # Solo se formatea un disco cuyo comienzo esta vacio.
    used=$($bb dd if=/dev/vda bs=4096 count=1 2>/dev/null | $bb tr -d '\000' | $bb wc -c)
    [ "$used" -eq 0 ] || fail "el disco tiene datos que no se reconocen; no se toca"
    echo "capsule: formateando el disco..."
    /busybox.static mke2fs /dev/vda >/dev/null || fail "no se pudo formatear"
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
while true; do
    setsid -c sh -l </dev/ttyS0 >/dev/ttyS0 2>&1
done
'@

Add-CpioEntry "init" $ExeMode (Get-UnixScript $init)
Add-CpioEntry "capsule-init" $ExeMode (Get-UnixScript $capsuleInit)
Add-CpioEntry "busybox.static" $ExeMode ([IO.File]::ReadAllBytes((Resolve-Path $BusyBox)))
Add-CpioEntry "modloop-virt" $ExeMode ([IO.File]::ReadAllBytes((Resolve-Path $Modloop)))
Add-CpioEntry "rootfs.tar.gz" $ExeMode ([IO.File]::ReadAllBytes((Resolve-Path $RootFs)))
Save-Cpio $Output ([IO.File]::ReadAllBytes((Resolve-Path $Initramfs)))
