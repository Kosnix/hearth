<#
Fabrique dist\Hearth-Windows.iso : un Windows 11 qui s'installe sans question (sauf le choix du disque),
ouvre une session automatique et démarre directement dans Hearth.

À partir d'un ISO Windows officiel que l'on fournit (Hearth ne redistribue pas Windows).
À lancer dans PowerShell ÉLEVÉ (DISM et le montage d'images l'exigent).

  tools\make-iso.ps1 -SourceIso D:\iso\Win11_LTSC.iso
  tools\make-iso.ps1 -SourceIso ... -ListEditions          # liste les éditions de l'image puis s'arrête
  tools\make-iso.ps1 -SourceIso ... -Edition 'Windows 11 Pro' -Lang en-US -Keyboard 0409:00000409
Hearth n'est pas embarqué : il est téléchargé depuis GitHub (Kosnix/hearth, dernière release) au premier démarrage,
la machine doit donc avoir Internet à ce moment-là (nouvelle tentative à chaque ouverture de session sinon).
Options : -ProductKey (sinon aucune clé : activation à faire ensuite), -Work (dossier de travail, 15 Go libres nécessaires), -Out.
Fichiers facultatifs dans tools\iso\extras\ : installés en silence au premier démarrage (ex. ViGEmBus*.msi).
#>
param(
    [Parameter(Mandatory)][string]$SourceIso,
    [string]$Edition,
    [string]$Lang = 'fr-FR',
    [string]$Keyboard = '040c:0000040c',
    [string]$TimeZone = 'Romance Standard Time',
    [string]$ProductKey,
    [string]$Out,
    [string]$Work = "$env:TEMP\hearth-iso",
    [switch]$ListEditions
)
$ErrorActionPreference = 'Stop'
Set-Location "$PSScriptRoot\.."
if (-not $Out) { $Out = (Join-Path (Get-Location) 'dist\Hearth-Windows.iso') }

function Invoke-Native([string]$cmd) { cmd /c "$cmd 2>&1" | Out-Host; if ($LASTEXITCODE) { throw "$cmd : code $LASTEXITCODE" } }

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) { throw "Lancer ce script dans un PowerShell administrateur." }
if (-not (Test-Path $SourceIso)) { throw "ISO introuvable : $SourceIso" }

# --- 1. Monter l'ISO source et lire ses éditions ---
$img = Mount-DiskImage -ImagePath (Resolve-Path $SourceIso) -PassThru
$drive = ($img | Get-Volume).DriveLetter + ':'
try {
    $wimSrc = "$drive\sources\install.wim"
    if (-not (Test-Path $wimSrc)) { $wimSrc = "$drive\sources\install.esd" }
    if (-not (Test-Path $wimSrc)) { throw "ni install.wim ni install.esd dans l'ISO" }
    $editions = Get-WindowsImage -ImagePath $wimSrc
    if ($ListEditions) { $editions | Select-Object ImageIndex, ImageName, @{n = 'Go'; e = { [math]::Round($_.ImageSize / 1GB, 1) } } | Format-Table; return }
    if (-not $Edition) {
        if ($editions.Count -eq 1) { $Edition = $editions[0].ImageName }
        else { throw "Plusieurs éditions, précisez -Edition (voir -ListEditions) : $($editions.ImageName -join ' | ')" }
    }
    $ed = $editions | Where-Object { $_.ImageName -eq $Edition }
    if (-not $ed) { throw "Édition « $Edition » absente. Disponibles : $($editions.ImageName -join ' | ')" }
    Write-Host "Édition : $($ed.ImageName) (index $($ed.ImageIndex))"

    # --- 3. Copie de l'ISO dans le dossier de travail ---
    if (Test-Path $Work) { Remove-Item $Work -Recurse -Force }
    $iso = Join-Path $Work 'iso'; $mnt = Join-Path $Work 'mnt'
    New-Item -ItemType Directory -Force $iso, $mnt | Out-Null
    Write-Host "Copie de l'ISO ($drive) vers $iso ..."
    robocopy "$drive\" $iso /E /NFL /NDL /NJH /NJS /NP /XF install.wim install.esd | Out-Null
    if ($LASTEXITCODE -ge 8) { throw "robocopy : code $LASTEXITCODE" }   # 0..7 = succès

    # --- 4. Extraire l'édition choisie en un install.wim propre (un seul index, ESD converti) ---
    Export-WindowsImage -SourceImagePath $wimSrc -SourceIndex $ed.ImageIndex -DestinationImagePath (Join-Path $iso 'sources\install.wim') -CompressionType Maximum | Out-Null
} finally {
    Dismount-DiskImage -ImagePath (Resolve-Path $SourceIso) | Out-Null
}
$wim = Join-Path $iso 'sources\install.wim'
$LASTEXITCODE = 0

# --- 5. Personnalisation de l'image ---
Mount-WindowsImage -ImagePath $wim -Index 1 -Path $mnt | Out-Null
try {
    $setup = Join-Path $mnt 'Windows\Setup\Hearth'
    New-Item -ItemType Directory -Force "$setup\extras" | Out-Null
    Copy-Item tools\iso\firstlogon.ps1 $setup
    # Hearth n'est PAS dans l'image : firstlogon.ps1 le télécharge depuis GitHub (dernière release).
    # Fond d'écran du compte : logo Hearth centré sur fond sombre (2560x1440), généré ici.
    Add-Type -AssemblyName System.Drawing
    $wall = New-Object Drawing.Bitmap 2560, 1440
    $g = [Drawing.Graphics]::FromImage($wall)
    $g.Clear([Drawing.ColorTranslator]::FromHtml('#141414'))
    $g.InterpolationMode = 'HighQualityBicubic'
    $logo = [Drawing.Image]::FromFile((Resolve-Path assets\logo-512.png))
    $g.DrawImage($logo, (2560 - 512) / 2, (1440 - 512) / 2, 512, 512)
    New-Item -ItemType Directory -Force "$mnt\Windows\Web\Wallpaper\Hearth" | Out-Null
    $wall.Save("$mnt\Windows\Web\Wallpaper\Hearth\hearth.png", [Drawing.Imaging.ImageFormat]::Png)
    $logo.Dispose(); $g.Dispose(); $wall.Dispose()
    # Composants système : VC++ (Hearth et la plupart des jeux), plus ce que l'on dépose dans tools\iso\extras.
    $cache = 'tools\iso\cache'; New-Item -ItemType Directory -Force $cache | Out-Null
    $vc = "$cache\vc_redist.x64.exe"
    if (-not (Test-Path $vc)) {
        try { Invoke-WebRequest 'https://aka.ms/vs/17/release/vc_redist.x64.exe' -OutFile $vc -UseBasicParsing }
        catch { Write-Warning "VC++ non téléchargé ($_) : à placer dans $cache" }
    }
    if (Test-Path $vc) { Copy-Item $vc "$setup\extras" }
    if (Test-Path tools\iso\extras) { Copy-Item tools\iso\extras\* "$setup\extras" -Recurse -Force }

    # Applications empaquetées inutiles sur une console (sans effet si l'édition n'en a pas, ex. LTSC).
    $keep = 'Microsoft.WindowsStore|Microsoft.DesktopAppInstaller|Microsoft.XboxGamingOverlay|Microsoft.XboxIdentityProvider|Microsoft.XboxSpeechToTextOverlay|Microsoft.GamingApp|Microsoft.VCLibs|Microsoft.NET|Microsoft.UI.Xaml|Microsoft.WindowsTerminal|Microsoft.Paint|Microsoft.Windows.Photos|Microsoft.WindowsNotepad|Microsoft.SecHealthUI|Microsoft.HEIFImageExtension|Microsoft.WebpImageExtension|Microsoft.VP9VideoExtensions|Microsoft.WebMediaExtensions|MicrosoftWindows.Client'
    Get-AppxProvisionedPackage -Path $mnt | Where-Object { $_.DisplayName -notmatch $keep } | ForEach-Object {
        Write-Host "retiré : $($_.DisplayName)"
        Remove-AppxProvisionedPackage -Path $mnt -PackageName $_.PackageName | Out-Null
    }
} catch { Dismount-WindowsImage -Path $mnt -Discard | Out-Null; throw }
Dismount-WindowsImage -Path $mnt -Save | Out-Null
# Recompression finale de l'image (Export réduit la taille après les retraits).
$wim2 = "$wim.tmp"
Export-WindowsImage -SourceImagePath $wim -SourceIndex 1 -DestinationImagePath $wim2 -CompressionType Maximum | Out-Null
Move-Item $wim2 $wim -Force

# --- 6. Réponses automatiques à la racine de l'ISO ---
$xml = Get-Content tools\iso\autounattend.xml -Raw -Encoding UTF8
$key = if ($ProductKey) { "        <ProductKey><Key>$ProductKey</Key></ProductKey>" } else { '' }
$xml = $xml.Replace('@LANG@', $Lang).Replace('@KEYBOARD@', $Keyboard).Replace('@TIMEZONE@', $TimeZone).Replace('@EDITION@', $Edition).Replace('@PRODUCTKEY@', $key)
[IO.File]::WriteAllText((Join-Path $iso 'autounattend.xml'), $xml, (New-Object Text.UTF8Encoding $false))

# --- 7. ISO amorçable BIOS + UEFI (oscdimg, fourni par le Windows ADK) ---
$osc = (Get-Command oscdimg.exe -ErrorAction SilentlyContinue).Source
if (-not $osc) {
    $osc = Get-ChildItem "${env:ProgramFiles(x86)}\Windows Kits\10\Assessment and Deployment Kit\Deployment Tools" -Recurse -Filter oscdimg.exe -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty FullName
}
if (-not $osc) { throw "oscdimg introuvable : winget install Microsoft.WindowsADK (composant « Outils de déploiement »)." }
New-Item -ItemType Directory -Force (Split-Path $Out) | Out-Null
$boot = "2#p0,e,b`"$iso\boot\etfsboot.com`"#pEF,e,b`"$iso\efi\microsoft\boot\efisys_noprompt.bin`""
if (-not (Test-Path "$iso\efi\microsoft\boot\efisys_noprompt.bin")) { $boot = $boot.Replace('efisys_noprompt.bin', 'efisys.bin') }
Invoke-Native "`"$osc`" -m -o -u2 -udfver102 -bootdata:$boot -l`"HEARTH`" `"$iso`" `"$Out`""
Remove-Item $Work -Recurse -Force
Get-Item $Out | Select-Object FullName, @{n = 'Go'; e = { [math]::Round($_.Length / 1GB, 2) } }
