//! SteamCMD, en anonyme (sans compte) : taille des jeux et options de lancement publiées par Steam.
//! Jeux installés autrefois par SteamCMD (`%LOCALAPPDATA%\Hearth\steamcmd\steamapps\common`, ou un
//! dossier par jeu sur un autre disque) : toujours lancés, désinstallés, ou confiés au client Steam.

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Mutex;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;

const NO_WINDOW: u32 = 0x0800_0000;
const ZIP: &str = "https://steamcdn-a.akamaihd.net/client/installer/steamcmd.zip";

/// Un seul SteamCMD à la fois sur ce dossier (taille d'un jeu, options de lancement : threads indépendants).
static LOCK_TAKEN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub struct Lock;
impl Lock {
    fn acquire() -> Self {
        while LOCK_TAKEN.swap(true, Ordering::SeqCst) {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        Lock
    }
}
impl Drop for Lock {
    fn drop(&mut self) {
        LOCK_TAKEN.store(false, Ordering::SeqCst);
    }
}

pub fn dir() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Hearth").join("steamcmd")
}

fn exe() -> PathBuf {
    dir().join("steamcmd.exe")
}

fn run(args: &[&str]) -> Result<String, String> {
    let out = Command::new(exe()).args(args).current_dir(dir()).creation_flags(NO_WINDOW).stdin(std::process::Stdio::null()).output().map_err(|e| e.to_string())?;
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Télécharge et prépare SteamCMD au besoin (première utilisation : mise à jour automatique de l'outil).
pub fn ensure() -> Result<(), String> {
    if exe().exists() && dir().join("package").exists() {
        return Ok(());
    }
    let d = dir();
    std::fs::create_dir_all(&d).map_err(|e| e.to_string())?;
    if !exe().exists() {
        let zip = crate::download(ZIP).ok_or("téléchargement de SteamCMD impossible")?;
        let zp = d.join("steamcmd.zip");
        std::fs::write(&zp, zip).map_err(|e| e.to_string())?;
        let ps = format!("Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force", zp.display(), d.display());
        let st = Command::new("powershell").args(["-NoProfile", "-Command", &ps]).creation_flags(NO_WINDOW).status().map_err(|e| e.to_string())?;
        if !st.success() || !exe().exists() {
            return Err("décompression de SteamCMD impossible".into());
        }
        // Signature numérique de Valve vérifiée avant le premier lancement (fichier altéré en route : refusé).
        let check = format!("$s = Get-AuthenticodeSignature -LiteralPath '{}'; if ($s.Status -eq 'Valid' -and $s.SignerCertificate.Subject -like '*Valve*') {{ exit 0 }} else {{ exit 1 }}", exe().display());
        let signed = Command::new("powershell").args(["-NoProfile", "-Command", &check]).creation_flags(NO_WINDOW).status().is_ok_and(|s| s.success());
        if !signed {
            let _ = std::fs::remove_file(exe());
            return Err("SteamCMD : signature de Valve invalide".into());
        }
    }
    // Premier lancement : SteamCMD se met à jour tout seul (code de sortie variable, sans importance).
    let _ = run(&["+quit"]);
    Ok(())
}

/// Jeux installés sur un autre disque : dossier propre à chaque jeu (`X:\Hearth\steamapps\common\<appid>`,
/// passé à SteamCMD par `+force_install_dir`), qui contient aussi son manifeste (`steamapps\appmanifest_…`).
fn locations_file() -> PathBuf {
    dir().join("locations.txt")
}

pub fn locations() -> Vec<(String, PathBuf)> {
    std::fs::read_to_string(locations_file())
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.split_once('\t').map(|(a, p)| (a.to_string(), PathBuf::from(p))))
        .collect()
}

fn location(appid: &str) -> Option<PathBuf> {
    locations().into_iter().find(|(a, _)| a == appid).map(|(_, p)| p)
}

/// Ce chemin (exécutable de jeu) a-t-il été installé par SteamCMD, ici ou sur un autre disque ?
pub fn owns_path(p: &Path) -> bool {
    p.starts_with(dir()) || locations().iter().any(|(_, d)| p.starts_with(d))
}

fn manifest_path(appid: &str) -> PathBuf {
    location(appid).unwrap_or_else(dir).join("steamapps").join(format!("appmanifest_{appid}.acf"))
}

/// Dossier du jeu et manifeste d'un jeu installé par SteamCMD (pour le confier au client Steam).
pub fn game_paths(appid: &str) -> Option<(PathBuf, PathBuf)> {
    let m = manifest_path(appid);
    let dir = match location(appid) {
        Some(d) => d,
        None => dir().join("steamapps").join("common").join(field(&std::fs::read_to_string(&m).ok()?, "installdir").filter(|d| !d.is_empty() && !d.contains(['\\', '/', ':']))?),
    };
    Some((dir, m))
}

/// Oublie l'emplacement d'un jeu confié au client Steam.
pub fn forget(appid: &str) {
    let v: Vec<(String, PathBuf)> = locations().into_iter().filter(|(a, _)| a != appid).collect();
    let text: String = v.iter().map(|(a, p)| format!("{a}\t{}\n", p.display())).collect();
    let _ = std::fs::write(locations_file(), text);
}

/// Taille installée estimée (octets) : dépôts Windows de base (sans DLC ni autre langue que l'anglais).
pub fn app_size(appid: &str) -> Option<u64> {
    let _lock = Lock::acquire();
    ensure().ok()?;
    let out = run(&["+@NoPromptForPassword", "1", "+login", "anonymous", "+app_info_update", "1", "+app_info_print", appid, "+quit"]).ok()?;
    let block = out.split("AppID : ").nth(1)?;
    let tree = vdf(&block[block.find('{')?..]);
    let mut total = 0u64;
    for (_, d) in get(&tree, "depots")? {
        let Vdf::Obj(d) = d else { continue };
        let cfg = get(d, "config");
        let os = cfg.and_then(|c| get_str(c, "oslist")).unwrap_or("windows").to_lowercase();
        let lang = cfg.and_then(|c| get_str(c, "language")).unwrap_or("").to_lowercase();
        if !os.contains("windows") || !(lang.is_empty() || lang == "english") || get_str(d, "dlcappid").is_some() {
            continue;
        }
        let size = get(d, "manifests").and_then(|m| get(m, "public")).and_then(|p| get_str(p, "size")).and_then(|s| s.parse::<u64>().ok());
        total += size.unwrap_or(0);
    }
    (total > 0).then_some(total)
}

fn field(text: &str, key: &str) -> Option<String> {
    text.lines().find_map(|l| {
        let p: Vec<&str> = l.split('"').collect();
        (p.len() >= 5 && p[1].eq_ignore_ascii_case(key)).then(|| p[3].to_string())
    })
}

/// Supprime un jeu installé par SteamCMD.
pub fn uninstall(appid: &str) -> bool {
    if let Some(d) = location(appid) {
        let _ = std::fs::remove_dir_all(&d);
        forget(appid);
        return true;
    }
    let Some(m) = std::fs::read_to_string(manifest_path(appid)).ok() else { return false };
    if let Some(d) = field(&m, "installdir").filter(|d| !d.is_empty() && !d.contains(['\\', '/', ':'])) {
        let _ = std::fs::remove_dir_all(dir().join("steamapps").join("common").join(d));
    }
    std::fs::remove_file(dir().join("steamapps").join(format!("appmanifest_{appid}.acf"))).is_ok()
}

/// Exécutable principal d'un dossier de jeu : le plus gros .exe qui n'est pas un installeur ou un utilitaire.
fn main_exe_scan(root: &Path) -> Option<PathBuf> {
    fn walk(d: &Path, depth: u32, best: &mut Option<(u64, PathBuf)>) {
        let Ok(rd) = std::fs::read_dir(d) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let name = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
            if p.is_dir() {
                if depth < 3 && !["redist", "_commonredist", "directx", "crashreport"].iter().any(|b| name.contains(b)) {
                    walk(&p, depth + 1, best);
                }
            } else if name.ends_with(".exe") && !["unins", "crash", "redist", "setup", "vc_", "dxsetup", "dotnet", "easyanticheat", "uninstall", "launcher_helper"].iter().any(|b| name.contains(b)) {
                let size = e.metadata().map(|m| m.len()).unwrap_or(0);
                if best.as_ref().is_none_or(|(s, _)| size > *s) {
                    *best = Some((size, p));
                }
            }
        }
    }
    let mut best = None;
    walk(root, 0, &mut best);
    best.map(|(_, p)| p)
}

/// Exécutable principal d'un dossier de jeu (résultat mis en cache : le parcours du dossier est coûteux).
pub fn main_exe(root: &Path) -> Option<PathBuf> {
    static CACHE: std::sync::OnceLock<Mutex<HashMap<PathBuf, Option<PathBuf>>>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(Some(p)) = cache.lock().ok().and_then(|c| c.get(root).cloned()) {
        if p.exists() {
            return Some(p);
        }
    }
    let r = main_exe_scan(root);
    if let Ok(mut c) = cache.lock() {
        c.insert(root.to_path_buf(), r.clone());
    }
    r
}

/// Option de lancement publiée par Steam pour un jeu (onglet « Options de lancement » du client).
#[derive(Clone, Debug)]
pub struct LaunchOpt {
    /// Exécutable, relatif au dossier d'installation du jeu.
    pub exe: String,
    pub args: String,
    pub desc: String,
}

/// Arguments courants qui font démarrer un jeu sans son launcher (comparés sans casse, tirets,
/// soulignés ni espaces : `-nolauncher`, `--skip-launcher`, `-skip_launcher`… se valent).
pub const NO_LAUNCHER_ARGS: [&str; 8] = ["nolauncher", "skiplauncher", "bypasslauncher", "disablelauncher", "withoutlauncher", "launcherskip", "nolauncherwindow", "skipthelauncher"];

/// Descriptions d'options qui annoncent un lancement sans launcher (en minuscules).
const NO_LAUNCHER_DESC: [&str; 10] = [
    "without launcher",
    "without the launcher",
    "skip launcher",
    "skip the launcher",
    "no launcher",
    "bypass launcher",
    "bypass the launcher",
    "launch directly",
    "sans launcher",
    "sans le launcher",
];

/// L'option fait-elle démarrer le jeu sans son launcher ? Par ses arguments, sa description, ou un
/// exécutable différent de celui par défaut quand ce dernier est un launcher.
pub fn skips_launcher(o: &LaunchOpt, default_exe: &str) -> bool {
    launcher_score(o, default_exe) > 0
}

/// Outils proposés à côté du jeu (gestionnaire de mods, éditeur, réglages…) : jamais pris pour « le jeu sans launcher ».
const NOT_THE_GAME: [&str; 11] = ["mod", "manager", "editor", "setup", "config", "tool", "crash", "report", "benchmark", "server", "dedicated"];

/// 2 : arguments ou description annoncent un lancement sans launcher ; 1 : seulement un autre
/// exécutable que le launcher par défaut (moins sûr) ; 0 : rien.
pub fn launcher_score(o: &LaunchOpt, default_exe: &str) -> u8 {
    let a: String = o.args.to_lowercase().chars().filter(|c| c.is_alphanumeric() || *c == '=').collect();
    if NO_LAUNCHER_ARGS.iter().any(|k| a.contains(k)) || a.contains("launcher=0") || a.contains("launcher=false") {
        return 2;
    }
    let d = o.desc.to_lowercase();
    if NO_LAUNCHER_DESC.iter().any(|k| d.contains(k)) {
        return 2;
    }
    let name = |p: &str| p.rsplit(['\\', '/']).next().unwrap_or(p).to_lowercase();
    let (def, exe) = (name(default_exe), name(&o.exe));
    let tool = NOT_THE_GAME.iter().any(|t| exe.contains(t) || d.contains(t));
    (def.contains("launcher") && !exe.is_empty() && exe != def && !exe.contains("launcher") && !tool) as u8
}

/// Règle courante quand Steam ne propose rien : `XLauncher.exe` lance `X.exe`, placé à côté
/// (Bethesda : `Fallout4Launcher.exe` → `Fallout4.exe`). Chemin relatif du jeu, s'il existe.
pub fn sibling_game_exe(root: &Path, default_exe: &str) -> Option<String> {
    // Positions calculées sur la version en minuscules : seulement pour un nom ASCII (même longueur).
    if !default_exe.is_ascii() {
        return None;
    }
    let lower = default_exe.to_lowercase();
    let cut = lower.rfind("launcher.exe")?;
    let candidate = format!("{}.exe", &default_exe[..cut]);
    (cut > 0 && root.join(&candidate).is_file()).then_some(candidate)
}

/// Options de lancement Windows publiées par Steam pour ces jeux (connexion anonyme : aucun compte
/// nécessaire). Bloquant (SteamCMD). Les jeux absents de la réponse n'ont pas pu être lus.
pub fn launch_options(ids: &[String]) -> HashMap<String, Vec<LaunchOpt>> {
    let mut map = HashMap::new();
    if ids.is_empty() {
        return map;
    }
    let _lock = Lock::acquire();
    if ensure().is_err() {
        return map;
    }
    let mut args: Vec<&str> = vec!["+@NoPromptForPassword", "1", "+login", "anonymous", "+app_info_update", "1"];
    for id in ids {
        args.push("+app_info_print");
        args.push(id);
    }
    args.push("+quit");
    let Ok(out) = run(&args) else { return map };
    for block in out.split("AppID : ").skip(1) {
        let id: String = block.chars().take_while(|c| c.is_ascii_digit()).collect();
        let Some(start) = block.find('{') else { continue };
        let tree = vdf(&block[start..]);
        let mut opts = vec![];
        if let Some(launch) = get(&tree, "config").and_then(|c| get(c, "launch")) {
            for (_, entry) in launch {
                let Vdf::Obj(e) = entry else { continue };
                let s = |k: &str| match get_str(e, k) {
                    Some(v) => v.to_string(),
                    None => String::new(),
                };
                let os = get(e, "config").and_then(|c| get_str(c, "oslist")).unwrap_or("windows").to_lowercase();
                if !os.contains("windows") || s("executable").is_empty() {
                    continue;
                }
                opts.push(LaunchOpt { exe: s("executable"), args: s("arguments"), desc: s("description") });
            }
        }
        if !id.is_empty() {
            map.insert(id, opts);
        }
    }
    map
}

/// Arbre VDF texte (sortie d'`app_info_print`) : paires clé/valeur, valeurs chaîne ou bloc.
enum Vdf {
    Str(String),
    Obj(Vec<(String, Vdf)>),
}

fn get<'a>(o: &'a [(String, Vdf)], k: &str) -> Option<&'a [(String, Vdf)]> {
    o.iter().find_map(|(key, v)| match v {
        Vdf::Obj(x) if key.eq_ignore_ascii_case(k) => Some(x.as_slice()),
        _ => None,
    })
}

fn get_str<'a>(o: &'a [(String, Vdf)], k: &str) -> Option<&'a str> {
    o.iter().find_map(|(key, v)| match v {
        Vdf::Str(s) if key.eq_ignore_ascii_case(k) => Some(s.as_str()),
        _ => None,
    })
}

/// Lit le premier bloc `{ … }` de `text`.
fn vdf(text: &str) -> Vec<(String, Vdf)> {
    let mut tokens = vec![];
    let mut it = text.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '{' | '}' => tokens.push(c.to_string()),
            '"' => {
                let mut s = String::from("\"");
                while let Some(c) = it.next() {
                    match c {
                        '\\' => {
                            if let Some(n) = it.next() {
                                s.push(n);
                            }
                        }
                        '"' => break,
                        c => s.push(c),
                    }
                }
                tokens.push(s);
            }
            _ => {}
        }
    }
    fn obj(t: &[String], i: &mut usize) -> Vec<(String, Vdf)> {
        let mut out = vec![];
        while *i < t.len() {
            let tok = &t[*i];
            *i += 1;
            if tok == "}" {
                break;
            }
            let Some(key) = tok.strip_prefix('"') else { continue };
            let Some(next) = t.get(*i) else { break };
            *i += 1;
            if next == "{" {
                out.push((key.to_string(), Vdf::Obj(obj(t, i))));
            } else if let Some(v) = next.strip_prefix('"') {
                out.push((key.to_string(), Vdf::Str(v.to_string())));
            }
        }
        out
    }
    let mut i = 1; // après la première accolade
    if tokens.first().map(String::as_str) != Some("{") {
        return vec![];
    }
    obj(&tokens, &mut i)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_launch_options() {
        let t = "{\n\"common\" { \"name\" \"X\" }\n\"config\" {\n\"launch\" {\n\"0\" { \"executable\" \"Launcher.exe\" \"type\" \"default\" \"config\" { \"oslist\" \"windows\" } }\n\"1\" { \"executable\" \"bin\\\\Game.exe\" \"arguments\" \"-nolauncher\" \"description\" \"Play\" }\n\"2\" { \"executable\" \"game.sh\" \"config\" { \"oslist\" \"linux\" } }\n}\n}\n}";
        let tree = vdf(t);
        let launch = get(get(&tree, "config").unwrap(), "launch").unwrap();
        assert_eq!(launch.len(), 3);
        let o = LaunchOpt { exe: "bin\\Game.exe".into(), args: "-nolauncher".into(), desc: "Play".into() };
        assert!(skips_launcher(&o, "Launcher.exe"));
        let p = LaunchOpt { exe: "Game.exe".into(), args: "--skip-launcher".into(), desc: String::new() };
        assert!(skips_launcher(&p, "Game.exe"));
        let q = LaunchOpt { exe: "Game.exe".into(), args: "-dx11".into(), desc: "DirectX 11".into() };
        assert!(!skips_launcher(&q, "Game.exe"));
        let r = LaunchOpt { exe: "Game.exe".into(), args: String::new(), desc: String::new() };
        assert!(skips_launcher(&r, "GameLauncher.exe"));
        // Warhammer III : le gestionnaire de mods n'est pas « le jeu sans launcher », « Skip Launcher » l'est (score 2).
        let m = LaunchOpt { exe: "twmm/twmm.exe".into(), args: String::new(), desc: "TW Mod Manager".into() };
        assert_eq!(launcher_score(&m, "launcher/launcher.exe"), 0);
        let g = LaunchOpt { exe: "Warhammer3.exe".into(), args: String::new(), desc: "Play Game (Skip Launcher)".into() };
        assert_eq!(launcher_score(&g, "launcher/launcher.exe"), 2);
    }
}
