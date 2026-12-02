//! Actions administrateur sans invite UAC à l'usage : une tâche planifiée « privilèges maximum »
//! (créée une seule fois, avec un seul consentement UAC) exécute `hearth-helper.exe elevated`,
//! qui n'accepte qu'une liste fermée d'opérations demandées par un fichier.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;
use std::time::{Duration, Instant};

const TASK: &str = "HearthElevated";
const NO_WINDOW: u32 = 0x0800_0000;

pub fn dir() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Hearth").join("elevated")
}

/// L'autorisation administrateur a-t-elle déjà été accordée ?
pub fn enabled() -> bool {
    Command::new("schtasks").args(["/query", "/tn", TASK]).creation_flags(NO_WINDOW).output().is_ok_and(|o| o.status.success())
}

/// Demande l'autorisation une fois (invite UAC de Windows) et attend la fin de la configuration.
pub fn setup() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?.with_file_name("hearth.exe");
    // Compte et dossier de l'utilisateur transmis : l'invite peut être validée avec un autre compte (administrateur).
    let user = format!("{}\\{}", std::env::var("USERDOMAIN").unwrap_or_default(), std::env::var("USERNAME").unwrap_or_default());
    let data = dir().parent().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let ps = format!(
        "try {{ $p = Start-Process -FilePath '{}' -ArgumentList 'setup-admin','\"{user}\"','\"{data}\"' -Verb RunAs -Wait -PassThru; exit $p.ExitCode }} catch {{ exit 1223 }}",
        exe.display()
    );
    let st = Command::new("powershell").args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps]).creation_flags(NO_WINDOW).status().map_err(|e| e.to_string())?;
    if st.success() && enabled() {
        Ok(())
    } else {
        Err("autorisation administrateur refusée".into())
    }
}

/// Une seule requête élevée à la fois : `request.txt`/`result.txt` sont un unique fichier d'échange
/// avec la tâche planifiée, sans identifiant de corrélation. Deux appels concurrents (ex. installer
/// le client Steam puis Epic juste après) écraseraient la requête de l'un par l'autre et pourraient
/// renvoyer le résultat de la mauvaise opération à l'appelant.
static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Envoie une opération (`winget <id>`) à l'assistant élevé et attend son résultat (bloquant).
pub fn request(op: &str) -> Result<(), String> {
    request_for(op, 1800)
}

/// Comme `request`, sans attendre si l'assistant est déjà occupé (mises à jour Windows en cours, qui
/// peuvent durer des heures) : pour les opérations dont on peut se passer (règle de pare-feu…).
pub fn try_request(op: &str) -> Result<(), String> {
    let Ok(guard) = LOCK.try_lock() else { return Err("assistant administrateur occupé".into()) };
    if task_running() {
        return Err("assistant administrateur occupé".into());
    }
    run(op, 1800, guard)
}

/// Comme `request`, avec un délai d'attente donné (mises à jour Windows : plusieurs heures possibles).
pub fn request_for(op: &str, secs: u64) -> Result<(), String> {
    let guard = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    run(op, secs, guard)
}

/// Message clair pour une erreur de l'assistant : « opération refusée » veut dire qu'il est d'une
/// version antérieure (l'invite d'administrateur de sa mise à jour n'a pas été validée).
pub fn explain(e: &str) -> String {
    if e.contains("opération refusée") {
        "assistant administrateur à mettre à jour (Réglages > Comptes)".into()
    } else {
        e.to_string()
    }
}

/// La tâche de l'assistant est-elle en cours (installation de mises à jour Windows lancée par une
/// autre demande, ou par une console précédente) ? Une nouvelle demande serait alors ignorée.
fn task_running() -> bool {
    Command::new("powershell")
        .args(["-NoProfile", "-Command", &format!("(Get-ScheduledTask -TaskName {TASK} -ErrorAction SilentlyContinue).State")])
        .creation_flags(NO_WINDOW)
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "Running")
}

/// Verrou partagé avec le superviseur (autre processus) : `request.txt` est un fichier unique.
struct CrossLock(windows::Win32::Foundation::HANDLE);
impl CrossLock {
    fn take(wait_ms: u32) -> Option<Self> {
        use windows::Win32::Foundation::{WAIT_ABANDONED, WAIT_OBJECT_0};
        use windows::Win32::System::Threading::{CreateMutexW, WaitForSingleObject};
        let m = unsafe { CreateMutexW(None, false, windows::core::w!(r"Local\HearthElevatedLock")) }.ok()?;
        let w = unsafe { WaitForSingleObject(m, wait_ms) };
        if w == WAIT_OBJECT_0 || w == WAIT_ABANDONED {
            Some(CrossLock(m))
        } else {
            let _ = unsafe { windows::Win32::Foundation::CloseHandle(m) };
            None
        }
    }
}
impl Drop for CrossLock {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::System::Threading::ReleaseMutex(self.0);
            let _ = windows::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

fn run(op: &str, secs: u64, _guard: std::sync::MutexGuard<'_, ()>) -> Result<(), String> {
    let _cross = CrossLock::take(60_000).ok_or("assistant administrateur occupé")?;
    // Assistant déjà au travail (lancé par une console précédente) : attendre qu'il ait fini.
    let t0 = Instant::now();
    while task_running() {
        if t0.elapsed() > Duration::from_secs(secs) {
            return Err("assistant administrateur occupé".into());
        }
        std::thread::sleep(Duration::from_secs(5));
    }
    let d = dir();
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_file(d.join("result.txt"));
    std::fs::write(d.join("request.txt"), op).map_err(|e| e.to_string())?;
    let st = Command::new("schtasks").args(["/run", "/tn", TASK]).creation_flags(NO_WINDOW).output().map_err(|e| e.to_string())?;
    if !st.status.success() {
        return Err("assistant administrateur indisponible".into());
    }
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(secs) {
        std::thread::sleep(Duration::from_secs(2));
        if let Ok(r) = std::fs::read_to_string(d.join("result.txt")) {
            let r = r.trim_start_matches('\u{feff}').trim().to_string();
            return if r == "ok" { Ok(()) } else { Err(explain(r.trim_start_matches("error: "))) };
        }
    }
    Err("délai dépassé".into())
}
