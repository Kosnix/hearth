# ISO Windows pour Hearth

`tools\make-iso.ps1` (PowerShell administrateur) transforme un ISO Windows 11 officiel en `dist\Hearth-Windows.iso` :
installation sans question (sauf le disque), session automatique du compte local `hearth`, Hearth installé comme shell au premier démarrage.

Hearth n'est pas dans l'ISO : `firstlogon.ps1` télécharge `Hearth-Setup.exe` (dernière release GitHub `Kosnix/hearth`), l'installe en silence puis lance `setup-admin` ; sans Internet, une tâche planifiée `HearthInstall` réessaie à chaque ouverture de session.

Compte `hearth` : créé par l'installation, sans mot de passe, ouverture de session automatique permanente (autounattend + clés Winlogon), fond d'écran = logo Hearth (`C:\Windows\Web\Wallpaper\Hearth\hearth.png`, généré par make-iso).

Prérequis : ISO source fourni (Hearth ne redistribue pas Windows), Windows ADK (`winget install Microsoft.WindowsADK`, composant Outils de déploiement, pour `oscdimg`), ~15 Go libres.

    tools\make-iso.ps1 -SourceIso D:\iso\Win11_LTSC.iso -ListEditions
    tools\make-iso.ps1 -SourceIso D:\iso\Win11_LTSC.iso -Edition "<nom exact>"

Déroulé de l'installation : autounattend.xml (langue, contournement TPM/RAM, choix du disque manuel) -> compte `hearth`
-> `firstlogon.ps1` (VC++, ViGEmBus si déposé dans `tools\iso\extras`, réglages console, `hearth install`, `setup-admin`) -> redémarrage -> Hearth et son assistant de première exécution (Wi-Fi, langue).
Journal sur la machine : `C:\Windows\Setup\Hearth\firstlogon.log`.

Limites connues : LTSC n'a pas winget (Hearth l'utilise pour installer Steam/Epic/GOG : à traiter) ; activation à faire avec sa propre clé (`-ProductKey` possible) ; ISO LTSC non gratuit hors évaluation de 90 jours.

