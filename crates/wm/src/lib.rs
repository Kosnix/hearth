//! Fenêtres des jeux : lancement dans un Job Object, plein écran sans bordure, premier plan.
//! Aucune injection : uniquement des API Win32 publiques appliquées aux fenêtres d'autres processus.

pub mod compat;
pub mod cursor;
pub mod proctree;
pub mod apps;

pub use proctree::ProcTree;

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use windows::core::{HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, LPARAM, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    EnumDisplaySettingsW, GetMonitorInfoW, MonitorFromWindow, DEVMODEW, ENUM_CURRENT_SETTINGS, ENUM_REGISTRY_SETTINGS,
    MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Accessibility::{SetWinEventHook, HWINEVENTHOOK};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::*;

pub use windows::Win32::Foundation::HWND;

/// Taille minimale d'une fenêtre « principale » : en dessous (splash, dialogues de launcher), on n'y touche pas.
const MIN_W: i32 = 640;
const MIN_H: i32 = 480;

/// Un jeu lancé par le shell : tous ses processus enfants sont dans le même job — sauf ceux qu'un
/// lanceur relance hors du job (élévation), suivis par `tree` (filiation, même via un parent disparu).
pub struct Session {
    job: HANDLE,
    /// Dossier du jeu servant à reconnaître ses fenêtres ; vide pour un dossier trop large (Bureau,
    /// Téléchargements, racine d'un disque…) où d'autres programmes que le jeu sont rangés.
    dir: PathBuf,
    tree: ProcTree,
}

/// Dossier partagé par beaucoup de programmes : ne permet pas de dire qu'une fenêtre est celle du jeu.
fn broad_dir(d: &Path) -> bool {
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_default();
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from);
    let mut broad: Vec<PathBuf> = vec![home.clone(), home.join("Desktop"), home.join("Downloads"), home.join("Documents"), home.join("OneDrive")];
    broad.extend(["ProgramFiles", "ProgramFiles(x86)", "SystemRoot", "ProgramData", "PUBLIC"].iter().filter_map(|k| env(k)));
    // « C:\ » : préfixe et racine, deux composants.
    d.components().count() <= 2 || broad.iter().any(|b| b.as_path() == d)
}

/// Bloc d'environnement des jeux : celui de Hearth, sans ses propres réglages (`SLINT_*`, `HEARTH_*`).
fn game_env() -> Vec<u16> {
    let mut block: Vec<u16> = vec![];
    for (k, v) in std::env::vars_os() {
        let ks = k.to_string_lossy().to_uppercase();
        if ks.starts_with("SLINT_") || ks.starts_with("HEARTH_") {
            continue;
        }
        let mut kv = k.clone();
        kv.push("=");
        kv.push(v);
        block.extend(kv.to_string_lossy().encode_utf16());
        block.push(0);
    }
    block.push(0);
    block
}

impl Session {
    /// `dir` : dossier du jeu (dossier de travail, et repère pour reconnaître ses fenêtres) ; par
    /// défaut celui de l'exécutable. Un script (.bat, .ps1) est lancé par `cmd`/PowerShell : son
    /// dossier à lui doit être donné, sinon tout System32 passerait pour le jeu.
    pub fn launch(exe: &Path, args: &[String], dir: Option<&Path>) -> windows::core::Result<Session> {
        let dir = dir.map(Path::to_path_buf).or_else(|| exe.parent().map(Path::to_path_buf)).unwrap_or_default();
        let mut line = quote(&exe.to_string_lossy());
        for a in args {
            line.push(' ');
            line.push_str(&quote(a));
        }
        let mut line: Vec<u16> = line.encode_utf16().chain([0]).collect();
        let cwd = HSTRING::from(dir.as_os_str());
        let cwd = if dir.as_os_str().is_empty() { PCWSTR::null() } else { PCWSTR(cwd.as_ptr()) };
        let env = game_env();
        unsafe {
            let job = CreateJobObjectW(None, PCWSTR::null())?;
            let si = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..Default::default() };
            let mut pi = PROCESS_INFORMATION::default();
            // Suspendu le temps de l'ajouter au job, pour que ses enfants y soient aussi.
            let flags = CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT;
            if let Err(e) = CreateProcessW(PCWSTR::null(), Some(PWSTR(line.as_mut_ptr())), None, None, false, flags, Some(env.as_ptr().cast()), cwd, &si, &mut pi) {
                let _ = CloseHandle(job);
                return Err(e);
            }
            let _ = AssignProcessToJobObject(job, pi.hProcess);
            ResumeThread(pi.hThread);
            let _ = CloseHandle(pi.hThread);
            let _ = CloseHandle(pi.hProcess);
            let dir = if broad_dir(&dir) { PathBuf::new() } else { dir };
            Ok(Session { job, dir, tree: ProcTree::new(pi.dwProcessId) })
        }
    }

    /// Le jeu tourne-t-il encore : un processus dans le job, ou un descendant qui en est sorti (le
    /// job seul déclarait le jeu fermé dès que son lanceur quittait, partie en cours). À appeler
    /// régulièrement : c'est aussi ce qui fait connaître à l'arbre les nouveaux processus.
    pub fn alive(&self) -> bool {
        for pid in self.job_pids() {
            self.tree.add(pid);
        }
        let snap = self.tree.refresh();
        let mut info = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        let ok = unsafe {
            QueryInformationJobObject(
                Some(self.job),
                JobObjectBasicAccountingInformation,
                &mut info as *mut _ as _,
                size_of_val(&info) as u32,
                None,
            )
        };
        (ok.is_ok() && info.ActiveProcesses > 0) || self.tree.alive(&snap)
    }

    fn job_pids(&self) -> Vec<u32> {
        #[repr(C)]
        struct List {
            assigned: u32,
            listed: u32,
            ids: [usize; 256],
        }
        let mut l = List { assigned: 0, listed: 0, ids: [0; 256] };
        let ok = unsafe { QueryInformationJobObject(Some(self.job), JobObjectBasicProcessIdList, &mut l as *mut _ as _, size_of::<List>() as u32, None) };
        if ok.is_err() {
            return vec![];
        }
        l.ids[..(l.listed as usize).min(l.ids.len())].iter().map(|&p| p as u32).collect()
    }

    /// Fenêtre d'un processus du job, d'un descendant qui s'en est détaché (launcher relançant le vrai
    /// jeu avec élévation ou `breakaway`), ou à défaut d'un exécutable du dossier du jeu.
    pub fn owns(&self, hwnd: HWND) -> bool {
        self.owns_with(hwnd, &mut None)
    }

    /// `snap` : instantané des processus, pris au premier besoin seulement et partagé entre appels
    /// (en tester plusieurs fenêtres d'affilée n'en coûte qu'un).
    fn owns_with(&self, hwnd: HWND, snap: &mut Option<Vec<proctree::Proc>>) -> bool {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
        if pid == 0 {
            return false;
        }
        let (in_job, dir_match) = match unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) } {
            Ok(p) => {
                let mut in_job = Default::default();
                let _ = unsafe { IsProcessInJob(p, Some(self.job), &mut in_job) };
                let dir_match = !self.dir.as_os_str().is_empty() && image_path(p).is_some_and(|x| x.starts_with(&self.dir));
                unsafe {
                    let _ = CloseHandle(p);
                }
                (in_job.as_bool(), dir_match)
            }
            Err(_) => (false, false),
        };
        in_job || dir_match || self.tree.contains(pid, snap.get_or_insert_with(proctree::snapshot))
    }

    /// Fenêtres principales du jeu, la plus haute dans l'ordre Z en premier.
    pub fn windows(&self) -> Vec<HWND> {
        let mut snap = None;
        top_windows().into_iter().filter(|h| is_main_window(*h) && self.owns_with(*h, &mut snap)).collect()
    }

    pub fn main_window(&self) -> Option<HWND> {
        self.windows().into_iter().next()
    }

    /// Demande polie (WM_CLOSE) : le jeu peut afficher sa propre confirmation.
    pub fn close(&self) {
        for h in self.windows() {
            unsafe {
                let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
            }
        }
    }

    /// Fermeture forcée : le job, et les processus du jeu qui en sont sortis.
    pub fn kill(&self) {
        unsafe {
            let _ = TerminateJobObject(self.job, 1);
        }
        self.tree.kill();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.job);
        }
    }
}

/// Argument de ligne de commande selon les règles de Windows (CommandLineToArgvW) : les `\` qui
/// précèdent un `"` (ou le guillemet final) sont doublés, sinon `"C:\Jeux\X\"` perdait son guillemet.
fn quote(s: &str) -> String {
    if !s.is_empty() && !s.contains([' ', '\t', '"']) {
        return s.to_string();
    }
    let mut out = String::from("\"");
    // `slashes` : nombre de `\` consécutifs déjà écrits juste avant la position courante.
    let mut slashes = 0;
    for c in s.chars() {
        if c == '"' {
            out.push_str(&"\\".repeat(slashes + 1));
        }
        slashes = if c == '\\' { slashes + 1 } else { 0 };
        out.push(c);
    }
    out.push_str(&"\\".repeat(slashes));
    out.push('"');
    out
}

/// Processus propriétaire d'une fenêtre (0 si inconnu).
pub fn window_pid(h: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    pid
}

/// Fenêtres principales visibles (assez grandes pour être celle d'un jeu), ordre Z décroissant.
pub fn main_windows() -> Vec<HWND> {
    top_windows()
        .into_iter()
        .filter(|&h| {
            let mut r = RECT::default();
            unsafe {
                let _ = GetWindowRect(h, &mut r);
            }
            is_main_window(h) && r.right - r.left >= MIN_W && r.bottom - r.top >= MIN_H
        })
        .collect()
}

/// Un processus de ce nom d'exécutable (ex. « epicgameslauncher.exe », casse indifférente) tourne-t-il ?
pub fn process_running(exe: &str) -> bool {
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return false };
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut found = false;
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                if String::from_utf16_lossy(&e.szExeFile[..n]).eq_ignore_ascii_case(exe) {
                    found = true;
                    break;
                }
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

pub(crate) fn image_path(p: HANDLE) -> Option<PathBuf> {
    let mut buf = [0u16; 1024];
    let mut len = buf.len() as u32;
    unsafe { QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut len) }.ok()?;
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
}

pub(crate) fn top_windows() -> Vec<HWND> {
    unsafe extern "system" fn cb(h: HWND, l: LPARAM) -> windows::core::BOOL {
        (*(l.0 as *mut Vec<HWND>)).push(h);
        true.into()
    }
    let mut v: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut v as *mut _ as isize));
    }
    v
}

/// Fenêtre de dialogue ou fenêtre normale d'une application (barre de titre, ou rattachée à une autre) :
/// l'utilisateur s'en sert, elle ne doit pas se voir reprendre le premier plan.
pub fn is_dialog_like(h: HWND) -> bool {
    unsafe { GetWindow(h, GW_OWNER).is_ok() || GetWindowLongPtrW(h, GWL_STYLE) as u32 & WS_CAPTION.0 == WS_CAPTION.0 }
}

/// Visible, sans propriétaire, pas une fenêtre d'outil.
pub fn is_main_window(h: HWND) -> bool {
    unsafe {
        IsWindowVisible(h).as_bool()
            && GetWindow(h, GW_OWNER).is_err()
            && GetWindowLongPtrW(h, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 == 0
    }
}

fn monitor_rect(h: HWND) -> RECT {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(MonitorFromWindow(h, MONITOR_DEFAULTTONEAREST), &mut mi);
    }
    mi.rcMonitor
}

/// Plein écran fenêtré sans bordure sur l'écran de la fenêtre. Sans effet si c'est déjà le cas.
pub fn make_borderless(h: HWND) {
    unsafe {
        let mut r = RECT::default();
        let _ = GetWindowRect(h, &mut r);
        if r.right - r.left < MIN_W || r.bottom - r.top < MIN_H {
            return;
        }
        // Seules la barre de titre et la bordure comptent : un jeu plein écran garde souvent
        // WS_MINIMIZEBOX/WS_SYSMENU sur une fenêtre WS_POPUP, et il ne faut pas y toucher.
        let style = GetWindowLongPtrW(h, GWL_STYLE) as u32;
        if style & (WS_CAPTION | WS_THICKFRAME).0 == 0 {
            return;
        }
        let frame = (WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX).0;
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        let ex_frame = (WS_EX_DLGMODALFRAME | WS_EX_CLIENTEDGE | WS_EX_STATICEDGE | WS_EX_WINDOWEDGE).0;
        SetWindowLongPtrW(h, GWL_STYLE, (style & !frame) as isize);
        SetWindowLongPtrW(h, GWL_EXSTYLE, (ex & !ex_frame) as isize);
        fit(h, SWP_FRAMECHANGED);
    }
}

/// Cale la fenêtre sur tout son écran (sans toucher à son style).
pub fn fit_to_monitor(h: HWND) {
    fit(h, SET_WINDOW_POS_FLAGS(0));
}

fn fit(h: HWND, extra: SET_WINDOW_POS_FLAGS) {
    let m = monitor_rect(h);
    unsafe {
        let _ = SetWindowPos(
            h,
            None,
            m.left,
            m.top,
            m.right - m.left,
            m.bottom - m.top,
            extra | SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE,
        );
    }
}

/// Le jeu a pris l'écran pour lui : Direct3D exclusif, ou résolution de l'écran changée
/// (OpenGL/SDL « plein écran » classique). Ni modification ni overlay dans ce cas.
pub fn exclusive_fullscreen() -> bool {
    unsafe { SHQueryUserNotificationState() }.is_ok_and(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN) || display_mode_changed()
}

fn display_mode_changed() -> bool {
    let mode = |which| {
        let mut dm = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
        unsafe { EnumDisplaySettingsW(PCWSTR::null(), which, &mut dm) }.as_bool().then_some((dm.dmPelsWidth, dm.dmPelsHeight))
    };
    match (mode(ENUM_CURRENT_SETTINGS), mode(ENUM_REGISTRY_SETTINGS)) {
        (Some(cur), Some(reg)) => cur != reg,
        _ => false,
    }
}

pub fn foreground() -> HWND {
    unsafe { GetForegroundWindow() }
}

/// Le bureau qui reçoit les entrées est-il le bureau normal (pas l'écran sécurisé d'une invite
/// administrateur, de Ctrl+Alt+Suppr ou du verrouillage, où notre rendu peut être suspendu) ?
pub fn input_desktop_is_default() -> bool {
    use windows::Win32::System::StationsAndDesktops::{CloseDesktop, OpenInputDesktop, DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS};
    match unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) } {
        Ok(d) => {
            let _ = unsafe { CloseDesktop(d) };
            true
        }
        Err(_) => false,
    }
}

/// La fenêtre au premier plan appartient-elle à ce processus ?
pub fn foreground_is_mine() -> bool {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(foreground(), Some(&mut pid)) };
    pid == std::process::id()
}

/// Fenêtre de notre propre processus portant ce titre.
pub fn find_window(title: &str) -> Option<HWND> {
    let me = std::process::id();
    top_windows().into_iter().find(|&h| {
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
        let mut buf = [0u16; 128];
        let n = unsafe { GetWindowTextW(h, &mut buf) } as usize;
        pid == me && String::from_utf16_lossy(&buf[..n]) == title
    })
}

/// Titre d'une fenêtre (de n'importe quel processus).
pub fn window_title(h: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetWindowTextW(h, &mut buf) } as usize;
    String::from_utf16_lossy(&buf[..n])
}

/// La fenêtre couvre-t-elle tout son écran (plein écran, sans bordure) ?
pub fn covers_monitor(h: HWND) -> bool {
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(h, &mut r);
    }
    let m = monitor_rect(h);
    r.left <= m.left && r.top <= m.top && r.right >= m.right && r.bottom >= m.bottom
}

/// Overlay : style d'une fenêtre qui ne prend jamais le focus et n'apparaît pas dans Alt+Tab.
pub fn make_overlay(h: HWND) {
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE) as u32;
        SetWindowLongPtrW(h, GWL_EXSTYLE, (ex | (WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST).0) as isize);
    }
}

/// Affiche l'overlay par-dessus tout sans voler le focus au jeu.
pub fn show_overlay(h: HWND, x: i32, y: i32, w: i32, height: i32) {
    unsafe {
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), x, y, w, height, SWP_NOACTIVATE | SWP_SHOWWINDOW);
    }
}

pub fn hide(h: HWND) {
    unsafe {
        let _ = ShowWindow(h, SW_HIDE);
    }
}

pub fn is_visible(h: HWND) -> bool {
    unsafe { IsWindowVisible(h).as_bool() }
}

/// Rectangle de l'écran principal (pixels physiques).
pub fn primary_monitor() -> (i32, i32, i32, i32) {
    // Écran principal de Windows (origin 0,0) : la fenêtre du bureau, elle, couvre tous les écrans et
    // désignait celui qui en recouvre la plus grande part (pas forcément le principal).
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    unsafe {
        let _ = GetMonitorInfoW(MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY), &mut mi);
    }
    let m = mi.rcMonitor;
    (m.left, m.top, m.right - m.left, m.bottom - m.top)
}

/// Windows refuse SetForegroundWindow à un processus en arrière-plan, sauf s'il vient
/// d'injecter une entrée : on maintient Alt le temps de l'appel.
pub fn focus(h: HWND) {
    let key = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_MENU, dwFlags: flags, ..Default::default() } },
    };
    // F24 (touche absente des claviers) tapée pendant Alt : Alt seul, relâché, ouvrirait la barre de
    // menus des applications fenêtrées (émulateurs…).
    let other = |flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: VK_F24, dwFlags: flags, ..Default::default() } },
    };
    unsafe {
        SendInput(&[key(KEYBD_EVENT_FLAGS(0))], size_of::<INPUT>() as i32);
        if IsIconic(h).as_bool() {
            let _ = ShowWindow(h, SW_RESTORE);
        }
        let _ = SetForegroundWindow(h);
        SendInput(&[other(KEYBD_EVENT_FLAGS(0)), other(KEYEVENTF_KEYUP), key(KEYEVENTF_KEYUP)], size_of::<INPUT>() as i32);
    }
}

pub fn minimize(h: HWND) {
    unsafe {
        let _ = ShowWindow(h, SW_MINIMIZE);
    }
}

type WindowHook = Box<dyn Fn(HWND)>;

thread_local! {
    static ON_WINDOW: RefCell<Option<WindowHook>> = const { RefCell::new(None) };
}

/// Appelle `f` pour chaque fenêtre principale d'un autre processus qui apparaît ou passe au premier plan.
/// À appeler depuis le thread de l'UI (sa boucle de messages délivre les événements).
pub fn watch(f: impl Fn(HWND) + 'static) {
    ON_WINDOW.with(|c| *c.borrow_mut() = Some(Box::new(f)));
    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
    unsafe {
        SetWinEventHook(EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, None, Some(on_event), 0, 0, flags);
        SetWinEventHook(EVENT_OBJECT_SHOW, EVENT_OBJECT_SHOW, None, Some(on_event), 0, 0, flags);
    }
}

unsafe extern "system" fn on_event(_: HWINEVENTHOOK, _: u32, h: HWND, obj: i32, child: i32, _: u32, _: u32) {
    if obj != OBJID_WINDOW.0 || child != 0 || !is_main_window(h) {
        return;
    }
    ON_WINDOW.with(|c| {
        if let Ok(c) = c.try_borrow() {
            if let Some(f) = c.as_ref() {
                f(h);
            }
        }
    });
}

/// Nom de l'exécutable (minuscules) du processus qui possède la fenêtre.
pub fn exe_name(h: HWND) -> String {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    let Ok(p) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) }) else { return String::new() };
    let mut buf = [0u16; 512];
    let mut n = buf.len() as u32;
    let ok = unsafe { QueryFullProcessImageNameW(p, PROCESS_NAME_WIN32, PWSTR(buf.as_mut_ptr()), &mut n) }.is_ok();
    let _ = unsafe { CloseHandle(p) };
    if !ok {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..n as usize]).rsplit('\\').next().unwrap_or("").to_lowercase()
}

/// Réduit sans prendre le focus les grandes fenêtres visibles des processus donnés (ex. fenêtre
/// principale du client Steam). Renvoie le nombre réduit. Une petite fenêtre (boîte de dialogue :
/// connexion, confirmation…) n'est jamais touchée — sinon un dialogue qui réclame une action de
/// l'utilisateur (ex. « connectez-vous dans la fenêtre Steam ») serait réduit aussitôt rouvert,
/// le piégeant en boucle sans jamais pouvoir l'atteindre.
pub fn minimize_windows_of(exes: &[&str]) -> usize {
    let mut count = 0;
    for h in top_windows() {
        unsafe {
            if !IsWindowVisible(h).as_bool() || IsIconic(h).as_bool() {
                continue;
            }
        }
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(h, &mut r);
        }
        if r.right - r.left < MIN_W || r.bottom - r.top < MIN_H {
            continue;
        }
        if exes.contains(&exe_name(h).as_str()) {
            unsafe {
                let _ = ShowWindow(h, SW_SHOWMINNOACTIVE);
            }
            count += 1;
        }
    }
    count
}

/// Met au premier plan la première fenêtre visible (de taille réelle) d'un de ces processus — ex. la
/// fenêtre de connexion de Steam, sinon cachée derrière la console plein écran. Vrai si trouvée.
pub fn focus_window_of(exes: &[&str]) -> bool {
    for h in top_windows() {
        unsafe {
            if !IsWindowVisible(h).as_bool() {
                continue;
            }
        }
        if !exes.contains(&exe_name(h).as_str()) {
            continue;
        }
        // Une fenêtre réduite a une taille de quelques pixels : restaurée d'abord, sa vraie taille ensuite
        // (sinon la fenêtre de connexion de Steam, réduite par Hearth, n'était jamais ramenée devant).
        let mut r = RECT::default();
        unsafe {
            let iconic = IsIconic(h).as_bool();
            let mut p = WINDOWPLACEMENT { length: size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
            if iconic && GetWindowPlacement(h, &mut p).is_ok() {
                r = p.rcNormalPosition;
            } else {
                let _ = GetWindowRect(h, &mut r);
            }
            if r.right - r.left < MIN_W || r.bottom - r.top < MIN_H {
                continue;
            }
            if iconic {
                let _ = ShowWindow(h, SW_RESTORE);
            }
        }
        focus(h);
        return true;
    }
    false
}

/// Ctrl est-il enfoncé ? (les raccourcis de test Ctrl+Alt+Maj+F1..F8 ne doivent pas fermer la console via Alt+F4)
pub fn ctrl_down() -> bool {
    unsafe { GetAsyncKeyState(VK_CONTROL.0 as i32) < 0 }
}

/// La fenêtre existe-t-elle encore ?
pub fn is_alive(h: HWND) -> bool {
    unsafe { IsWindow(Some(h)).as_bool() }
}

/// Demande la fermeture normale d'une fenêtre (WM_CLOSE).
pub fn close_window(h: HWND) {
    unsafe {
        let _ = PostMessageW(Some(h), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
}

/// Termine le processus qui possède la fenêtre (fermeture forcée).
pub fn kill_owner(h: HWND) {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    if pid != 0 && pid != std::process::id() {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("taskkill").args(["/pid", &pid.to_string(), "/t", "/f"]).creation_flags(0x0800_0000).status();
    }
}

/// Fenêtre au premier plan appartenant à un autre processus que `exclude` (noms d'exécutables en minuscules) et assez grande pour être un jeu.
pub fn foreground_game(exclude: &[&str]) -> Option<HWND> {
    let h = foreground();
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
    if h.0.is_null() || pid == std::process::id() || !is_main_window(h) {
        return None;
    }
    let mut r = RECT::default();
    unsafe {
        let _ = GetWindowRect(h, &mut r);
    }
    if r.right - r.left < MIN_W || r.bottom - r.top < MIN_H {
        return None;
    }
    let name = exe_name(h);
    (!name.is_empty() && !exclude.contains(&name.as_str())).then_some(h)
}

/// Force la fenêtre à se redimensionner (1 pixel de moins puis retour) : après un jeu qui a changé la résolution,
/// la surface de rendu garde parfois une mauvaise taille (bande non peinte en haut de l'écran).
pub fn nudge(h: HWND) {
    let m = monitor_rect(h);
    let (w, hh) = (m.right - m.left, m.bottom - m.top);
    unsafe {
        let flags = SWP_NOZORDER | SWP_NOOWNERZORDER | SWP_NOACTIVATE;
        let _ = SetWindowPos(h, None, m.left, m.top, w, hh - 1, flags);
        let _ = SetWindowPos(h, None, m.left, m.top, w, hh, flags);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn quoting() {
        assert_eq!(super::quote("a.exe"), "a.exe");
        assert_eq!(super::quote(r"C:\Program Files\x.exe"), r#""C:\Program Files\x.exe""#);
        assert_eq!(super::quote(""), r#""""#);
        assert_eq!(super::quote(r"C:\Jeux X\"), r#""C:\Jeux X\\""#);
        assert_eq!(super::quote(r#"a "b""#), r#""a \"b\"""#);
        assert_eq!(super::quote(r#"a\"b"#), r#""a\\\"b""#);
    }
}
