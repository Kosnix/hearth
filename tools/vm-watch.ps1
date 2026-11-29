# Prend une capture de la VM chaque minute et signale chaque changement d'écran (à lancer via Monitor).
. "$PSScriptRoot\iso-vm.ps1"
$last = ''; $n = 0
while (Get-Process qemu-system-x86_64 -ErrorAction SilentlyContinue) {
    $n++
    try {
        $f = VmShot ('w{0:D4}' -f $n)
        $h = (Get-FileHash $f).Hash
        if ($h -ne $last) { $last = $h; Write-Output ('{0:HH:mm:ss} changement : {1}' -f (Get-Date), $f) } else { Remove-Item $f -ErrorAction SilentlyContinue }
    } catch {}
    Start-Sleep 60
}
'VM arretee'
