# Hearth (nom de code)

Shell console de jeu pour Windows 10/11 : remplace `explorer.exe` et transforme un PC en console navigable à la manette.

- Langage : Rust (`windows-rs`), UI : Slint.
- Cibles : `x86_64-pc-windows-msvc` (testé), `aarch64-pc-windows-msvc` (compatible).
- Suivi d'avancement : [PHASES.md](PHASES.md).

## Prérequis (machine Windows)

- rustup (toolchain stable MSVC)
- Visual Studio 2022 Build Tools, charge de travail « Développement Desktop C++ » + SDK Windows
- Git

## Compiler

```
cargo build --release
```

Binaires produits dans `target\release\` :

| Binaire | Rôle |
|---|---|
| `hearth.exe` | Superviseur, déclaré comme shell Windows. Lance `hearth-shell.exe` et le relance s'il plante (5 plantages en 60 s : repli sur le bureau). |
| `hearth-shell.exe` | Interface console plein écran (Slint). |

## Installer / désinstaller (utilisateur courant)

```
hearth.exe install     # copie dans %LOCALAPPDATA%\Hearth\app et remplace explorer pour cet utilisateur
hearth.exe uninstall   # rétablit explorer (garde le programme)
hearth.exe remove      # désinstallation complète, confirmée (comme « Désinstaller » dans les applications de Windows)
```

Désinstallation aussi depuis la console (Réglages > À propos > « Désinstaller Hearth ») ou Paramètres > Applications > Applications installées > Hearth : bureau Windows rétabli tout de suite, jeux et données gardés dans `%LOCALAPPDATA%\Hearth`.

Effet à la prochaine ouverture de session. Fonctionne sur Famille/Pro (clé `HKCU\...\Winlogon\Shell`).
Secours si l'interface ne s'affiche pas : Ctrl+Alt+Suppr → Gestionnaire des tâches → Exécuter `explorer`.

## Utilisation

- Manette Xbox : croix/stick = naviguer, A = valider, B = retour, Guide = accueil. DualSense/DualShock 4 : ✕ = valider, ○ = retour, PS = accueil. Clavier : flèches, Entrée, Échap, Début.
- Jeu Steam au lancement capricieux : menu du jeu > « Ouvrir dans Steam Big Picture » (ou menu « + » > « Steam Big Picture ») ; le bouton guide permet de revenir à Hearth ou de fermer Big Picture.
- Visuels d'un jeu : menu du jeu > « Visuels » : jaquette, fond et logo choisis séparément parmi les images SteamGridDB, ou image personnelle ; « Automatique » pour revenir au choix de Hearth.
- Mises à jour de Windows : avec celles des jeux, dans Téléchargements.
- Jeux Steam : un dialogue de Steam au lancement (contrat de licence, choix du mode de lancement…) passe devant la console avec le mode souris ; un jeu lancé directement depuis Steam est suivi comme s'il l'avait été par Hearth.
- Programmes ouverts (guide ou Réglages > À propos) : lanceurs et applications en arrière-plan avec leur mémoire, à afficher, fermer ou forcer à la manette.
- Manettes PlayStation (DualShock 4, DualSense) et Nintendo (Switch Pro, Joy-Con) : vues comme des manettes Xbox 360 grâce à [DS4Windows](https://github.com/schmaldeo/DS4Windows) (GPL-3.0), installé et lancé en arrière-plan par Hearth sans droits administrateur (mode portable dans `%LOCALAPPDATA%\Hearth\DS4Windows`, runtime .NET 8 privé dans `%LOCALAPPDATA%\Hearth\dotnet`), avec les pilotes libres ViGEmBus et HidHide (les vraies manettes sont cachées aux jeux, qui n'en voient qu'une). Hearth lit toutes les manettes en XInput ; le bandeau lumineux prend la couleur du thème.
- **Bureau** (icône du bas) : ouvre le bureau Windows. Le raccourci « Mode console » du bureau (`hearth.exe console`) ramène à la console.
- Jeux (provisoire, avant les boutiques) : `%LOCALAPPDATA%\Hearth\games.json`

```json
[{ "name": "Mon jeu", "exe": "C:\\Jeux\\jeu.exe", "args": [], "cover": "C:\\Jeux\\cover.png" }]
```

- Pendant un jeu, **Guide/PS** ouvre le menu guide (reprendre, accueil, fermer le jeu, son, luminosité, Wi-Fi, notifications). Jeux anti-triche ou en plein écran exclusif : le jeu est réduit et la console revient, sans overlay.
- Compatibilité par jeu : `crates/wm/compat.json` (`args`, `borderless`, `anticheat`, `ini`) ; dans `games.json`, `"anticheat": true` force le mode sans modification.
- Ajouter un jeu (bouton « + » ou version bureau) : exécutable `.exe`, ou script `.bat`, `.cmd`, `.ps1` (lancé par `cmd`/PowerShell, suivi comme un jeu).
- Menu d'un jeu (Options) : « Arguments de lancement » (ajoutés à la commande ; pour un jeu lancé par le client Steam, via `steam://run/<id>//<arguments>/`) et, pour les jeux Steam, « Options de lancement Steam » (options publiées par Steam, lues par SteamCMD sans compte : chaque argument se coche ou se décoche seul, un autre exécutable se choisit à part). Au premier démarrage d'un jeu Steam, une option qui évite son launcher (`-nolauncher`, `-skiplauncher`, `--skip-launcher`, `-bypasslauncher`, `-disablelauncher`, description « Skip launcher »…, ou `XLauncher.exe` → `X.exe` à côté) est appliquée d'office. Test : `cargo run -p stores --example launch_opts -- <appid>`.
- Installation des jeux Steam par le client Steam, sans fenêtre (`stores::steamclient`) : taille lue d'avance (SteamCMD anonyme), choix de la bibliothèque Steam ou d'un nouveau dossier `X:\SteamLibrary` sur un autre disque, manifeste « à installer » puis relance silencieuse de Steam (repli : sa fenêtre d'installation), progression dans Téléchargements (octets écrits par Steam), annulation. Steam gère prérequis, DLC, cloud et mises à jour. Jeux installés autrefois par SteamCMD : « Confier à Steam » dans leur menu.
- Test sans manette : Ctrl+Alt+Maj+F1..F12 = haut, bas, gauche, droite, valider, retour, guide, menu, Triangle, Carré, L1, R1 (`tools/dev.ps1` : `Press up|…|tri|sq|l1|r1`).
- Journal du superviseur : `%LOCALAPPDATA%\Hearth\supervisor.log`.
- Style : toutes les couleurs et tailles sont dans `Theme` (`crates/shell/ui/app.slint`).

## Machine de test (dev)

- `tools/enable-ssh.cmd` : à double-cliquer une fois sur la machine de test (active OpenSSH, autorise la clé de dev).
- Le code est poussé dans un dépôt nu `C:\dev\hearth.git` (remote `optiplex`) ; copie de travail : `C:\dev\hearth`.

## Première exécution, thème, logo
- Au premier lancement, un assistant guide la configuration (langue, affichage, son, réseau, manette, profil, thème, comptes, composants système). Il se relance depuis Réglages > À propos.
- Réglages > Thème : couleur d'accent (8 préréglages ou teinte libre) et fond (5 tons), appliqués immédiatement.
- Logo : `assets/` (SVG, PNG, `.ico`), régénérable avec `tools/make-logo.ps1`.
- Contrôle rapide : `. .\tools\check.ps1; Check`.
