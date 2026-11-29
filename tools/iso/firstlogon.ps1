# Première ouverture de session du compte « hearth » (FirstLogonCommands de autounattend.xml), élevé.
# Étape A (une fois) : composants, réglages console, fond d'écran, ouverture de session automatique.
# Étape B : téléchargement et installation de Hearth depuis GitHub. Sans Internet, une tâche planifiée
# relance cette étape à chaque ouverture de session jusqu'à réussite.
# Journal : %SystemRoot%\Setup\Hearth\firstlogon.log
param([switch]$Retry)
$ErrorActionPreference = 'Continue'
$src = Join-Path $env:SystemRoot 'Setup\Hearth'
Start-Transcript -Path (Join-Path $src 'firstlogon.log') -Append | Out-Null
$task = 'HearthInstall'

function Set-Reg($path, $name, $value, $type = 'DWord') {
    if (-not (Test-Path $path)) { New-Item -Path $path -Force | Out-Null }
    New-ItemProperty -Path $path -Name $name -Value $value -PropertyType $type -Force | Out-Null
}

if (-not $Retry) {
    # --- Composants système fournis dans l'image (silencieux) ---
    foreach ($f in Get-ChildItem (Join-Path $src 'extras') -ErrorAction SilentlyContinue) {
        Write-Host "extras : $($f.Name)"
        switch -Wildcard ($f.Name) {
            'vc_redist*' { Start-Process $f.FullName -ArgumentList '/install', '/quiet', '/norestart' -Wait }
            '*.msi'      { Start-Process msiexec -ArgumentList '/i', "`"$($f.FullName)`"", '/qn', '/norestart' -Wait }
            '*.exe'      { Start-Process $f.FullName -ArgumentList '/qn', '/norestart' -Wait }
        }
    }

    # --- Ouverture de session automatique, durable (compte sans mot de passe) ---
    $wl = 'HKLM:\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon'
    Set-Reg $wl 'AutoAdminLogon' '1' 'String'
    Set-Reg $wl 'DefaultUserName' 'hearth' 'String'
    Set-Reg $wl 'DefaultDomainName' $env:COMPUTERNAME 'String'
    Set-Reg $wl 'DefaultPassword' '' 'String'
    Remove-ItemProperty $wl -Name 'AutoLogonCount' -ErrorAction SilentlyContinue   # sans compteur : pour toujours
    Remove-ItemProperty $wl -Name 'AutoLogonSID' -ErrorAction SilentlyContinue
    # Pas d'écran de verrouillage ; jamais de veille écran/disque sur secteur ; démarrage rapide conservé.
    Set-Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\Personalization' 'NoLockScreen' 1
    powercfg /change monitor-timeout-ac 0
    powercfg /change disk-timeout-ac 0
    powercfg /change standby-timeout-ac 0
    # Smart App Control (bloque les exécutables non signés) ; Copilot, widgets, suggestions : désactivés.
    Set-Reg 'HKLM:\SYSTEM\CurrentControlSet\Control\CI\Policy' 'VerifiedAndReputablePolicyState' 0
    Set-Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsCopilot' 'TurnOffWindowsCopilot' 1
    Set-Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Dsh' 'AllowNewsAndInterests' 0
    Set-Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\CloudContent' 'DisableWindowsConsumerFeatures' 1
    # Mode Jeu ; pas de redémarrage automatique de Windows Update pendant une partie.
    Set-Reg 'HKCU:\Software\Microsoft\GameBar' 'AutoGameModeEnabled' 1
    Set-Reg 'HKLM:\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU' 'NoAutoRebootWithLoggedOnUsers' 1

    # --- Fond d'écran du compte : le logo Hearth ---
    $png = Join-Path $env:SystemRoot 'Web\Wallpaper\Hearth\hearth.png'
    if (Test-Path $png) {
        Set-Reg 'HKCU:\Control Panel\Desktop' 'Wallpaper' $png 'String'
        Set-Reg 'HKCU:\Control Panel\Desktop' 'WallpaperStyle' '10' 'String'   # remplir
        Set-Reg 'HKCU:\Control Panel\Desktop' 'TileWallpaper' '0' 'String'
        Add-Type -Namespace W -Name Spi -MemberDefinition '[DllImport("user32.dll",CharSet=CharSet.Unicode)] public static extern int SystemParametersInfo(int a,int b,string c,int d);'
        [void][W.Spi]::SystemParametersInfo(0x14, 0, $png, 3)   # SPI_SETDESKWALLPAPER, enregistré + diffusé
    }
}

# --- Étape B : Hearth depuis GitHub ---
function Install-Hearth {
    # Attente du réseau (jusqu'à 3 minutes).
    $url = 'https://github.com/Kosnix/hearth/releases/latest/download/Hearth-Setup.exe'
    $ok = $false
    for ($i = 0; $i -lt 36 -and -not $ok; $i++) {
        try { $ok = (Invoke-WebRequest 'https://github.com' -UseBasicParsing -TimeoutSec 5 -Method Head).StatusCode -lt 400 } catch { Start-Sleep 5 }
    }
    if (-not $ok) { Write-Host 'Pas de connexion à GitHub.'; return $false }
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
    $exe = Join-Path $env:TEMP 'Hearth-Setup.exe'
    try { Invoke-WebRequest $url -OutFile $exe -UseBasicParsing -TimeoutSec 300 } catch { Write-Host "Téléchargement impossible : $_"; return $false }
    # /S : installation silencieuse, qui programme elle-même un redémarrage dans 5 s : on l'annule pour finir d'abord.
    Start-Process $exe -ArgumentList '/S' -Wait
    shutdown /a 2>$null
    $hearth = Join-Path $env:LOCALAPPDATA 'Hearth\app\hearth.exe'
    if (-not (Test-Path $hearth)) { Write-Host 'hearth.exe absent après installation.'; return $false }
    & $hearth setup-admin   # autorisation administrateur (tâche planifiée), élevé ici : aucune invite
    return $true
}

if (Install-Hearth) {
    Unregister-ScheduledTask -TaskName $task -Confirm:$false -ErrorAction SilentlyContinue
    Stop-Transcript | Out-Null
    shutdown /r /t 10 /c "Hearth : fin de la configuration"
} else {
    # Nouvelle tentative à chaque ouverture de session (le bureau Windows reste utilisable pour brancher le Wi-Fi).
    $a = New-ScheduledTaskAction -Execute 'powershell.exe' -Argument "-NoProfile -ExecutionPolicy Bypass -File `"$src\firstlogon.ps1`" -Retry"
    $t = New-ScheduledTaskTrigger -AtLogOn -User "$env:COMPUTERNAME\$env:USERNAME"
    $p = New-ScheduledTaskPrincipal -UserId "$env:COMPUTERNAME\$env:USERNAME" -LogonType Interactive -RunLevel Highest
    Register-ScheduledTask -TaskName $task -Action $a -Trigger $t -Principal $p -Force | Out-Null
    Stop-Transcript | Out-Null
}
