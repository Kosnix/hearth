//! Mode souris à la manette (connexion à un lanceur, navigateur…) : L3 + R3 l'active ou le quitte.
//! Stick gauche = curseur, A/Croix = clic, B/Rond = clic droit, stick droit = défilement, Y/Triangle = clavier visuel.
//! Toutes les manettes sont lues en XInput (les PlayStation/Nintendo via leur copie Xbox de DS4Windows).

use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Input::XboxController::{XInputGetState, XINPUT_GAMEPAD, XINPUT_STATE};

use crate::Nav;

static MOUSE: AtomicBool = AtomicBool::new(false);
static OSK: AtomicBool = AtomicBool::new(false);
static CHORD: AtomicBool = AtomicBool::new(true);

/// L3 + R3 n'active le mode souris que si aucun jeu ne tourne (les jeux utilisent ces deux clics : sprint, mêlée…).
pub fn set_chord(on: bool) {
    CHORD.store(on, Ordering::Relaxed);
}

pub fn active() -> bool {
    MOUSE.load(Ordering::Relaxed)
}

pub fn set_active(on: bool) {
    MOUSE.store(on, Ordering::Relaxed);
}

/// Le clavier visuel est ouvert : la manette navigue dedans au lieu de piloter la souris.
pub fn osk() -> bool {
    OSK.load(Ordering::Relaxed)
}

pub fn set_osk(on: bool) {
    OSK.store(on, Ordering::Relaxed);
}

fn send(inputs: &[INPUT]) {
    unsafe { SendInput(inputs, size_of::<INPUT>() as i32) };
}

fn mouse(dx: i32, dy: i32, data: i32, flags: MOUSE_EVENT_FLAGS) {
    send(&[INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx, dy, mouseData: data as u32, dwFlags: flags, ..Default::default() } } }]);
}

/// Texte tapé dans la fenêtre active (caractères Unicode : accents et symboles compris).
pub fn send_text(text: &str) {
    for u in text.encode_utf16() {
        let k = |flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wScan: u, dwFlags: KEYEVENTF_UNICODE | flags, ..Default::default() } } };
        send(&[k(KEYBD_EVENT_FLAGS(0)), k(KEYEVENTF_KEYUP)]);
    }
}

fn key(vk: VIRTUAL_KEY) {
    let k = |flags| INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, dwFlags: flags, ..Default::default() } } };
    send(&[k(KEYBD_EVENT_FLAGS(0)), k(KEYEVENTF_KEYUP)]);
}

/// Première manette XInput connectée ; un emplacement vide n'est réinterrogé que toutes les 0,5 s
/// (lent), la manette trouvée est relue directement.
struct Reader {
    slot: Option<u32>,
    next_scan: Instant,
}

impl Reader {
    fn read(&mut self) -> Option<XINPUT_GAMEPAD> {
        let get = |i: u32| {
            let mut st = XINPUT_STATE::default();
            (unsafe { XInputGetState(i, &mut st) } == 0).then_some(st.Gamepad)
        };
        if let Some(s) = self.slot {
            if let Some(g) = get(s) {
                return Some(g);
            }
            self.slot = None;
        }
        if Instant::now() < self.next_scan {
            return None;
        }
        self.next_scan = Instant::now() + Duration::from_millis(500);
        let (i, g) = (0..4).find_map(|i| get(i).map(|g| (i, g)))?;
        self.slot = Some(i);
        Some(g)
    }
}

/// Stick -1..1 avec zone morte, courbe progressive (précis au centre, rapide au bout).
fn curve(raw: i16) -> f64 {
    let v = raw as f64 / 32767.0;
    let m = v.abs().min(1.0);
    if m < 0.16 {
        0.0
    } else {
        v.signum() * ((m - 0.16) / 0.84).powf(2.0)
    }
}

const BTN_A: u16 = 0x1000;
const BTN_B: u16 = 0x2000;
const BTN_Y: u16 = 0x8000;
const L3: u16 = 0x0040;
const R3: u16 = 0x0080;

/// `on_event` reçoit `Nav::Mouse` (mode changé) et `Nav::Osk` (demande du clavier visuel).
pub fn spawn(on_event: Arc<dyn Fn(Nav) + Send + Sync>) {
    thread::spawn(move || {
        let mut reader = Reader { slot: None, next_scan: Instant::now() };
        let (mut chord, mut left, mut right, mut tri) = (false, false, false, false);
        let (mut fx, mut fy, mut wheel) = (0.0f64, 0.0f64, 0.0f64);
        loop {
            let Some(g) = reader.read() else {
                thread::sleep(Duration::from_millis(100));
                continue;
            };
            let b = g.wButtons.0;
            let on = |m: u16| b & m != 0;
            let both = on(L3) && on(R3);
            if both && !chord && (CHORD.load(Ordering::Relaxed) || active()) {
                let now = !active();
                set_active(now);
                if !now {
                    set_osk(false);
                }
                on_event(Nav::Mouse);
            }
            chord = both;
            if active() && !osk() {
                let (x, y) = (curve(g.sThumbLX), -curve(g.sThumbLY));
                // Vitesse proportionnelle à la définition (référence 1920 px) : sinon le curseur rampait en 4K.
                let speed = 9.0 * (unsafe { windows::Win32::UI::WindowsAndMessaging::GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CXSCREEN) }.max(1920) as f64 / 1920.0);
                fx += x * speed;
                fy += y * speed;
                let (dx, dy) = (fx as i32, fy as i32);
                if dx != 0 || dy != 0 {
                    mouse(dx, dy, 0, MOUSEEVENTF_MOVE);
                    fx -= dx as f64;
                    fy -= dy as f64;
                }
                wheel += curve(g.sThumbRY) * 18.0;
                if wheel.abs() >= 1.0 {
                    mouse(0, 0, wheel as i32, MOUSEEVENTF_WHEEL);
                    wheel -= wheel.trunc();
                }
                for (held, down, up, cur) in [(&mut left, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, on(BTN_A)), (&mut right, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, on(BTN_B))] {
                    if cur != *held {
                        mouse(0, 0, 0, if cur { down } else { up });
                        *held = cur;
                    }
                }
                if on(BTN_Y) && !tri {
                    on_event(Nav::Osk);
                }
                tri = on(BTN_Y);
            } else {
                // Mode quitté ou clavier ouvert : boutons relâchés, pas de clic fantôme.
                if left {
                    mouse(0, 0, 0, MOUSEEVENTF_LEFTUP);
                    left = false;
                }
                if right {
                    mouse(0, 0, 0, MOUSEEVENTF_RIGHTUP);
                    right = false;
                }
                tri = on(BTN_Y);
            }
            thread::sleep(Duration::from_millis(if active() { 6 } else { 30 }));
        }
    });
}

pub fn backspace() {
    key(VK_BACK);
}

pub fn enter() {
    key(VK_RETURN);
}
