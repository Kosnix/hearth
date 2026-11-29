# Teste dist\Hearth-Windows.iso dans une VM QEMU (UEFI, émulation logicielle si pas de virtualisation matérielle).
# Dot-source ce fichier (. tools\iso-vm.ps1), puis :
#   VmStart [-Fresh]          lance la VM (disque dans C:\vm ; -Fresh le recrée) ; fenêtre QEMU visible à l'écran
#   VmShot [nom]              capture d'écran de la VM -> C:\vm\shots\nom.png (renvoie le chemin)
#   VmKey enter | ret | tab | down | f10 ...   envoie une touche (noms QMP : ret, spc, tab, down, up, esc...)
#   VmType "texte"            tape du texte
#   VmStop                    arrête la VM
$Qemu = 'C:\Program Files\qemu'
$Vm = 'C:\vm'
$Iso = 'C:\dev\hearth\dist\Hearth-Windows.iso'
$QmpPort = 4444

function Invoke-Qmp([string[]]$cmds) {
    $c = New-Object Net.Sockets.TcpClient('127.0.0.1', $QmpPort)
    $s = $c.GetStream(); $r = New-Object IO.StreamReader $s; $w = New-Object IO.StreamWriter $s; $w.AutoFlush = $true
    [void]$r.ReadLine()
    $w.WriteLine('{"execute":"qmp_capabilities"}'); [void]$r.ReadLine()
    foreach ($m in $cmds) { $w.WriteLine($m); do { $l = $r.ReadLine() } while ($l -match '"event"') }
    $c.Close()
}

function VmStart([switch]$Fresh) {
    New-Item -ItemType Directory -Force "$Vm\shots" | Out-Null
    if ($Fresh -or -not (Test-Path "$Vm\disk.qcow2")) {
        & "$Qemu\qemu-img.exe" create -f qcow2 "$Vm\disk.qcow2" 40G | Out-Null
        Copy-Item "$Qemu\share\edk2-i386-vars.fd" "$Vm\vars.fd" -Force
    }
    $a = @(
        '-machine', 'q35', '-accel', 'tcg,thread=multi', '-cpu', 'max', '-smp', '4', '-m', '4096',
        '-drive', "if=pflash,format=raw,readonly=on,file=$Qemu\share\edk2-x86_64-code.fd",
        '-drive', "if=pflash,format=raw,file=$Vm\vars.fd",
        '-drive', "file=$Vm\disk.qcow2,if=none,id=hd,format=qcow2", '-device', 'nvme,drive=hd,serial=hearth0',
        '-drive', "file=$Iso,media=cdrom,if=none,id=cd,readonly=on", '-device', 'ide-cd,drive=cd,bootindex=1',
        '-device', 'VGA,vgamem_mb=64', '-device', 'qemu-xhci', '-device', 'usb-tablet', '-device', 'usb-kbd',
        '-nic', 'user,model=e1000e',
        '-rtc', 'base=localtime',
        '-qmp', "tcp:127.0.0.1:$QmpPort,server,nowait",
        '-display', 'sdl', '-name', 'Hearth ISO test'
    )
    # PowerShell 5.1 ne met pas de guillemets autour des arguments contenant des espaces (C:\Program Files).
    $a = $a | ForEach-Object { if ($_ -match ' ') { "`"$_`"" } else { $_ } }
    Start-Process "$Qemu\qemu-system-x86_64.exe" -ArgumentList $a -WindowStyle Normal -RedirectStandardError "$Vm\qemu-err.txt"
}

function VmShot([string]$name = 'shot') {
    $f = "$Vm\shots\$name.png"
    Invoke-Qmp @("{`"execute`":`"screendump`",`"arguments`":{`"filename`":`"$($f.Replace('\','/'))`",`"format`":`"png`"}}")
    Start-Sleep -Milliseconds 500
    $f
}

function VmKey([string]$k) {
    Invoke-Qmp @("{`"execute`":`"send-key`",`"arguments`":{`"keys`":[{`"type`":`"qcode`",`"data`":`"$k`"}]}}")
}

function VmType([string]$text) {
    foreach ($ch in $text.ToCharArray()) {
        $k = if ($ch -eq ' ') { 'spc' } elseif ($ch -eq '.') { 'dot' } elseif ($ch -eq '\') { 'backslash' } elseif ($ch -match '[a-zA-Z0-9]') { "$ch".ToLower() } else { continue }
        VmKey $k
    }
}

function VmStop { Invoke-Qmp @('{"execute":"quit"}') }
