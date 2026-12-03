//! DS4Windows (fork schmaldeo, GPL-3.0) : manettes PlayStation (DualShock 4, DualSense) et Nintendo
//! (Switch Pro, Joy-Con) vues comme des manettes Xbox 360 par les jeux et par Hearth. Installé sans
//! droits administrateur dans le dossier de Hearth, en mode portable (configuration à côté de
//! l'exécutable, pas d'assistant de premier lancement), avec son propre runtime .NET 8 privé
//! (pas d'installation système). Pilote requis : ViGEmBus (installé par Hearth).

use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const DS4_URL: &str = "https://github.com/schmaldeo/DS4Windows/releases/download/v3.9.9/DS4Windows_3.9.9_x64.zip";
const DS4_SHA256: &str = "70c4fe79ef63c039e603e298f73dc41a971a9884348288c8a7eb9dc739c4cb9f";
const NET_VER: &str = "8.0.34";
const RUNTIME_URL: &str = "https://builds.dotnet.microsoft.com/dotnet/Runtime/8.0.34/dotnet-runtime-8.0.34-win-x64.zip";
const RUNTIME_SHA256: &str = "7c605e2a187cb315d90b6b595358260443df863040d6c95597f8d8a2f2061786";
const DESKTOP_URL: &str = "https://builds.dotnet.microsoft.com/dotnet/WindowsDesktop/8.0.34/windowsdesktop-runtime-8.0.34-win-x64.zip";
const DESKTOP_SHA256: &str = "a0775f2ea6fc20a17d873e0f274fe8e5beb72066a30037d3a9b8a3c4f4dde567";

/// Événement nommé créé par l'instance de DS4Windows en cours (sa détection d'instance unique).
const RUNNING_EVENT: &str = "{a52b5b20-d9ee-4f32-8518-307fa14aa0c6}";

pub fn dir() -> PathBuf {
    crate::base_dir().join("DS4Windows")
}

pub fn exe() -> PathBuf {
    dir().join("DS4Windows.exe")
}

fn dotnet() -> PathBuf {
    crate::base_dir().join("dotnet")
}

fn runtime_ok() -> bool {
    let d = dotnet();
    d.join("host").join("fxr").is_dir() && d.join("shared").join("Microsoft.WindowsDesktop.App").join(NET_VER).is_dir() && d.join("shared").join("Microsoft.NETCore.App").join(NET_VER).is_dir()
}

pub fn installed() -> bool {
    exe().is_file() && runtime_ok()
}

/// Télécharge (empreintes vérifiées) et extrait ce qui manque : runtime .NET 8 privé, DS4Windows, puis
/// sa configuration (si absente : les réglages changés dans DS4Windows lui-même sont conservés).
pub fn install() -> Result<(), String> {
    let tmp = crate::base_dir().join("ds4w-tmp");
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let r = (|| {
        if !runtime_ok() {
            let part = tmp.join("dotnet");
            fetch_extract(RUNTIME_URL, RUNTIME_SHA256, &tmp, &part)?;
            fetch_extract(DESKTOP_URL, DESKTOP_SHA256, &tmp, &part)?;
            let _ = std::fs::remove_dir_all(dotnet());
            std::fs::rename(&part, dotnet()).map_err(|e| e.to_string())?;
        }
        if !exe().is_file() {
            let part = tmp.join("ds4");
            fetch_extract(DS4_URL, DS4_SHA256, &tmp, &part)?;
            let _ = std::fs::remove_dir_all(dir());
            std::fs::rename(part.join("DS4Windows"), dir()).map_err(|e| e.to_string())?;
        }
        write_config(&dir())
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    r
}

fn fetch_extract(url: &str, sha: &str, tmp: &Path, into: &Path) -> Result<(), String> {
    let data = crate::download(url).ok_or("téléchargement impossible (réseau ?)")?;
    if crate::sha256_hex(&data).as_deref() != Some(sha) {
        return Err("fichier téléchargé invalide".into());
    }
    let zip = tmp.join("dl.zip");
    std::fs::write(&zip, data).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(into).map_err(|e| e.to_string())?;
    let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
    let ok = Command::new(Path::new(&sys).join("System32").join("tar.exe"))
        .arg("-xf")
        .arg(&zip)
        .arg("-C")
        .arg(into)
        .creation_flags(0x0800_0000)
        .status()
        .is_ok_and(|s| s.success());
    let _ = std::fs::remove_file(&zip);
    if ok { Ok(()) } else { Err("extraction impossible".into()) }
}

/// Mode portable (`Auto Profiles.xml` à côté de l'exécutable : pas de question « où enregistrer »),
/// démarrage caché, aucune notification ni recherche de mise à jour, toutes les manettes gérées.
fn write_config(dir: &Path) -> Result<(), String> {
    let auto = dir.join("Auto Profiles.xml");
    if !auto.is_file() {
        std::fs::write(&auto, "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<Programs />\r\n").map_err(|e| e.to_string())?;
    }
    let _ = std::fs::create_dir_all(dir.join("Profiles"));
    let app = dir.join("Profiles.xml");
    if app.is_file() {
        return Ok(());
    }
    let ctl: String = (1..=8).map(|i| format!("  <Controller{i}>Default</Controller{i}>\r\n")).collect();
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?>\r\n<Profile app_version=\"3.9.9\" config_version=\"5\">\r\n  <useExclusiveMode>False</useExclusiveMode>\r\n  <startMinimized>True</startMinimized>\r\n  <minimizeToTaskbar>False</minimizeToTaskbar>\r\n{ctl}  <CheckWhen>0</CheckWhen>\r\n  <Notifications>0</Notifications>\r\n  <CloseMinimizes>True</CloseMinimizes>\r\n  <DeviceOptions>\r\n    <DS4SupportSettings><Enabled>True</Enabled></DS4SupportSettings>\r\n    <DualSenseSupportSettings><Enabled>True</Enabled></DualSenseSupportSettings>\r\n    <SwitchProSupportSettings><Enabled>True</Enabled></SwitchProSupportSettings>\r\n    <JoyConSupportSettings><Enabled>True</Enabled></JoyConSupportSettings>\r\n  </DeviceOptions>\r\n</Profile>\r\n"
    );
    std::fs::write(&app, xml).map_err(|e| e.to_string())
}

fn cmd(args: &[&str]) -> Command {
    let mut c = Command::new(exe());
    c.args(args).current_dir(dir()).env("DOTNET_ROOT", dotnet()).env("DOTNET_ROOT_X64", dotnet()).env("DOTNET_MULTILEVEL_LOOKUP", "0").creation_flags(0x0000_0008);
    c
}

pub fn running() -> bool {
    use windows::core::HSTRING;
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{OpenEventW, SYNCHRONIZATION_SYNCHRONIZE};
    match unsafe { OpenEventW(SYNCHRONIZATION_SYNCHRONIZE, false, &HSTRING::from(RUNNING_EVENT)) } {
        Ok(h) => {
            let _ = unsafe { CloseHandle(h) };
            true
        }
        Err(_) => false,
    }
}

/// Lance DS4Windows en arrière-plan s'il est installé et pas déjà lancé (une seconde instance
/// ferait apparaître la fenêtre de la première).
pub fn start() -> bool {
    if !installed() {
        return false;
    }
    if running() {
        return true;
    }
    let _ = write_config(&dir());
    cmd(&["-m"]).spawn().is_ok()
}

/// Fermeture propre (manettes virtuelles débranchées, réglages enregistrés).
pub fn stop() {
    if running() {
        let _ = cmd(&["-command", "shutdown"]).status();
    }
}

/// Couleur du bandeau lumineux des manettes 1 à 4 (accent du thème de Hearth).
pub fn set_light(r: u8, g: u8, b: u8) {
    if !running() {
        return;
    }
    for i in 1..=4 {
        let _ = cmd(&["-command", &format!("changeledcolor.{i}.{r}.{g}.{b}")]).status();
    }
}
