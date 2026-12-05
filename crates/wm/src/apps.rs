//! « Programmes ouverts » : applications avec une fenêtre et lanceurs de jeux de la session, regroupés
//! par programme (processus racine et ses sous-processus), avec leur mémoire. Processus de Windows,
//! Hearth et programmes lancés en administrateur (impossibles à fermer) écartés.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use windows::core::HSTRING;
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND};
use windows::Win32::Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, PROCESS_VM_READ};

use crate::proctree::{snapshot, Proc};

/// Programmes de Windows ou de Hearth : jamais listés (les fermer casserait la session ou la console).
const HIDDEN: &[&str] = &[
    "explorer.exe",
    "applicationframehost.exe",
    "systemsettings.exe",
    "textinputhost.exe",
    "shellexperiencehost.exe",
    "startmenuexperiencehost.exe",
    "searchhost.exe",
    "lockapp.exe",
    "hearth.exe",
    "hearth-shell.exe",
    "hearth-helper.exe",
];

pub struct App {
    /// Processus racine du programme.
    pub pid: u32,
    /// Racine et sous-processus (hors autres programmes listés, ex. un jeu lancé par Steam).
    pub pids: Vec<u32>,
    pub name: String,
    /// Nom d'exécutable, en minuscules.
    pub exe: String,
    pub path: PathBuf,
    /// Mémoire utilisée (octets, somme des processus du programme).
    pub mem: u64,
    /// Fenêtres principales visibles (valeurs de HWND).
    pub windows: Vec<isize>,
    pub launcher: bool,
}

impl App {
    pub fn window(&self) -> Option<HWND> {
        self.windows.first().map(|&h| HWND(h as *mut _))
    }
}

/// Programmes ouverts. `launchers` : exécutables de lanceurs (minuscules), listés même sans fenêtre.
pub fn apps(launchers: &[&str]) -> Vec<App> {
    let snap = snapshot();
    let by_pid: HashMap<u32, &Proc> = snap.iter().map(|p| (p.pid, p)).collect();
    let me = std::process::id();
    let session = session_of(me);
    let sys = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()).to_lowercase();

    let mut wins: HashMap<u32, Vec<isize>> = HashMap::new();
    for h in crate::top_windows() {
        if crate::is_main_window(h) && !crate::window_title(h).trim().is_empty() {
            wins.entry(crate::window_pid(h)).or_default().push(h.0 as isize);
        }
    }
    let is_launcher = |exe: &str| launchers.contains(&exe);
    // Remonte aux processus parents du même programme : même exécutable (navigateurs), ou assistant
    // d'un lanceur sous un lanceur (steamwebhelper → steam). Un jeu lancé par Steam reste à part.
    let root_of = |pid: u32| {
        let mut cur = pid;
        for _ in 0..16 {
            let Some(p) = by_pid.get(&cur) else { break };
            let Some(parent) = by_pid.get(&p.parent).filter(|q| q.pid != cur) else { break };
            if parent.exe == p.exe || (is_launcher(&p.exe) && is_launcher(&parent.exe)) {
                cur = parent.pid;
            } else {
                break;
            }
        }
        cur
    };
    let mut roots: Vec<u32> = vec![];
    for p in &snap {
        if wins.contains_key(&p.pid) || is_launcher(&p.exe) {
            let r = root_of(p.pid);
            if !roots.contains(&r) {
                roots.push(r);
            }
        }
    }
    let root_set: HashSet<u32> = roots.iter().copied().collect();
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for p in &snap {
        if p.parent != p.pid {
            children.entry(p.parent).or_default().push(p.pid);
        }
    }

    let mut out = vec![];
    for root in roots {
        let Some(p) = by_pid.get(&root) else { continue };
        if root == me || HIDDEN.contains(&p.exe.as_str()) || session_of(root) != session {
            continue;
        }
        let Some(path) = image(root) else { continue };
        // Windows lui-même, ou programme lancé en administrateur (pas le droit de le fermer).
        if path.to_string_lossy().to_lowercase().starts_with(&sys) || !can_terminate(root) {
            continue;
        }
        // Sous-processus (tous niveaux), sauf ceux qui sont eux-mêmes des programmes listés.
        let mut pids = vec![root];
        let mut i = 0;
        while i < pids.len() {
            for &c in children.get(&pids[i]).map(Vec::as_slice).unwrap_or(&[]) {
                if !root_set.contains(&c) && !pids.contains(&c) {
                    pids.push(c);
                }
            }
            i += 1;
        }
        let windows: Vec<isize> = pids.iter().filter_map(|q| wins.get(q)).flatten().copied().collect();
        let mem = pids.iter().map(|&q| memory(q)).sum();
        let name = describe(&path).unwrap_or_else(|| stem(&path));
        out.push(App { pid: root, pids, name, exe: p.exe.clone(), path, mem, windows, launcher: is_launcher(&p.exe) });
    }
    out.sort_by(|a, b| b.mem.cmp(&a.mem));
    out
}

/// Fermeture polie : fenêtres principales fermées (WM_CLOSE). Faux si le programme n'en a aucune.
pub fn close(a: &App) -> bool {
    for &h in &a.windows {
        crate::close_window(HWND(h as *mut _));
    }
    !a.windows.is_empty()
}

/// Fermeture forcée du programme et de ses sous-processus (pas des autres programmes qu'il a lancés).
pub fn kill(a: &App) {
    for &pid in a.pids.iter().rev() {
        if pid == std::process::id() {
            continue;
        }
        unsafe {
            if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) {
                let _ = TerminateProcess(h, 1);
                let _ = CloseHandle(h);
            }
        }
    }
}

fn session_of(pid: u32) -> u32 {
    let mut s = u32::MAX;
    let _ = unsafe { ProcessIdToSessionId(pid, &mut s) };
    s
}

fn open(pid: u32, access: windows::Win32::System::Threading::PROCESS_ACCESS_RIGHTS) -> Option<HANDLE> {
    unsafe { OpenProcess(access, false, pid) }.ok()
}

fn image(pid: u32) -> Option<PathBuf> {
    let h = open(pid, PROCESS_QUERY_LIMITED_INFORMATION)?;
    let p = crate::image_path(h);
    unsafe {
        let _ = CloseHandle(h);
    }
    p
}

fn can_terminate(pid: u32) -> bool {
    open(pid, PROCESS_TERMINATE).map(|h| unsafe { CloseHandle(h) }).is_some()
}

fn memory(pid: u32) -> u64 {
    let Some(h) = open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_VM_READ).or_else(|| open(pid, PROCESS_QUERY_LIMITED_INFORMATION)) else { return 0 };
    let mut c = PROCESS_MEMORY_COUNTERS { cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    let ok = unsafe { K32GetProcessMemoryInfo(h, &mut c, c.cb) }.as_bool();
    unsafe {
        let _ = CloseHandle(h);
    }
    if ok { c.WorkingSetSize as u64 } else { 0 }
}

fn stem(path: &Path) -> String {
    let s = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

/// Description du fichier (« Google Chrome », « Discord »), langue déclarée par l'exécutable.
fn describe(path: &Path) -> Option<String> {
    let file = HSTRING::from(path.as_os_str());
    unsafe {
        let size = GetFileVersionInfoSizeW(&file, None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(&file, None, size, buf.as_mut_ptr() as *mut _).ok()?;
        let query = |q: &str| -> Option<(*const u8, u32)> {
            let mut ptr = std::ptr::null_mut();
            let mut len = 0u32;
            VerQueryValueW(buf.as_ptr() as *const _, &HSTRING::from(q), &mut ptr, &mut len).as_bool().then_some((ptr as *const u8, len))
        };
        let mut langs: Vec<String> = vec![];
        if let Some((p, len)) = query(r"\VarFileInfo\Translation") {
            let t = std::slice::from_raw_parts(p as *const u16, len as usize / 2);
            for pair in t.chunks(2).filter(|c| c.len() == 2) {
                langs.push(format!("{:04x}{:04x}", pair[0], pair[1]));
            }
        }
        langs.extend(["040904b0".into(), "040904e4".into(), "000004b0".into()]);
        for l in langs {
            if let Some((p, len)) = query(&format!(r"\StringFileInfo\{l}\FileDescription")) {
                let s = std::slice::from_raw_parts(p as *const u16, len as usize);
                let s = String::from_utf16_lossy(s).trim_end_matches('\0').trim().to_string();
                if !s.is_empty() {
                    return Some(s);
                }
            }
        }
        None
    }
}
