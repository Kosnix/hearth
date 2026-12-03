//! Manette -> actions de navigation. Windows.Gaming.Input + XInput (bouton guide). Les manettes
//! PlayStation et Nintendo sont transmises en Xbox 360 par DS4Windows (voir `stores::ds4w`).

use std::sync::atomic::{AtomicU8, Ordering};
use std::thread;
use std::time::{Duration, Instant};
mod mouse;
pub use mouse::{set_chord, active as mouse_active, osk as osk_open, backspace, enter, send_text, set_active as set_mouse_active, set_osk};

use windows::core::{w, PCSTR};
use windows::Gaming::Input::{Gamepad, GamepadButtons, RawGameController};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::XboxController::{XInputGetState, XInputSetState, XINPUT_STATE, XINPUT_VIBRATION};
use windows::Win32::UI::WindowsAndMessaging::{PeekMessageW, MSG, PM_REMOVE, WM_HOTKEY};

/// L'ordre (valeurs entières) est partagé avec l'UI Slint (`nav(int)`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nav {
    Up,
    Down,
    Left,
    Right,
    Accept,
    Back,
    Guide,
    Menu,
    /// Hors manette de navigation : le mode souris a changé (L3 + R3) / le clavier visuel est demandé (Triangle en mode souris).
    Mouse,
    Osk,
    /// L1/LB, R1/RB : changement rapide de section (Jeux/Bibliothèque/Boutique) sans passer par la barre du haut.
    TabPrev,
    TabNext,
    /// L2/LT enfoncé / relâché : majuscules momentanées sur les claviers visuels (géré par le shell, pas par l'UI).
    ShiftOn,
    ShiftOff,
    /// Triangle / Y : action secondaire de l'écran (ex. effacer la recherche de la Bibliothèque).
    Alt,
    /// Carré / X : effacer (clavier virtuel).
    Erase,
}

// Masques au format XInput (wButtons).
const UP: u16 = 0x0001;
const DOWN: u16 = 0x0002;
const LEFT: u16 = 0x0004;
const RIGHT: u16 = 0x0008;
const START: u16 = 0x0010;
const GUIDE: u16 = 0x0400;
const A: u16 = 0x1000;
const B: u16 = 0x2000;
// Mêmes valeurs que les bits LB/RB d'XInput (wButtons) : pas de conversion nécessaire pour la manette Xbox.
const L1: u16 = 0x0100;
const R1: u16 = 0x0200;
const Y: u16 = 0x8000;
const X: u16 = 0x4000;
// Gâchettes : pas de bit dans wButtons ; bits des clics de stick, que la navigation n'utilise pas
// (jamais relus tels quels depuis XInput, voir le masque de `XInput::read`).
const L2: u16 = 0x0040;
const R2: u16 = 0x0080;
const DIRS: u16 = UP | DOWN | LEFT | RIGHT;

const MAP: [(u16, Nav); 13] = [
    (UP, Nav::Up),
    (DOWN, Nav::Down),
    (LEFT, Nav::Left),
    (RIGHT, Nav::Right),
    (A, Nav::Accept),
    (B, Nav::Back),
    (GUIDE, Nav::Guide),
    (START, Nav::Menu),
    (L1, Nav::TabPrev),
    (R1, Nav::TabNext),
    (L2, Nav::ShiftOn),
    (Y, Nav::Alt),
    (X, Nav::Erase),
];

/// L'événement en cours de traitement vient d'une direction maintenue (répétition), pas d'une pression :
/// lu par le rappel de `spawn`, sur le fil de la manette, au moment de l'appel.
static REPEATING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn repeating() -> bool {
    REPEATING.load(Ordering::Relaxed)
}

static FAST_REPEAT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Accélération de la répétition après 1,2 s de maintien (longues listes). À couper là où chaque pas
/// est grand (dock de jaquettes de l'accueil) : on y dépassait facilement le jeu visé.
pub fn set_fast_repeat(on: bool) {
    FAST_REPEAT.store(on, Ordering::Relaxed);
}

const POLL: Duration = Duration::from_millis(10);
const REPEAT_DELAY: Duration = Duration::from_millis(260);
const REPEAT_RATE: Duration = Duration::from_millis(80);
const REPEAT_FAST: Duration = Duration::from_millis(48);
const STICK: f64 = 0.5; // seuil de déviation du stick, 0..1

type GetState = unsafe extern "system" fn(u32, *mut XINPUT_STATE) -> u32;

/// Lance le thread de lecture ; `on_nav` est appelé depuis ce thread.
pub fn spawn(on_nav: impl Fn(Nav) + Send + Sync + 'static) {
    let on_nav = std::sync::Arc::new(on_nav);
    mouse::spawn(on_nav.clone());
    thread::spawn(move || {
        let on_nav = move |n: Nav| {
            stamp();
            (*on_nav)(n)
        };
        unsafe { RoInitialize(RO_INIT_MULTITHREADED).ok() };
        let get_state = xinput_get_state_ex().unwrap_or(xinput_get_state);
        let mut xinput = XInput { get_state, connected: [true; 4], tick: 0 };
        register_hotkeys();
        let mut prev = 0u16;
        let mut next_repeat = Instant::now();
        let mut hold_start = Instant::now();
        let mut next_erase = Instant::now();
        let mut next_count = Instant::now();
        loop {
            while let Some(nav) = poll_hotkey() {
                on_nav(nav);
            }
            let now = Instant::now();
            if now >= next_count {
                count_foreign();
                next_count = now + Duration::from_secs(2);
            }
            // Toutes les manettes en XInput / Windows.Gaming.Input : les PlayStation et Nintendo y
            // arrivent en Xbox 360 par DS4Windows (bouton PS = guide).
            let mut cur = read_wgi() | xinput.read();
            ANY_PAD.store(xinput.any(), Ordering::Relaxed);
            // Mode souris (sans clavier visuel) : la manette pilote le curseur, seule la touche guide reste à Hearth.
            if mouse::active() && !mouse::osk() {
                cur &= GUIDE;
            }
            let pressed = cur & !prev;
            for (bit, nav) in MAP {
                if pressed & bit != 0 {
                    on_nav(nav);
                }
            }
            let now = Instant::now();
            // Un stick/croix qui reste bloqué dans une direction (lecture HID parasite, dérive) ne doit pas
            // faire défiler le menu indéfiniment : passé 30 s de maintien continu, la répétition s'arrête
            // jusqu'au relâchement (assez pour parcourir toute une grande bibliothèque d'un seul appui).
            let stuck = now.duration_since(hold_start) > Duration::from_secs(30);
            if pressed & DIRS != 0 {
                next_repeat = now + REPEAT_DELAY;
                hold_start = now;
            } else if cur & DIRS != 0 && now >= next_repeat && !stuck {
                REPEATING.store(true, Ordering::Relaxed);
                for (bit, nav) in &MAP[..4] {
                    if cur & bit != 0 {
                        on_nav(*nav);
                    }
                }
                REPEATING.store(false, Ordering::Relaxed);
                // Maintenu : la répétition accélère après 1,2 s (défilement rapide des longues listes).
                let fast = FAST_REPEAT.load(Ordering::Relaxed) && now.duration_since(hold_start) > Duration::from_millis(1200);
                next_repeat = now + if fast { REPEAT_FAST } else { REPEAT_RATE };
            }
            // Carré / X maintenu : efface en continu (claviers virtuels ; sans effet ailleurs).
            if pressed & X != 0 {
                next_erase = now + REPEAT_DELAY;
            } else if cur & X != 0 && now >= next_erase {
                on_nav(Nav::Erase);
                next_erase = now + REPEAT_RATE;
            }
            if prev & !cur & L2 != 0 {
                on_nav(Nav::ShiftOff);
            }
            prev = cur;
            thread::sleep(POLL);
        }
    });
}

/// Ctrl+Alt+Maj + F1..F12 (haut, bas, gauche, droite, valider, retour, guide, menu, Triangle, Carré, L1, R1) = bouton de manette, quel que soit le focus : permet de piloter
/// et tester la console sans manette (scripts : SendKeys "^%+{UP}", "^%+g"…).
const HOTKEYS: [(VIRTUAL_KEY, Nav); 12] = [
    (VK_F1, Nav::Up),
    (VK_F2, Nav::Down),
    (VK_F3, Nav::Left),
    (VK_F4, Nav::Right),
    (VK_F5, Nav::Accept),
    (VK_F6, Nav::Back),
    (VK_F7, Nav::Guide),
    (VK_F8, Nav::Menu),
    (VK_F9, Nav::Alt),
    (VK_F10, Nav::Erase),
    (VK_F11, Nav::TabPrev),
    (VK_F12, Nav::TabNext),
];

fn register_hotkeys() {
    // Raccourcis de test réservés au poste de développement (fichier `dev-keys` dans le dossier de
    // Hearth, posé par tools/dev.ps1) : sinon ils seraient pris à toutes les autres applications.
    let base = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Hearth");
    if !base.join("dev-keys").exists() && std::env::var_os("HEARTH_DEV_TOPMOST").is_none() {
        return;
    }
    // Test : HEARTH_DEV_TOPMOST décale les raccourcis sur F13..F20 (une autre instance peut garder F1..F8).
    let shift = if std::env::var_os("HEARTH_DEV_TOPMOST").is_some() { 12 } else { 0 };
    let mods = MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_NOREPEAT;
    for (i, (vk, _)) in HOTKEYS.iter().enumerate() {
        // Échec (raccourci déjà pris par une autre instance) : sans conséquence hors des tests.
        let _ = unsafe { RegisterHotKey(None, i as i32 + 1, mods, vk.0 as u32 + shift) };
    }
}

fn poll_hotkey() -> Option<Nav> {
    let mut msg = MSG::default();
    unsafe { PeekMessageW(&mut msg, None, WM_HOTKEY, WM_HOTKEY, PM_REMOVE) }
        .as_bool()
        .then(|| HOTKEYS.get(msg.wParam.0.wrapping_sub(1)).map(|(_, n)| *n))
        .flatten()
}

/// XInputGetStateEx (ordinal 100, non documenté) expose le bouton guide.
fn xinput_get_state_ex() -> Option<GetState> {
    unsafe {
        let dll = LoadLibraryW(w!("xinput1_4.dll")).ok()?;
        let f = GetProcAddress(dll, PCSTR(100 as *const u8))?;
        Some(std::mem::transmute::<unsafe extern "system" fn() -> isize, GetState>(f))
    }
}

unsafe extern "system" fn xinput_get_state(i: u32, s: *mut XINPUT_STATE) -> u32 {
    XInputGetState(i, s)
}

fn read_wgi() -> u16 {
    let Ok(pads) = Gamepad::Gamepads() else { return 0 };
    let mut bits = 0;
    for pad in pads {
        let Ok(r) = pad.GetCurrentReading() else { continue };
        let b = r.Buttons;
        for (flag, bit) in [
            (GamepadButtons::DPadUp, UP),
            (GamepadButtons::DPadDown, DOWN),
            (GamepadButtons::DPadLeft, LEFT),
            (GamepadButtons::DPadRight, RIGHT),
            (GamepadButtons::A, A),
            (GamepadButtons::B, B),
            (GamepadButtons::Menu, START),
            (GamepadButtons::LeftShoulder, L1),
            (GamepadButtons::RightShoulder, R1),
            (GamepadButtons::Y, Y),
            (GamepadButtons::X, X),
        ] {
            if b.0 & flag.0 != 0 {
                bits |= bit;
            }
        }
        bits |= stick(r.LeftThumbstickX, r.LeftThumbstickY);
        if r.LeftTrigger > 0.5 {
            bits |= L2;
        }
        if r.RightTrigger > 0.5 {
            bits |= R2;
        }
    }
    bits
}

struct XInput {
    get_state: GetState,
    connected: [bool; 4],
    tick: u32,
}

impl XInput {
    fn read(&mut self) -> u16 {
        // Interroger un emplacement vide est lent : on ne le refait qu'une fois par seconde.
        self.tick = self.tick.wrapping_add(1);
        let retry = self.tick.is_multiple_of(100);
        let mut bits = 0;
        for i in 0..4 {
            if !self.connected[i] && !retry {
                continue;
            }
            let mut st = XINPUT_STATE::default();
            self.connected[i] = unsafe { (self.get_state)(i as u32, &mut st) } == 0;
            if self.connected[i] {
                let g = st.Gamepad;
                bits |= g.wButtons.0 & (DIRS | START | GUIDE | A | B | L1 | R1 | Y | X);
                if g.bLeftTrigger > 128 {
                    bits |= L2;
                }
                if g.bRightTrigger > 128 {
                    bits |= R2;
                }
                bits |= stick(g.sThumbLX as f64 / 32767.0, g.sThumbLY as f64 / 32767.0);
            }
        }
        bits
    }

    fn any(&self) -> bool {
        self.connected.iter().any(|c| *c)
    }
}

/// Direction du stick : seul l'axe dominant compte (un stick poussé un peu en biais déclenchait sinon
/// deux directions à la fois, ex. monter à la barre du haut et changer d'icône d'un seul geste).
fn stick(x: f64, y: f64) -> u16 {
    if x.abs().max(y.abs()) <= STICK {
        return 0;
    }
    if y.abs() >= x.abs() {
        if y > 0.0 { UP } else { DOWN }
    } else if x > 0.0 {
        RIGHT
    } else {
        LEFT
    }
}

/// Pictogrammes à afficher : 0 Xbox/générique, 1 PlayStation (une manette Sony est branchée).
static LAST_PAD: AtomicU8 = AtomicU8::new(0);
/// Manettes PlayStation et Nintendo branchées (transmises aux jeux par DS4Windows).
static FOREIGN: AtomicU8 = AtomicU8::new(0);
static ANY_PAD: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

const SONY: u16 = 0x054C;
const NINTENDO: u16 = 0x057E;

pub fn last_pad() -> u8 {
    LAST_PAD.load(Ordering::Relaxed)
}

/// Au moins une manette lisible (XInput) : condition du mode souris.
pub fn pad_connected() -> bool {
    ANY_PAD.load(Ordering::Relaxed)
}

/// Nombre de manettes PlayStation/Nintendo branchées (chacune a sa copie Xbox 360 créée par DS4Windows).
pub fn foreign_count() -> usize {
    FOREIGN.load(Ordering::Relaxed) as usize
}

/// Recompte les manettes PlayStation/Nintendo (vues par Hearth même cachées aux jeux par HidHide).
fn count_foreign() {
    let (mut sony, mut other) = (0u8, 0u8);
    if let Ok(l) = RawGameController::RawGameControllers() {
        for r in l {
            match r.HardwareVendorId() {
                Ok(SONY) => sony += 1,
                Ok(NINTENDO) => other += 1,
                _ => {}
            }
        }
    }
    FOREIGN.store(sony + other, Ordering::Relaxed);
    LAST_PAD.store((sony > 0) as u8, Ordering::Relaxed);
}

static LAST_INPUT: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// Instant du dernier ordre de navigation (mesure de latence : voir HEARTH_PERF dans le shell).
pub fn last_input() -> Option<Instant> {
    *LAST_INPUT.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn take_last_input() -> Option<Instant> {
    LAST_INPUT.lock().unwrap_or_else(|e| e.into_inner()).take()
}

fn stamp() {
    *LAST_INPUT.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stick_thresholds() {
        assert_eq!(stick(0.0, 0.0), 0);
        assert_eq!(stick(0.9, 0.0), RIGHT);
        assert_eq!(stick(-0.9, 0.6), LEFT);
        assert_eq!(stick(0.55, -0.8), DOWN);
        assert_eq!(stick(0.3, -0.3), 0);
    }
}

/// Test de vibration (Réglages > Manettes), 0,7 s, toutes manettes XInput (DS4Windows renvoie la
/// vibration de sa copie Xbox à la vraie manette PlayStation/Nintendo).
pub fn test_rumble() {
    thread::spawn(|| {
        let set = |v: u16| {
            for i in 0..4 {
                let vib = XINPUT_VIBRATION { wLeftMotorSpeed: v, wRightMotorSpeed: v };
                unsafe { XInputSetState(i, &vib) };
            }
        };
        set(50_000);
        thread::sleep(Duration::from_millis(700));
        set(0);
    });
}
