//! Installation des jeux Steam par le client Steam, sans fenêtre : Hearth écrit dans la bibliothèque
//! choisie le manifeste d'un jeu « à installer » (`StateFlags` 1026), puis relance Steam en silence ;
//! Steam lit ses manifestes au démarrage et télécharge le jeu (prérequis, DLC, cloud compris).
//! Repli si Steam ne démarre pas le téléchargement : sa fenêtre d'installation (`steam://install`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::steam::{libraries, pairs, root, steam_running};

static CANCEL: AtomicBool = AtomicBool::new(false);
static BUSY: AtomicBool = AtomicBool::new(false);

/// Bibliothèque Steam où installer : existante, ou à créer (`X:\SteamLibrary`) sur un autre disque.
#[derive(Clone, Debug)]
pub struct Lib {
    pub path: PathBuf,
    pub free: u64,
    pub new: bool,
}

/// Client Steam installé ?
pub fn available() -> bool {
    root().is_some()
}

fn drive_of(p: &Path) -> String {
    p.to_string_lossy().replace('/', "\\").chars().take(3).collect::<String>().to_uppercase()
}

/// Bibliothèques existantes, puis une bibliothèque à créer sur chaque autre disque fixe.
/// `drives` : disques (« D:\ »), place libre, amovible (clé, carte SD : une bibliothèque Steam déjà
/// là est proposée, aucune n'y est créée).
pub fn libs(drives: &[(String, u64, bool)]) -> Vec<Lib> {
    let Some(r) = root() else { return vec![] };
    let free = |d: &str| drives.iter().find(|(n, ..)| n.eq_ignore_ascii_case(d)).map_or(0, |(_, f, _)| *f);
    let key = |p: &Path| p.to_string_lossy().to_lowercase().replace('/', "\\").trim_end_matches('\\').to_string();
    let mut v: Vec<Lib> = vec![];
    for p in libraries(&r).into_iter().filter(|p| p.exists()) {
        if !v.iter().any(|l| key(&l.path) == key(&p)) {
            v.push(Lib { free: free(&drive_of(&p)), path: PathBuf::from(p.to_string_lossy().replace('/', "\\")), new: false });
        }
    }
    for (d, f, removable) in drives {
        if !removable && !v.iter().any(|l| drive_of(&l.path).eq_ignore_ascii_case(d)) {
            v.push(Lib { path: PathBuf::from(d).join("SteamLibrary"), free: *f, new: true });
        }
    }
    v
}
fn all_libs() -> Vec<PathBuf> {
    root().map(|r| libraries(&r)).unwrap_or_default()
}

fn manifest_in(lib: &Path, appid: &str) -> PathBuf {
    lib.join("steamapps").join(format!("appmanifest_{appid}.acf"))
}

/// Manifeste d'un jeu, dans la première bibliothèque qui en a un.
fn find(appid: &str) -> Option<(PathBuf, String)> {
    all_libs().into_iter().find_map(|l| std::fs::read_to_string(manifest_in(&l, appid)).ok().map(|t| (l, t)))
}

fn get(text: &str, key: &str) -> Option<String> {
    pairs(text).into_iter().find(|(k, _)| k.eq_ignore_ascii_case(key)).map(|(_, v)| v)
}

fn num(text: &str, key: &str) -> u64 {
    get(text, key).and_then(|v| v.parse().ok()).unwrap_or(0)
}

/// Jeu entièrement installé, sans mise à jour en attente ?
pub fn installed(appid: &str) -> bool {
    find(appid).is_some_and(|(_, t)| num(&t, "StateFlags") == 4)
}

/// Téléchargements en cours côté Steam (installations et mises à jour) : (appid, nom, fait, total).
/// `fait` vaut 0 jusqu'à la fin chez Steam : à n'afficher que s'il avance.
pub fn downloads() -> Vec<(String, String, u64, u64)> {
    let mut out = vec![];
    for l in all_libs() {
        let Ok(rd) = std::fs::read_dir(l.join("steamapps")) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if !(n.starts_with("appmanifest_") && n.ends_with(".acf")) {
                continue;
            }
            let Ok(t) = std::fs::read_to_string(e.path()) else { continue };
            let (flags, total) = (num(&t, "StateFlags"), num(&t, "BytesToDownload"));
            // 4 seul : installé et à jour. Sinon (mise à jour requise / en cours) avec des octets à recevoir.
            if flags != 4 && flags & 1024 != 0 && total > 0 {
                out.push((get(&t, "appid").unwrap_or_default(), get(&t, "name").unwrap_or_default(), num(&t, "BytesDownloaded"), total));
            }
        }
    }
    out
}

/// Octets écrits sur disque par le client Steam depuis son démarrage.
fn steam_written() -> Option<u64> {
    use windows::Win32::System::Threading::{GetProcessIoCounters, OpenProcess, IO_COUNTERS, PROCESS_QUERY_LIMITED_INFORMATION};
    let pid = crate::reg::dword(windows::Win32::System::Registry::HKEY_CURRENT_USER, r"Software\Valve\Steam\ActiveProcess", "pid")?;
    let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }.ok()?;
    let mut c = IO_COUNTERS::default();
    let ok = unsafe { GetProcessIoCounters(h, &mut c) }.is_ok();
    let _ = unsafe { windows::Win32::Foundation::CloseHandle(h) };
    ok.then_some(c.WriteTransferCount)
}

fn content_log() -> Option<PathBuf> {
    Some(root()?.join("logs").join("content_log.txt"))
}

fn log_len() -> u64 {
    content_log().and_then(|p| std::fs::metadata(p).ok()).map_or(0, |m| m.len())
}

/// Taille à écrire (« stage … /N ») annoncée par Steam au début de cette installation : seulement
/// dans la partie du journal écrite depuis `from` (pas celle d'un essai précédent du même jeu).
fn stage_total(appid: &str, from: u64) -> Option<u64> {
    let bytes = std::fs::read(content_log()?).ok()?;
    let start = if (from as usize) <= bytes.len() { from as usize } else { 0 };
    let tail = String::from_utf8_lossy(&bytes[start..]).into_owned();
    let line = tail.lines().rev().find(|l| l.contains(&format!("AppID {appid} update started")))?;
    let stage = &line[line.find("stage ")? + 6..];
    stage.split_whitespace().next()?.split('/').nth(1)?.trim_end_matches(',').parse().ok()
}
fn shutdown() {
    if steam_running() {
        crate::steam::client_shutdown();
    }
    for _ in 0..20 {
        if !steam_running() {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Nom de dossier valide pour Windows tiré du nom du jeu (Steam garde le sien s'il diffère).
fn folder_name(name: &str, appid: &str) -> String {
    let s: String = name.chars().filter(|c| !"<>:\"/\\|?*".contains(*c) && !c.is_control()).collect();
    let s = s.trim().trim_end_matches('.').to_string();
    if s.is_empty() { appid.to_string() } else { s }
}

/// Ajoute une bibliothèque à la liste de Steam (Steam fermé).
fn add_library(path: &Path) -> Result<(), String> {
    let r = root().ok_or("Steam introuvable")?;
    let list = r.join("steamapps").join("libraryfolders.vdf");
    let text = std::fs::read_to_string(&list).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(path.join("steamapps").join("common")).map_err(|e| e.to_string())?;
    let id = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
    let _ = std::fs::write(path.join("libraryfolder.vdf"), format!("\"libraryfolder\"\n{{\n\t\"contentid\"\t\t\"{id}\"\n\t\"label\"\t\t\"\"\n}}\n"));
    // Numéro suivant le plus grand existant : la liste peut avoir des trous (bibliothèque retirée).
    let n = text
        .lines()
        .filter_map(|l| {
            let k = l.trim();
            (l.starts_with('\t') && !l.starts_with("\t\t") && k.len() > 2 && k.starts_with('"') && k.ends_with('"')).then(|| k.trim_matches('"').parse::<u32>().ok()).flatten()
        })
        .max()
        .map_or(0, |m| m + 1);
    let esc = path.to_string_lossy().replace('\\', "\\\\");
    let entry = format!("\t\"{n}\"\n\t{{\n\t\t\"path\"\t\t\"{esc}\"\n\t\t\"label\"\t\t\"\"\n\t\t\"contentid\"\t\t\"{id}\"\n\t\t\"totalsize\"\t\t\"0\"\n\t\t\"update_clean_bytes_tally\"\t\t\"0\"\n\t\t\"time_last_update_verified\"\t\t\"0\"\n\t\t\"apps\"\n\t\t{{\n\t\t}}\n\t}}\n");
    let cut = text.rfind('}').ok_or("libraryfolders.vdf illisible")?;
    std::fs::write(&list, format!("{}{entry}{}", &text[..cut], &text[cut..])).map_err(|e| e.to_string())
}
fn write_manifest(lib: &Path, appid: &str, name: &str) -> Result<(), String> {
    let dir = lib.join("steamapps");
    std::fs::create_dir_all(dir.join("common")).map_err(|e| e.to_string())?;
    let owner = crate::steam::client_user();
    let owner = if owner != 0 { format!("\t\"LastOwner\"\t\t\"{}\"\n", 76_561_197_960_265_728u64 + owner as u64) } else { String::new() };
    let text = format!(
        "\"AppState\"\n{{\n\t\"appid\"\t\t\"{appid}\"\n\t\"Universe\"\t\t\"1\"\n\t\"name\"\t\t\"{}\"\n\t\"StateFlags\"\t\t\"1026\"\n\t\"installdir\"\t\t\"{}\"\n\t\"LastUpdated\"\t\t\"0\"\n\t\"SizeOnDisk\"\t\t\"0\"\n\t\"buildid\"\t\t\"0\"\n{owner}\t\"BytesToDownload\"\t\t\"0\"\n\t\"BytesDownloaded\"\t\t\"0\"\n\t\"AutoUpdateBehavior\"\t\t\"0\"\n\t\"AllowOtherDownloadsWhileRunning\"\t\t\"0\"\n\t\"ScheduledAutoUpdate\"\t\t\"0\"\n}}\n",
        name.replace('"', ""),
        folder_name(name, appid)
    );
    std::fs::write(manifest_in(lib, appid), text).map_err(|e| e.to_string())
}

/// Demande l'arrêt de l'installation en cours (`install` supprime alors ses traces).
pub fn request_cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

/// Une installation (ou son annulation) pilote Steam : arrêt, relance. Une seule à la fois.
pub fn busy() -> bool {
    BUSY.load(Ordering::SeqCst)
}

struct Busy;
impl Busy {
    fn take() -> Self {
        BUSY.store(true, Ordering::SeqCst);
        Busy
    }
}
impl Drop for Busy {
    fn drop(&mut self) {
        BUSY.store(false, Ordering::SeqCst);
    }
}

/// Étapes signalées à l'interface pendant `install`.
pub enum Step {
    /// Steam attend une connexion (fenêtre de Steam affichée).
    Login,
    /// Repli : la fenêtre d'installation de Steam attend une validation.
    Dialog,
    /// Steam a le jeu dans sa file mais télécharge autre chose d'abord.
    Queued,
}

/// Installe un jeu par le client Steam (bloquant, long) : manifeste, relance silencieuse, suivi.
pub fn install(appid: &str, name: &str, lib: &Path, new_lib: bool, progress: impl Fn(u64, u64), step: impl Fn(Step)) -> Result<(), String> {
    let _busy = Busy::take();
    CANCEL.store(false, Ordering::SeqCst);
    if installed(appid) {
        return Ok(());
    }
    shutdown();
    let prepared = (|| {
        if new_lib && !all_libs().iter().any(|l| l == lib) {
            add_library(lib)?;
        }
        if find(appid).is_none() {
            write_manifest(lib, appid, name)?;
        }
        Ok::<(), String>(())
    })();
    let log_from = log_len();
    // Steam toujours relancé, même si la préparation a échoué : il ne doit pas rester fermé.
    crate::steam::client_start(true);
    prepared?;
    // Connexion : déjà mémorisée en général ; sinon la fenêtre de Steam est affichée.
    let t0 = Instant::now();
    let mut asked = false;
    while crate::steam::client_user() == 0 {
        if CANCEL.load(Ordering::SeqCst) {
            return Err(cancel(appid));
        }
        if !asked && t0.elapsed() > Duration::from_secs(40) {
            asked = true;
            crate::steam::client_start(false);
            step(Step::Login);
        }
        if t0.elapsed() > Duration::from_secs(900) {
            return Err("connexion à Steam requise".into());
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    let started = Instant::now();
    let (mut shown, mut dialog, mut queued) = (0u64, false, false);
    let (mut gone, mut down) = (None::<Instant>, None::<Instant>);
    // Steam ne met à jour `BytesDownloaded` qu'à la fin et pré-alloue ses fichiers : la progression
    // vient des octets qu'il écrit (`stage`, données décompressées) depuis le début de l'installation.
    let mut base: Option<(u64, u64)> = None;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        if CANCEL.load(Ordering::SeqCst) {
            return Err(cancel(appid));
        }
        // Steam fermé ou planté en route : relancé (le téléchargement reprend où il en était).
        if !steam_running() {
            let t = *down.get_or_insert_with(Instant::now);
            if t.elapsed() > Duration::from_secs(10) {
                crate::steam::client_start(true);
                down = None;
                base = None;
            }
            continue;
        }
        down = None;
        let m = find(appid).map(|(_, t)| t);
        match &m {
            Some(t) => {
                gone = None;
                let (flags, done, total) = (num(t, "StateFlags"), num(t, "BytesDownloaded"), num(t, "BytesToDownload"));
                if flags == 4 {
                    return Ok(());
                }
                // Une autre mise à jour Steam en même temps fausserait le compte des octets écrits.
                let others = downloads().iter().any(|(a, ..)| a != appid);
                if base.is_none() && total > 0 {
                    base = stage_total(appid, log_from).zip(steam_written());
                }
                if !queued && total > 0 && others && base.is_none() {
                    queued = true;
                    step(Step::Queued);
                }
                let d = match (base, steam_written()) {
                    _ if done > 0 && total > 0 => Some((done, total)),
                    (Some((stage, w0)), Some(w)) if stage > 0 && !others => Some((w.saturating_sub(w0).min(stage * 99 / 100), stage)),
                    _ => None,
                };
                if let Some((d, n)) = d.filter(|(d, _)| *d >= shown) {
                    shown = d;
                    progress(d, n);
                }
            }
            // Manifeste retiré par Steam (jeu non possédé par ce compte, refusé) et rien installé par sa
            // fenêtre d'installation : échec au bout de 10 min.
            None => {
                if gone.get_or_insert_with(Instant::now).elapsed() > Duration::from_secs(600) && dialog {
                    return Err("Steam refuse l'installation (jeu possédé par ce compte Steam ?)".into());
                }
            }
        }
        // Steam n'a rien entrepris (manifeste ignoré ou retiré) : sa fenêtre d'installation, une fois.
        let idle = m.as_deref().is_none_or(|t| num(t, "BytesToDownload") == 0);
        if !dialog && idle && started.elapsed() > Duration::from_secs(60) {
            dialog = true;
            if let Some(r) = root() {
                let _ = std::process::Command::new(r.join("steam.exe")).arg(format!("steam://install/{appid}")).spawn();
            }
            step(Step::Dialog);
        }
    }
}

/// Retire un jeu en cours d'installation (manifeste, fichiers partiels), Steam fermé puis relancé.
fn cancel(appid: &str) -> String {
    shutdown();
    if let Some((lib, t)) = find(appid) {
        let apps = lib.join("steamapps");
        if let Some(d) = get(&t, "installdir").filter(|d| !d.is_empty() && !d.contains(['\\', '/', ':'])) {
            let _ = std::fs::remove_dir_all(apps.join("common").join(d));
        }
        let _ = std::fs::remove_dir_all(apps.join("downloading").join(appid));
        let _ = std::fs::remove_file(manifest_in(&lib, appid));
    }
    crate::steam::client_start(true);
    "annulé".into()
}

/// Confie à Steam un jeu installé par SteamCMD : son dossier rejoint une bibliothèque Steam du même
/// disque (créée au besoin), avec son manifeste ; Steam le reprend à son prochain démarrage.
pub fn adopt(appid: &str, game_dir: &Path, manifest: &Path) -> Result<(), String> {
    let _busy = Busy::take();
    let text = std::fs::read_to_string(manifest).map_err(|e| e.to_string())?;
    let installdir = get(&text, "installdir").filter(|d| !d.is_empty() && !d.contains(['\\', '/', ':'])).ok_or("manifeste incomplet")?;
    let drive = drive_of(game_dir);
    shutdown();
    let r = (|| {
        let lib = match all_libs().into_iter().find(|l| drive_of(l).eq_ignore_ascii_case(&drive)) {
            Some(l) => l,
            None => {
                let l = PathBuf::from(&drive).join("SteamLibrary");
                add_library(&l)?;
                l
            }
        };
        let target = lib.join("steamapps").join("common").join(&installdir);
        if target.exists() {
            return Err("un dossier de ce nom existe déjà dans la bibliothèque Steam".into());
        }
        std::fs::create_dir_all(target.parent().unwrap_or(&lib)).map_err(|e| e.to_string())?;
        std::fs::rename(game_dir, &target).map_err(|e| e.to_string())?;
        // Dossier propre à SteamCMD (autre disque) : son sous-dossier `steamapps` part avec le jeu.
        let _ = std::fs::remove_dir_all(target.join("steamapps"));
        let _ = std::fs::remove_file(target.join("steam_appid.txt"));
        std::fs::write(manifest_in(&lib, appid), &text).map_err(|e| e.to_string())?;
        let _ = std::fs::remove_file(manifest);
        Ok(())
    })();
    // Relancé dans tous les cas, échec compris.
    crate::steam::client_start(true);
    r
}