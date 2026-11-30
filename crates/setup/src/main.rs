//! Programme d'installation de Hearth : un seul exécutable qui embarque le superviseur et la console,
//! demande confirmation, puis exécute `hearth install` (copie dans %LOCALAPPDATA%\Hearth\app, shell Windows, raccourcis).
//! Texte en français ou anglais selon la langue de Windows (ce petit programme n'a pas l'infrastructure de
//! traduction de la console : seulement ces deux langues, l'anglais restant le repli pour les autres).
#![windows_subsystem = "windows"]

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

use windows::core::HSTRING;
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_ICONINFORMATION, MB_ICONQUESTION, MB_YESNO, MB_OK, MB_ICONERROR};

const SUPERVISOR: &[u8] = include_bytes!("../../../target/release/hearth.exe");
const SHELL: &[u8] = include_bytes!("../../../target/release/hearth-shell.exe");

fn french() -> bool {
    let mut buf = [0u16; 85];
    let n = unsafe { windows::Win32::Globalization::GetUserDefaultLocaleName(&mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n.saturating_sub(1)]).to_lowercase().starts_with("fr")
}

fn message(text: &str, flags: windows::Win32::UI::WindowsAndMessaging::MESSAGEBOX_STYLE) -> bool {
    unsafe { MessageBoxW(None, &HSTRING::from(text), &HSTRING::from("Hearth"), flags) == IDYES }
}

fn installed_exe() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Hearth").join("app").join("hearth.exe")
}

fn main() {
    // `/S` : mise à jour silencieuse (déjà confirmée dans Hearth) : ni question ni message, puis seul
    // Hearth est relancé (pas de redémarrage du PC). En cas d'échec, `run()` a déjà tué le shell en place :
    // relancer quand même la copie installée (ancienne ou nouvelle) plutôt que laisser la session sans shell.
    if std::env::args().skip(1).any(|a| a.eq_ignore_ascii_case("/S") || a.eq_ignore_ascii_case("--silent")) {
        if let Err(e) = run() {
            let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Hearth");
            let _ = std::fs::write(dir.join("update-failed.log"), &e);
        }
        let _ = Command::new(installed_exe()).spawn();
        return;
    }
    let fr = french();
    let ask = if fr {
        "Installer Hearth ?\n\nHearth remplace le bureau Windows par une interface de console de jeu pour ce compte (effectif à la prochaine connexion ; vous pouvez aussi la lancer tout de suite sans vous déconnecter).\n\nPour annuler : utilisez « Hearth (bureau) » ou lancez « hearth.exe uninstall »."
    } else {
        "Install Hearth?\n\nHearth replaces the Windows desktop with a game-console interface for this user account (effective at next sign-in; you can also launch it right away without signing out).\n\nTo undo: use \"Hearth (desktop)\" or run \"hearth.exe uninstall\"."
    };
    if !message(ask, MB_YESNO | MB_ICONQUESTION) {
        return;
    }
    match run() {
        Ok(()) => {
            // Lancée tout de suite, la console tourne par-dessus le bureau Windows sans fermer la session ;
            // elle deviendra le shell au prochain démarrage de session grâce à la clé Winlogon déjà posée.
            let launch = if fr { "Hearth est installé et démarrera automatiquement à la prochaine connexion.\n\nLe lancer maintenant ?" } else { "Hearth is installed and will start automatically at next sign-in.\n\nLaunch it now?" };
            if message(launch, MB_YESNO | MB_ICONINFORMATION) {
                let _ = Command::new(installed_exe()).spawn();
            }
        }
        Err(e) => {
            let fail = if fr { format!("Installation échouée : {e}") } else { format!("Installation failed: {e}") };
            message(&fail, MB_OK | MB_ICONERROR);
        }
    }
}

fn run() -> Result<(), String> {
    let dir = std::env::temp_dir().join(format!("hearth-setup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("hearth.exe"), SUPERVISOR).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("hearth-shell.exe"), SHELL).map_err(|e| e.to_string())?;
    // Une ancienne version en cours d'exécution verrouille ses fichiers : le temps qu'elle libère sa
    // copie peut dépasser un court délai fixe sur une machine chargée (antivirus, disque lent) — on
    // retente plutôt que de risquer un échec intermittent de `install` juste après le `taskkill`.
    for p in ["hearth.exe", "hearth-shell.exe"] {
        let _ = Command::new("taskkill").args(["/F", "/IM", p]).creation_flags(0x0800_0000).output();
    }
    // Hearth tué d'office ne lève pas le masquage HidHide des manettes Sony : sans ça, elles restent
    // invisibles hors de Hearth (et ses copies Xbox ont disparu avec lui).
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    let hh = PathBuf::from(pf).join("Nefarius Software Solutions").join("HidHide");
    if let Some(cli) = [hh.join("HidHideCLI.exe"), hh.join("x64").join("HidHideCLI.exe")].into_iter().find(|p| p.is_file()) {
        let _ = Command::new(cli).arg("--cloak-off").creation_flags(0x0800_0000).output();
    }
    let mut last = Err("hearth.exe install".to_string());
    for attempt in 0..15 {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        match Command::new(dir.join("hearth.exe")).arg("install").status() {
            Ok(st) if st.success() => {
                last = Ok(());
                break;
            }
            Ok(_) => last = Err("hearth.exe install".into()),
            Err(e) => last = Err(e.to_string()),
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    last
}
