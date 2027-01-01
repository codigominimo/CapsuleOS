# Escritura de archivos cpio "newc", el formato de los initramfs de Linux.
$script:CpioStream = New-Object IO.MemoryStream
$script:CpioInode = 0
$DirMode = 0x41ED   # directorio 0755
$ExeMode = 0x81ED   # fichero 0755

function Add-CpioEntry([string]$Name, [int]$Mode, [byte[]]$Data = @()) {
    $script:CpioInode++
    $nameBytes = [Text.Encoding]::ASCII.GetBytes("$Name`0")
    # ino, mode, uid, gid, nlink, mtime, size, 4 x dev, namesize, check
    $fields = [int[]]@($script:CpioInode, $Mode, 0, 0, 1, 0, $Data.Length, 0, 0, 0, 0, $nameBytes.Length, 0)
    $header = "070701" + (($fields | ForEach-Object { '{0:X8}' -f $_ }) -join '')
    $headerBytes = [Text.Encoding]::ASCII.GetBytes($header)
    $s = $script:CpioStream
    $s.Write($headerBytes, 0, $headerBytes.Length)
    $s.Write($nameBytes, 0, $nameBytes.Length)
    while ($s.Length % 4) { $s.WriteByte(0) }
    if ($Data.Length) { $s.Write($Data, 0, $Data.Length) }
    while ($s.Length % 4) { $s.WriteByte(0) }
}

function Get-UnixScript([string]$Text) {
    [Text.Encoding]::ASCII.GetBytes($Text.Replace("`r`n", "`n") + "`n")
}

# Termina el archivo y lo escribe, opcionalmente a continuacion de otro initramfs.
function Save-Cpio([string]$Output, [byte[]]$Prefix = @(), [switch]$Compress) {
    Add-CpioEntry "TRAILER!!!" 0
    $file = New-Object IO.MemoryStream
    $file.Write($Prefix, 0, $Prefix.Length)
    while ($file.Length % 4) { $file.WriteByte(0) }
    if ($Compress) {
        $gzip = New-Object IO.Compression.GZipStream($file, [IO.Compression.CompressionLevel]::Optimal, $true)
        $script:CpioStream.WriteTo($gzip)
        $gzip.Dispose()
    } else {
        $script:CpioStream.WriteTo($file)
    }
    $path = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($Output)
    [IO.File]::WriteAllBytes($path, $file.ToArray())
    "$path ($($file.Length) bytes)"
}
