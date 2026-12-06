//! Superviseur : déclaré comme shell Windows, lance et relance hearth-shell.exe.
//! `hearth install|uninstall` bascule le shell de l'utilisateur courant ; `hearth console` quitte le bureau.
#![windows_subsystem = "windows"]

use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};
use std::{env, fs, thread};

/// CREATE_NO_WINDOW : sans ça, une fenêtre PowerShell apparaît brièvement à l'écran et prend le focus
/// (la manette ne répond plus tant qu'elle est devant, puisque Hearth n'est alors plus au premier plan).
const NO_WINDOW: u32 = 0x0800_0000;

use windows::core::{w, HSTRING, PCWSTR};
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::System::Registry::{RegDeleteKeyValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD, REG_SZ};
use windows::Win32::System::Threading::{CreateEventW, OpenEventW, SetEvent, WaitForSingleObject, EVENT_MODIFY_STATE, INFINITE};
use windows::Win32::UI::WindowsAndMessaging::GetShellWindow;

const EXIT_DESKTOP: i32 = 10; // cf. hearth-shell
const CONSOLE_EVENT: PCWSTR = w!(r"Local\HearthConsoleMode");
const WINLOGON: &str = r"Software\Microsoft\Windows NT\CurrentVersion\Winlogon";
const SHELL_EXE: &str = "hearth-shell.exe";
const MAX_CRASHES: usize = 5; // en CRASH_WINDOW, avant repli sur le bureau
const CRASH_WINDOW: Duration = Duration::from_secs(60);
const MAX_RESTARTS: usize = 8; // en LOOP_WINDOW, toutes causes confondues
const LOOP_WINDOW: Duration = Duration::from_secs(300);

fn main() {
    match env::args().nth(1).as_deref() {
        Some("install") => cli(install()),
        Some("uninstall") => cli(uninstall()),
        Some("remove") => remove(env::args().nth(2).as_deref() == Some("--yes")),
        Some("setup-admin") => cli(setup_admin()),
        Some("elevated") => elevated(),
        Some("console") => unsafe {
            if let Ok(ev) = OpenEventW(EVENT_MODIFY_STATE, false, CONSOLE_EVENT) {
                let _ = SetEvent(ev);
            }
        },
        _ => supervise(),
    }
}

fn supervise() {
    apply_config();
    let shell = exe_dir().join(SHELL_EXE);
    let event = create_console_event();
    let mut crashes: Vec<Instant> = Vec::new();
    let mut restarts: Vec<Instant> = Vec::new();
    // Masquage resté actif d'une session précédente (superviseur tué par une mise à jour, plantage) :
    // levé tout de suite, la console le remet en place pour elle seule.
    hidhide_release();
    loop {
        apply_staged();
        // Après un plantage récent (dans la minute), on retente avec le rendu logiciel (au cas où le rendu
        // GPU Skia serait en cause) ; au-delà, retour au rendu normal (profil changé, retour du bureau…).
        let mut cmd = Command::new(&shell);
        if crashes.iter().any(|t| t.elapsed() < CRASH_WINDOW) {
            cmd.env("HEARTH_BACKEND", "winit-software");
        }
        let code = run_watched(&mut cmd);
        // Quelle que soit la sortie : les manettes Sony redeviennent visibles hors de Hearth.
        hidhide_release();
        // Le shell masque le curseur hors de Hearth : on le rétablit à chaque sortie (plantage, retour au bureau).
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
                windows::Win32::UI::WindowsAndMessaging::SPI_SETCURSORS,
                0,
                None,
                windows::Win32::UI::WindowsAndMessaging::SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
            );
        }
        // Garde-fou : relances répétées (plantages espacés ou relances demandées en boucle) → bureau.
        // Un changement de profil (code 11), demandé par l'utilisateur, ne compte pas.
        restarts.retain(|t| t.elapsed() < LOOP_WINDOW);
        if code != EXIT_DESKTOP && code != 0 && code != 11 {
            restarts.push(Instant::now());
            if restarts.len() >= MAX_RESTARTS {
                log(&format!("relances en boucle (code {code}) : repli sur le bureau"));
                restarts.clear();
                crashes.clear();
                desktop_until_console(event);
                continue;
            }
        }
        if code == 11 {
            log("changement de profil");
            continue;
        }
        if code == EXIT_DESKTOP || code == 0 {
            log("retour au bureau demandé");
            desktop_until_console(event);
            continue;
        }
        log(&format!("shell terminé (code {code}), relance"));
        crashes.retain(|t| t.elapsed() < CRASH_WINDOW);
        crashes.push(Instant::now());
        if crashes.len() >= MAX_CRASHES {
            log("trop de plantages : repli sur le bureau");
            crashes.clear();
            desktop_until_console(event);
            continue;
        }
        thread::sleep(Duration::from_millis(500 * crashes.len() as u64));
    }
}

/// Lance la console et attend sa fin. Si sa fenêtre ne répond plus pendant 20 s d'affilée (fil de
/// l'interface bloqué), elle est arrêtée : traité comme un plantage, d'où une relance en rendu logiciel.
/// (Un rendu figé mais une interface qui répond est détecté par la console elle-même : code 12.)
fn run_watched(cmd: &mut Command) -> i32 {
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowThreadProcessId, IsHungAppWindow};
    let Ok(mut child) = cmd.spawn() else { return -1 };
    let mut hung = 0;
    loop {
        if let Ok(Some(st)) = child.try_wait() {
            return st.code().unwrap_or(-1);
        }
        thread::sleep(Duration::from_secs(2));
        let frozen = unsafe {
            FindWindowW(None, w!("Hearth")).ok().filter(|h| !h.is_invalid()).is_some_and(|h| {
                let mut pid = 0u32;
                GetWindowThreadProcessId(h, Some(&mut pid));
                pid == child.id() && IsHungAppWindow(h).as_bool()
            })
        };
        hung = if frozen { hung + 1 } else { 0 };
        if hung >= 10 {
            log("console sans réponse depuis 20 s : arrêtée");
            let _ = child.kill();
            let _ = child.wait();
            return -2;
        }
    }
}

/// Créé l'évènement nommé qui reçoit le signal de `hearth console`. Ce process est le shell Windows
/// de la session : un `panic!` ici tuerait le bureau de l'utilisateur jusqu'à relance de session. En
/// cas d'échec transitoire (quota de handles épuisé…) on retente, et seulement en tout dernier
/// recours on se rabat sur un évènement anonyme (la bascule console/bureau par `hearth console` ne
/// fonctionnera plus, mais `WaitForSingleObject` reste valide : pas de panique ni de boucle folle).
fn create_console_event() -> windows::Win32::Foundation::HANDLE {
    for attempt in 0..5 {
        match unsafe { CreateEventW(None, false, false, CONSOLE_EVENT) } {
            Ok(h) => return h,
            Err(e) => {
                log(&format!("CreateEventW a échoué (essai {attempt}) : {e}"));
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
    unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.expect("CreateEventW (repli anonyme)")
}

/// Ouvre explorer et attend `hearth console`. Si un shell existe déjà (superviseur lancé
/// hors Winlogon, en test), on ne touche pas à explorer.

/// DS4Windows (lancé par la console) fermé proprement : hors de Hearth, les manettes PlayStation/Nintendo
/// redeviennent elles-mêmes (pas de copie Xbox en double avec le masquage levé).
fn ds4w_stop() {
    let exe = data_dir().join("DS4Windows").join("DS4Windows.exe");
    let dotnet = data_dir().join("dotnet");
    if exe.is_file() {
        let _ = Command::new(&exe)
            .args(["-command", "shutdown"])
            .current_dir(data_dir().join("DS4Windows"))
            .env("DOTNET_ROOT", &dotnet)
            .env("DOTNET_ROOT_X64", &dotnet)
            .env("DOTNET_MULTILEVEL_LOOKUP", "0")
            .creation_flags(NO_WINDOW)
            .status();
    }
}
fn desktop_until_console(event: windows::Win32::Foundation::HANDLE) {
    ds4w_stop();
    let own_explorer = unsafe { GetShellWindow() }.is_invalid();
    if own_explorer {
        let _ = Command::new("explorer.exe").spawn();
    }
    unsafe { WaitForSingleObject(event, INFINITE) };
    if own_explorer {
        close_explorer();
    }
    log("retour en mode console");
}

/// Retour en mode console : une copie de fichiers en cours (fenêtre de progression d'explorer) est
/// d'abord attendue, puis explorer est prié de quitter, et seulement arrêté de force s'il traîne.
fn close_explorer() {
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW};
    let busy = || unsafe { FindWindowW(w!("OperationStatusWindow"), PCWSTR::null()) }.is_ok_and(|h| !h.is_invalid());
    for _ in 0..1800 {
        if !busy() {
            break;
        }
        thread::sleep(Duration::from_secs(1));
    }
    if let Ok(tray) = unsafe { FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null()) } {
        // Message de « Quitter l'Explorateur » (Ctrl+Maj+clic droit sur la barre des tâches).
        let _ = unsafe { PostMessageW(Some(tray), 0x5B4, WPARAM(0), LPARAM(0)) };
    }
    for _ in 0..20 {
        thread::sleep(Duration::from_millis(250));
        let up = Command::new("tasklist").args(["/fi", "imagename eq explorer.exe", "/nh"]).creation_flags(NO_WINDOW).output().is_ok_and(|o| String::from_utf8_lossy(&o.stdout).to_lowercase().contains("explorer.exe"));
        if !up {
            return;
        }
    }
    let _ = Command::new("taskkill").args(["/f", "/im", "explorer.exe"]).creation_flags(NO_WINDOW).status();
}

/// Réappliquée à chaque démarrage : les mises à jour Windows peuvent la réactiver.
fn apply_config() {
    for (key, name) in [
        (r"Software\Microsoft\GameBar", "UseNexusForGameBarEnabled"), // bouton guide -> Game Bar
        (r"Software\Microsoft\Windows\CurrentVersion\GameDVR", "AppCaptureEnabled"),
        (r"System\GameConfigStore", "GameDVR_Enabled"),
    ] {
        if let Err(e) = set_dword(key, name, 0) {
            log(&format!("registre {key}\\{name} : {e}"));
        }
    }
}

const ICON: &[u8] = include_bytes!("../../../assets/hearth.ico");

fn install() -> Result<String, String> {
    let dst = data_dir().join("app");
    fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
    for f in ["hearth.exe", SHELL_EXE] {
        fs::copy(exe_dir().join(f), dst.join(f)).map_err(|e| format!("copie de {f} : {e}"))?;
    }
    let exe = dst.join("hearth.exe");
    set_string(WINLOGON, "Shell", &exe.to_string_lossy()).map_err(|e| e.to_string())?;
    // Icône du raccourci : le logo Hearth embarqué (remplace l'ancienne icône générée).
    let _ = fs::write(data_dir().join("hearth.ico"), ICON);
    let script = data_dir().join("shortcut.ps1");
    // BOM : PowerShell 5.1 lit sinon le script en ANSI.
    fs::write(&script, format!("\u{feff}{}", include_str!("shortcut.ps1"))).map_err(|e| e.to_string())?;
    let _ = Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(&script)
        .arg("-Exe")
        .arg(&exe)
        .arg("-Icon")
        .arg(data_dir().join("hearth.ico"))
        .creation_flags(NO_WINDOW)
        .status();
    register_uninstall(&dst);
    Ok(format!("Installé dans {}. Actif à la prochaine ouverture de session.", dst.display()))
}

/// Entrée « Hearth » des applications installées de Windows (par utilisateur, sans droits
/// administrateur) ; « Désinstaller » y lance `hearth.exe remove`. Réécrite à chaque mise à jour.
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Hearth";

fn register_uninstall(dir: &std::path::Path) {
    let exe = dir.join("hearth.exe");
    let kb: u64 = fs::read_dir(dir).map(|d| d.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum::<u64>() / 1024).unwrap_or(0);
    let strings = [
        ("DisplayName", "Hearth".to_string()),
        ("DisplayVersion", include_str!("../../../VERSION").trim().to_string()),
        ("Publisher", "Hearth".to_string()),
        ("DisplayIcon", data_dir().join("hearth.ico").to_string_lossy().into_owned()),
        ("InstallLocation", dir.to_string_lossy().into_owned()),
        ("UninstallString", format!("\"{}\" remove", exe.display())),
        ("URLInfoAbout", "https://github.com/Kosnix/hearth".to_string()),
    ];
    for (name, v) in strings {
        if let Err(e) = set_string(UNINSTALL_KEY, name, &v) {
            log(&format!("registre {UNINSTALL_KEY}\\{name} : {e}"));
        }
    }
    let _ = set_dword(UNINSTALL_KEY, "NoModify", 1);
    let _ = set_dword(UNINSTALL_KEY, "NoRepair", 1);
    let _ = set_dword(UNINSTALL_KEY, "EstimatedSize", kb.min(u32::MAX as u64) as u32);
}

/// Désinstallation complète (applications de Windows, ou console avec `--yes` après sa propre
/// confirmation) : bureau Windows rétabli tout de suite, console arrêtée, programme supprimé. Les jeux,
/// la bibliothèque et les réglages (%LOCALAPPDATA%\Hearth) restent : ils peuvent contenir des jeux.
fn remove(confirmed: bool) {
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_DEFBUTTON2, MB_ICONINFORMATION, MB_ICONQUESTION, MB_OK, MB_YESNO};
    let fr = fr();
    let ask = if fr {
        "Désinstaller Hearth ?\n\nLe bureau Windows est rétabli tout de suite et la console est fermée.\n\nVos jeux, votre bibliothèque et vos réglages restent dans le dossier de Hearth : vous pourrez le supprimer ensuite si vous n'en avez plus besoin."
    } else {
        "Uninstall Hearth?\n\nThe Windows desktop is restored right away and the console is closed.\n\nYour games, library and settings stay in the Hearth folder: you can delete it afterwards if you no longer need it."
    };
    if !confirmed && unsafe { MessageBoxW(None, &HSTRING::from(ask), w!("Hearth"), MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2) } != IDYES {
        return;
    }
    log("désinstallation demandée");
    let r = uninstall();
    // Raccourci de la version bureau (celui du mode console est retiré par `uninstall`).
    let ps = "Remove-Item ([Environment]::GetFolderPath('Desktop')+'\\Hearth (bureau).lnk') -EA SilentlyContinue";
    let _ = Command::new("powershell").args(["-NoProfile", "-Command", ps]).creation_flags(NO_WINDOW).status();
    let _ = unsafe { windows::Win32::System::Registry::RegDeleteTreeW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY)) };
    // Console et superviseur arrêtés (pas ce processus), puis bureau Windows s'il n'y en a pas.
    let me = std::process::id().to_string();
    let _ = Command::new("taskkill").args(["/f", "/im", SHELL_EXE]).creation_flags(NO_WINDOW).status();
    let _ = Command::new("taskkill").args(["/f", "/im", "hearth.exe", "/fi"]).arg(format!("PID ne {me}")).creation_flags(NO_WINDOW).status();
    hidhide_release();
    // Windows relance parfois lui-même le shell (désormais explorer) quand le superviseur s'arrête.
    thread::sleep(Duration::from_secs(2));
    if unsafe { GetShellWindow() }.is_invalid() {
        let _ = Command::new("explorer.exe").spawn();
    }
    let app = data_dir().join("app");
    let msg = match &r {
        Ok(_) if fr => format!("Hearth est désinstallé.\n\nVos jeux et données restent dans :\n{}", data_dir().display()),
        Ok(_) => format!("Hearth is uninstalled.\n\nYour games and data remain in:\n{}", data_dir().display()),
        Err(e) if fr => format!("Désinstallation incomplète : {e}"),
        Err(e) => format!("Uninstall incomplete: {e}"),
    };
    let flags = if r.is_ok() { MB_OK | MB_ICONINFORMATION } else { MB_OK };
    unsafe { MessageBoxW(None, &HSTRING::from(msg), w!("Hearth"), flags) };
    // Programme supprimé après la fin de ce processus (un exécutable en cours ne peut être supprimé).
    if r.is_ok() && exe_dir() == app {
        let _ = Command::new("cmd")
            .raw_arg(format!("/c ping -n 4 127.0.0.1 >nul & rmdir /s /q \"{}\"", app.display()))
            .creation_flags(NO_WINDOW | 0x0000_0008)
            .spawn();
    }
}

/// Langue de l'interface : français si Windows est en français.
fn fr() -> bool {
    let lang = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    lang & 0xFF == 0x0C
}


const ELEVATED_TASK: &str = "HearthElevated";
/// Seuls ces paquets winget peuvent être installés par l'assistant administrateur.
const ALLOWED_WINGET: [&str; 7] = ["Valve.Steam", "EpicGames.EpicGamesLauncher", "GOG.Galaxy", "ViGEm.ViGEmBus", "Nefarius.HidHide", "Microsoft.VCRedist.2015+.x64", "Microsoft.VCRedist.2015+.x86"];

/// À lancer élevé (un seul consentement UAC) : copie l'assistant dans Program Files (non modifiable
/// sans droits) et crée la tâche planifiée « privilèges maximum » qui le lance sans invite.
fn setup_admin() -> Result<String, String> {
    let pf = env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    let dir = PathBuf::from(pf).join("Hearth");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dst = dir.join("hearth-helper.exe");
    fs::copy(env::current_exe().map_err(|e| e.to_string())?, &dst).map_err(|e| format!("copie de l'assistant : {e}"))?;
    // Utilisateur de la console et son dossier Hearth, passés par la console (`setup-admin <compte> <dossier>`) :
    // l'invite a pu être validée avec un autre compte (administrateur) que celui de l'utilisateur.
    let me = format!("{}\\{}", env::var("USERDOMAIN").unwrap_or_default(), env::var("USERNAME").unwrap_or_default());
    let target = env::args().nth(2).filter(|u| !u.trim().is_empty());
    let data = env::args().nth(3).filter(|d| !d.trim().is_empty()).unwrap_or_else(|| data_dir().to_string_lossy().into_owned());
    let other = target.as_ref().is_some_and(|u| !u.eq_ignore_ascii_case(&me));
    // Même compte : ouverture de session interactive, comme avant. Compte administrateur différent : tâche
    // de ce compte, sans session ouverte (S4U), que l'utilisateur de la console reçoit le droit de lancer.
    let logon = if other { "S4U" } else { "Interactive" };
    let mut ps = format!(
        "$a = New-ScheduledTaskAction -Execute '{}' -Argument 'elevated \"{data}\"'; \
         $p = New-ScheduledTaskPrincipal -UserId '{me}' -LogonType {logon} -RunLevel Highest; \
         $s = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries -ExecutionTimeLimit (New-TimeSpan -Hours 12); \
         Register-ScheduledTask -TaskName {ELEVATED_TASK} -Action $a -Principal $p -Settings $s -Force | Out-Null",
        dst.display()
    );
    if let Some(u) = target.filter(|_| other) {
        ps.push_str(&format!(
            "; $sid = (New-Object System.Security.Principal.NTAccount('{u}')).Translate([System.Security.Principal.SecurityIdentifier]).Value; \
             $svc = New-Object -ComObject Schedule.Service; $svc.Connect(); $t = $svc.GetFolder('\\').GetTask('{ELEVATED_TASK}'); \
             $t.SetSecurityDescriptor($t.GetSecurityDescriptor(4) + \"(A;;GRGX;;;$sid)\", 0)"
        ));
    }
    let st = Command::new("powershell").args(["-NoProfile", "-Command", &ps]).creation_flags(NO_WINDOW).status().map_err(|e| e.to_string())?;
    if st.success() {
        Ok("Autorisation administrateur enregistrée.".into())
    } else {
        Err("création de la tâche planifiée refusée".into())
    }
}

/// Exécuté par la tâche planifiée (élevé) : traite la requête de l'utilisateur, liste fermée d'opérations.
fn elevated() {
    // Dossier Hearth de l'utilisateur de la console, donné par la tâche (autre compte possible) ; à défaut
    // (tâche d'une version précédente), celui du compte qui exécute l'assistant.
    let base = env::args().nth(2).map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Hearth"));
    let dir = base.join("elevated");
    let req = fs::read_to_string(dir.join("request.txt")).unwrap_or_default();
    let _ = fs::remove_file(dir.join("request.txt"));
    let mut parts = req.trim_start_matches('\u{feff}').trim().splitn(2, ' ');
    let res: Result<(), String> = match (parts.next(), parts.next()) {
        (Some("winget"), Some(id)) if ALLOWED_WINGET.contains(&id) => {
            let out = Command::new("winget")
                .args(["install", "-e", "--id", id, "--silent", "--accept-package-agreements", "--accept-source-agreements"])
                // Sans fenêtre de console par-dessus la console Hearth.
                .creation_flags(NO_WINDOW)
                .output();
            match out {
                Ok(o) if o.status.success() => Ok(()),
                // Déjà installé / aucune mise à jour applicable : pas une erreur.
                Ok(o) if matches!(o.status.code().map(|c| c as u32), Some(0x8A15_002B | 0x8A15_0061)) => Ok(()),
                Ok(o) => Err(String::from_utf8_lossy(&o.stdout).lines().rev().find(|l| l.trim().len() > 3).unwrap_or("échec de winget").trim().to_string()),
                Err(e) => Err(format!("winget introuvable : {e}")),
            }
        }
        // Règle de pare-feu entrant pour l'exécutable d'un jeu lancé par Hearth : Windows ne pose plus sa question en plein jeu.
        (Some("firewall"), Some(path)) if firewall_allowed(path) => {
            let name = format!("Hearth - {path}");
            let exists = Command::new("netsh").args(["advfirewall", "firewall", "show", "rule", &format!("name={name}")]).output().is_ok_and(|o| o.status.success());
            if exists {
                Ok(())
            } else {
                let st = Command::new("netsh")
                    .args(["advfirewall", "firewall", "add", "rule", &format!("name={name}"), "dir=in", "action=allow", &format!("program={path}"), "enable=yes", "profile=any"])
                    .output();
                if st.is_ok_and(|o| o.status.success()) { Ok(()) } else { Err("règle de pare-feu refusée".into()) }
            }
        }
        // HidHide : les vraies manettes PlayStation/Nintendo cachées aux jeux (qui ne voient que leurs copies Xbox), sauf
        // pour la console Hearth (`<chemin de hearth-shell.exe>`) et DS4Windows (dossier Hearth de l'utilisateur).
        (Some("hidhide-on"), Some(shell)) if shell.to_lowercase().ends_with("hearth-shell.exe") && std::path::Path::new(shell).is_file() => hidhide_on(shell, &base.join("DS4Windows").join("DS4Windows.exe")),
        (Some("hidhide-off"), _) => hidhide(&["--cloak-off"]).map(|_| ()),
        (Some("wu-install"), _) => windows_update(&dir),
        // Windows Update ne redémarre plus tout seul pendant une session ouverte (une partie en cours) ;
        // heures actives sur la plage maximale (8 h → 2 h) en plus.
        (Some("noautoreboot"), _) => reg_set(&[
            (r"HKLM\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate\AU", "NoAutoRebootWithLoggedOnUsers", "1"),
            (r"HKLM\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate", "SetActiveHours", "1"),
            (r"HKLM\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate", "ActiveHoursStart", "8"),
            (r"HKLM\SOFTWARE\Policies\Microsoft\Windows\WindowsUpdate", "ActiveHoursEnd", "2"),
        ]),
        // Localisation autorisée sur la machine (Windows l'exige pour lister les réseaux Wi-Fi) ; le
        // consentement de l'utilisateur, lui, est posé par la console (sa propre ruche).
        (Some("location-on"), _) => {
            let ok = Command::new("reg")
                .args(["add", r"HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion\CapabilityAccessManager\ConsentStore\location", "/v", "Value", "/t", "REG_SZ", "/d", "Allow", "/f"])
                .creation_flags(NO_WINDOW)
                .status()
                .is_ok_and(|s| s.success());
            let _ = Command::new("sc").args(["config", "lfsvc", "start=", "demand"]).creation_flags(NO_WINDOW).status();
            let _ = Command::new("sc").args(["start", "lfsvc"]).creation_flags(NO_WINDOW).status();
            if ok { Ok(()) } else { Err("localisation refusée par Windows".into()) }
        }
        // Désinstallation de Hearth : règles de pare-feu, masquage HidHide, puis la tâche et l'assistant eux-mêmes.
        (Some("uninstall"), _) => {
            let _ = Command::new("powershell")
                .args(["-NoProfile", "-Command", "Get-NetFirewallRule -DisplayName 'Hearth - *' -ErrorAction SilentlyContinue | Remove-NetFirewallRule"])
                .creation_flags(NO_WINDOW)
                .status();
            let _ = hidhide(&["--cloak-off"]);
            let _ = Command::new("schtasks").args(["/delete", "/tn", ELEVATED_TASK, "/f"]).creation_flags(NO_WINDOW).status();
            if let Ok(me) = env::current_exe() {
                let dir = me.parent().map(PathBuf::from).unwrap_or_default();
                // Après la fin de l'assistant (un exécutable en cours ne peut être supprimé).
                let _ = Command::new("cmd")
                    .raw_arg(format!("/c ping -n 6 127.0.0.1 >nul & del /f /q \"{}\" & rmdir \"{}\"", me.display(), dir.display()))
                    .creation_flags(NO_WINDOW | 0x0000_0008)
                    .spawn();
            }
            Ok(())
        }
        (Some("hibernate-on"), _) => {
            let ok = Command::new("powercfg").args(["/hibernate", "on"]).creation_flags(NO_WINDOW).status().is_ok_and(|s| s.success());
            if ok { Ok(()) } else { Err("veille prolongée refusée par Windows".into()) }
        }
        _ => Err("opération refusée".into()),
    };
    let text = match res {
        Ok(()) => "ok".to_string(),
        Err(e) => format!("error: {e}"),
    };
    let _ = fs::write(dir.join("result.txt"), text);
}

/// Règle de pare-feu demandée pour un jeu : un vrai .exe, hors de Windows et des dossiers où atterrissent
/// les fichiers téléchargés ou temporaires (la demande vient d'un fichier que tout programme de
/// l'utilisateur peut écrire : l'assistant ne doit pas ouvrir le réseau à n'importe quoi).
fn firewall_allowed(path: &str) -> bool {
    let p = std::path::Path::new(path);
    let low = path.to_lowercase().replace('/', "\\");
    let windir = env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()).to_lowercase();
    low.ends_with(".exe")
        && p.is_absolute()
        && p.is_file()
        && !low.contains("..")
        && !low.starts_with(&windir)
        && !["\\appdata\\local\\temp\\", "\\downloads\\", "\\téléchargements\\", "\\windows\\temp\\"].iter().any(|d| low.contains(d))
}

/// Valeurs DWORD du registre (clé, nom, valeur), en une liste fermée d'appels à `reg`.
fn reg_set(values: &[(&str, &str, &str)]) -> Result<(), String> {
    for (key, name, v) in values {
        let ok = Command::new("reg").args(["add", key, "/v", name, "/t", "REG_DWORD", "/d", v, "/f"]).creation_flags(NO_WINDOW).status().is_ok_and(|s| s.success());
        if !ok {
            return Err(format!("registre refusé ({name})"));
        }
    }
    Ok(())
}

/// Télécharge et installe une à une les mises à jour logicielles de Windows Update (API COM de
/// Windows, sans fenêtre) ; progression « k/n|titre » dans `progress.txt` pour l'écran Téléchargements.
/// Le redémarrage éventuel est laissé à l'utilisateur.
fn windows_update(dir: &std::path::Path) -> Result<(), String> {
    let progress = dir.join("progress.txt");
    let ps = format!(
        "$ErrorActionPreference='Stop'; $p='{}'; \
         try {{ $s=New-Object -ComObject Microsoft.Update.Session; $s.ClientApplicationID='Hearth'; $r=$s.CreateUpdateSearcher().Search(\"IsInstalled=0 and IsHidden=0 and BrowseOnly=0\") }} catch {{ exit -1 }}; \
         $list=@($r.Updates | Where-Object {{ -not ($_.Type -eq 2 -and \"$($_.DriverClass)\" -match 'Display') }}); \
         $n=$list.Count; $k=0; $fail=0; \
         foreach($u in $list){{ $k++; Set-Content -Path $p -Value \"$k/$n|$($u.Title)\" -Encoding UTF8; \
           try {{ if(-not $u.EulaAccepted){{$u.AcceptEula()}}; \
             $c=New-Object -ComObject Microsoft.Update.UpdateColl; [void]$c.Add($u); \
             $d=$s.CreateUpdateDownloader(); $d.Updates=$c; [void]$d.Download(); \
             $i=$s.CreateUpdateInstaller(); $i.Updates=$c; $res=$i.Install(); if($res.ResultCode -ne 2 -and $res.ResultCode -ne 3){{$fail++}} \
           }} catch {{ $fail++ }} }}; \
         Remove-Item $p -ErrorAction SilentlyContinue; exit $fail",
        progress.display()
    );
    let st = Command::new("powershell").args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps]).creation_flags(NO_WINDOW).status().map_err(|e| e.to_string())?;
    let _ = fs::remove_file(&progress);
    match st.code() {
        Some(0) => Ok(()),
        Some(n) if n > 0 => Err(format!("{n} mise(s) à jour en échec")),
        _ => Err("recherche Windows Update impossible".into()),
    }
}

/// Outil en ligne de commande de HidHide (pilote de masquage de manettes, Nefarius).
fn hidhide_cli() -> Option<PathBuf> {
    let pf = env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    let dir = PathBuf::from(pf).join("Nefarius Software Solutions").join("HidHide");
    [dir.join("HidHideCLI.exe"), dir.join("x64").join("HidHideCLI.exe")].into_iter().find(|p| p.is_file())
}

fn hidhide(args: &[&str]) -> Result<String, String> {
    let cli = hidhide_cli().ok_or("HidHide non installé")?;
    let out = Command::new(cli).args(args).creation_flags(NO_WINDOW).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

/// Console et DS4Windows autorisés, manettes PlayStation/Nintendo présentes cachées (USB `VID_054C`/`VID_057E`,
/// Bluetooth `VID&0002054C`/`VID&0002057E`), masquage activé ; même logique que `system::hidhide::enable`
/// (le superviseur reste sans dépendance lourde).
fn hidhide_on(shell: &str, ds4w: &std::path::Path) -> Result<(), String> {
    let list = hidhide(&["--dev-gaming"])?;
    let paths: Vec<String> = list
        .split("\"deviceInstancePath\"")
        .skip(1)
        .filter_map(|part| part.split('"').nth(1))
        .map(|v| v.replace("\\\\", "\\"))
        .filter(|p| ["054C", "057E"].iter().any(|v| p.to_uppercase().contains(&format!("VID_{v}")) || p.to_uppercase().contains(&format!("VID&0002{v}"))))
        .collect();
    let ds4w = ds4w.to_string_lossy().into_owned();
    let mut args = vec!["--app-reg", shell];
    if std::path::Path::new(&ds4w).is_file() {
        args.extend(["--app-reg", ds4w.as_str()]);
    }
    for p in &paths {
        args.extend(["--dev-hide", p.as_str()]);
    }
    args.push("--cloak-on");
    hidhide(&args).map(|_| ())
}

/// Le shell s'est arrêté (retour au bureau, plantage, relance) : plus de masquage, sinon les manettes
/// Sony resteraient invisibles hors de Hearth. Directement si possible, sinon par l'assistant administrateur.
fn hidhide_release() {
    if hidhide_cli().is_none() || hidhide(&["--cloak-off"]).is_ok() {
        return;
    }
    admin_request("hidhide-off", 10);
}

/// Demande à l'assistant administrateur, sans attendre s'il est déjà occupé (installation de mises à
/// jour Windows : la demande serait ignorée par le planificateur, et son résultat confondu avec celui
/// de l'opération en cours). Même verrou que la console (`system::admin`) : jamais deux demandes à la fois.
fn admin_request(op: &str, secs: u64) -> bool {
    use windows::Win32::Foundation::{CloseHandle, WAIT_ABANDONED, WAIT_OBJECT_0};
    use windows::Win32::System::Threading::{CreateMutexW, ReleaseMutex};
    let Ok(m) = (unsafe { CreateMutexW(None, false, w!(r"Local\HearthElevatedLock")) }) else { return false };
    let w = unsafe { WaitForSingleObject(m, 2000) };
    if w != WAIT_OBJECT_0 && w != WAIT_ABANDONED {
        let _ = unsafe { CloseHandle(m) };
        log(&format!("assistant administrateur occupé : {op} abandonné"));
        return false;
    }
    let running = Command::new("powershell")
        .args(["-NoProfile", "-Command", &format!("(Get-ScheduledTask -TaskName {ELEVATED_TASK} -ErrorAction SilentlyContinue).State")])
        .creation_flags(NO_WINDOW)
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "Running");
    let dir = data_dir().join("elevated");
    let mut done = false;
    if !running && fs::create_dir_all(&dir).is_ok() {
        let _ = fs::remove_file(dir.join("result.txt"));
        if fs::write(dir.join("request.txt"), op).is_ok() && Command::new("schtasks").args(["/run", "/tn", ELEVATED_TASK]).creation_flags(NO_WINDOW).output().is_ok_and(|o| o.status.success()) {
            for _ in 0..secs * 5 {
                if dir.join("result.txt").exists() {
                    done = true;
                    break;
                }
                thread::sleep(Duration::from_millis(200));
            }
        }
    }
    unsafe {
        let _ = ReleaseMutex(m);
        let _ = CloseHandle(m);
    }
    done
}

fn uninstall() -> Result<String, String> {
    let r = unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, &HSTRING::from(WINLOGON), w!("Shell")) };
    // Valeur déjà absente : explorer est déjà le shell.
    if r != windows::Win32::Foundation::ERROR_FILE_NOT_FOUND {
        r.ok().map_err(|e| e.to_string())?;
    }
    let ps = "Remove-Item ([Environment]::GetFolderPath('Desktop')+'\\Mode console.lnk') -EA SilentlyContinue";
    let _ = Command::new("powershell").args(["-NoProfile", "-Command", ps]).creation_flags(NO_WINDOW).status();
    ds4w_stop();
    // Assistant administrateur : il retire ses règles de pare-feu, le masquage HidHide, sa tâche et lui-même.
    let helper = Command::new("schtasks").args(["/query", "/tn", ELEVATED_TASK]).creation_flags(NO_WINDOW).output().is_ok_and(|o| o.status.success());
    if helper && !admin_request("uninstall", 30) {
        eprintln!("Assistant administrateur non retiré : supprimez la tâche planifiée {ELEVATED_TASK} en administrateur.");
    }
    Ok(format!(
        "Explorateur rétabli à la prochaine ouverture de session. Fichiers restants : {}",
        data_dir().display()
    ))
}

fn cli(r: Result<String, String>) {
    unsafe {
        let _ = AttachConsole(ATTACH_PARENT_PROCESS);
    }
    match r {
        Ok(msg) => println!("{msg}"),
        Err(e) => {
            eprintln!("Erreur : {e}");
            std::process::exit(1);
        }
    }
}

fn set_dword(key: &str, name: &str, v: u32) -> windows::core::Result<()> {
    let bytes = v.to_le_bytes();
    set_value(key, name, REG_DWORD.0, &bytes)
}

fn set_string(key: &str, name: &str, v: &str) -> windows::core::Result<()> {
    let wide: Vec<u8> = v.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
    set_value(key, name, REG_SZ.0, &wide)
}

fn set_value(key: &str, name: &str, kind: u32, data: &[u8]) -> windows::core::Result<()> {
    unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            &HSTRING::from(key),
            &HSTRING::from(name),
            kind,
            Some(data.as_ptr().cast()),
            data.len() as u32,
        )
        .ok()
    }
}

fn exe_dir() -> PathBuf {
    env::current_exe().ok().and_then(|p| p.parent().map(Into::into)).unwrap_or_default()
}

fn data_dir() -> PathBuf {
    PathBuf::from(env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Hearth")
}

fn log(msg: &str) {
    let _ = fs::create_dir_all(data_dir());
    // Au-delà de 512 Ko, l'ancien journal devient supervisor.old.log (un seul gardé) : pas de croissance sans fin.
    let path = data_dir().join("supervisor.log");
    if fs::metadata(&path).is_ok_and(|m| m.len() > 512 * 1024) {
        let _ = fs::rename(&path, data_dir().join("supervisor.old.log"));
    }
    if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(data_dir().join("supervisor.log")) {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let _ = writeln!(f, "{t} {msg}");
    }
}

/// Met à jour le shell depuis `app\staged\` (déposé par `deploy`) : la copie se fait ici, avant le lancement,
/// car un shell en cours d'exécution verrouille son exécutable.
fn apply_staged() {
    let staged = data_dir().join("app").join("staged").join(SHELL_EXE);
    if staged.exists() {
        match fs::rename(&staged, exe_dir().join(SHELL_EXE)).or_else(|_| fs::copy(&staged, exe_dir().join(SHELL_EXE)).map(|_| ()).and_then(|_| fs::remove_file(&staged))) {
            Ok(()) => log("shell mis à jour depuis staged"),
            Err(e) => log(&format!("mise à jour du shell impossible : {e}")),
        }
    }
}
