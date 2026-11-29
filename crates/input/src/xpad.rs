//! Manettes Sony (DualSense, DualSense Edge, DualShock 4) vues par les jeux comme des manettes Xbox 360
//! (XInput) : une manette virtuelle ViGEmBus par manette Sony, créée à sa connexion, retirée à sa
//! déconnexion. Les vibrations demandées par le jeu sont renvoyées à la vraie manette, et le numéro
//! de joueur s'affiche sur ses voyants (DualSense). Le bouton PS (guide) n'est pas transmis : il reste
//! réservé à Hearth.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

use vigem_client::{Client, TargetId, XButtons, XGamepad, Xbox360Wired};
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

use crate::hidpad::{self, Output, SonyState};

/// Emplacements XInput (0..3) occupés par nos manettes virtuelles : ignorés par la navigation de
/// Hearth (la vraie manette Sony y est déjà lue directement : pas de double lecture).
static SLOTS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

pub fn virtual_slots() -> Vec<u32> {
    SLOTS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Au moins une manette Sony a sa manette Xbox virtuelle.
pub fn present() -> bool {
    !SLOTS.lock().unwrap_or_else(|e| e.into_inner()).is_empty()
}

/// Une manette virtuelle et la vraie manette Sony qu'elle représente.
struct Target {
    pad: Xbox360Wired<Client>,
    last: XGamepad,
    /// Dernière lecture réussie de la vraie manette (une lecture ratée isolée ne la débranche pas).
    seen: Instant,
    slot: Option<u32>,
}

pub fn spawn() {
    thread::spawn(|| {
        unsafe { RoInitialize(RO_INIT_MULTITHREADED).ok() };
        // Le pilote peut être installé après le démarrage : on réessaie.
        while Client::connect().is_err() {
            thread::sleep(Duration::from_secs(20));
        }
        let mut targets: HashMap<String, Target> = HashMap::new();
        loop {
            let pads = sony_pads();
            let now = Instant::now();
            for (key, state) in &pads {
                if !targets.contains_key(key) {
                    if let Some(t) = plug(key) {
                        targets.insert(key.clone(), t);
                    }
                }
                let Some(t) = targets.get_mut(key) else { continue };
                t.seen = now;
                let pad = if captured() { XGamepad::default() } else { to_xinput(state) };
                if pad.buttons.raw != t.last.buttons.raw
                    || pad.left_trigger != t.last.left_trigger
                    || pad.right_trigger != t.last.right_trigger
                    || (pad.thumb_lx, pad.thumb_ly, pad.thumb_rx, pad.thumb_ry) != (t.last.thumb_lx, t.last.thumb_ly, t.last.thumb_rx, t.last.thumb_ry)
                {
                    // Échec d'envoi : état non mémorisé (renvoyé au tour suivant).
                    if t.pad.update(&pad).is_ok() {
                        t.last = pad;
                    }
                }
            }
            // Manette disparue depuis plus de 1,5 s : sa manette virtuelle est débranchée (pas avant :
            // une micro-coupure Bluetooth laisserait sinon des boutons bloqués dans le jeu).
            targets.retain(|key, t| {
                let gone = !pads.iter().any(|(k, _)| k == key) && now.duration_since(t.seen) > Duration::from_millis(1500);
                if gone {
                    let _ = t.pad.unplug();
                }
                !gone
            });
            *SLOTS.lock().unwrap_or_else(|e| e.into_inner()) = targets.values().filter_map(|t| t.slot).collect();
            thread::sleep(Duration::from_millis(if targets.is_empty() { 50 } else { 8 }));
        }
    });
}

/// Crée la manette virtuelle d'une manette Sony, renvoie ses vibrations à la vraie manette et lui
/// donne son numéro de joueur.
fn plug(key: &str) -> Option<Target> {
    let client = Client::connect().ok()?;
    let mut pad = Xbox360Wired::new(client, TargetId::XBOX360_WIRED);
    pad.plugin().ok()?;
    pad.wait_ready().ok()?;
    let slot = pad.get_user_index().ok().filter(|&i| i < 4);
    let player = slot.map_or(0, |s| s as u8 + 1);
    if let Some(path) = key.strip_prefix("hid:") {
        hidpad::send(path, Output { large: 0, small: 0, player });
        if let Ok(n) = pad.request_notification() {
            let path = path.to_string();
            // Vibrations du jeu → moteurs de la manette Sony (fil propre à cette manette ; il s'arrête
            // seul quand la manette virtuelle est débranchée).
            n.spawn_thread(move |_, d| hidpad::send(&path, Output { large: d.large_motor, small: d.small_motor, player }));
        }
    }
    Some(Target { pad, last: XGamepad { thumb_lx: 1, ..Default::default() }, seen: Instant::now(), slot })
}

/// Manettes Sony à transmettre aux jeux, chacune avec une clé stable : lues en HID (une par chemin,
/// vibrations possibles), sinon par Windows.Gaming.Input (identifiant de la manette).
fn sony_pads() -> Vec<(String, SonyState)> {
    let hid = hidpad::pads();
    if !hid.is_empty() {
        return hid.into_iter().map(|(path, _, _, s)| (format!("hid:{path}"), s)).collect();
    }
    // Manette principale (Réglages > Manettes) d'abord : elle devient le joueur 1.
    let primary = crate::primary_pad().unwrap_or_default();
    let mut v: Vec<(String, SonyState)> = crate::sony_pads()
        .iter()
        .filter_map(|r| {
            let id = r.NonRoamableId().ok()?.to_string();
            Some((format!("wgi:{id}"), crate::wgi_state(r)?))
        })
        .collect();
    v.sort_by_key(|(k, _)| k.strip_prefix("wgi:") != Some(primary.as_str()));
    v
}

fn axis(v: f64) -> i16 {
    ((v - 0.5) * 2.0 * 32767.0).clamp(-32767.0, 32767.0) as i16
}

/// État Sony → manette Xbox 360 : boutons 0 Carré, 1 Croix, 2 Rond, 3 Triangle, 4 L1, 5 R1, 6 L2,
/// 7 R2, 8 Create/Share, 9 Options, 10 L3, 11 R3, 12 PS (non transmis), 13 pavé tactile (= Back).
fn to_xinput(s: &SonyState) -> XGamepad {
    let on = |i: usize| s.buttons[i];
    let mut raw_bits = 0u16;
    for (i, bit) in [(1, 0x1000), (2, 0x2000), (0, 0x4000), (3, 0x8000), (4, 0x0100), (5, 0x0200), (8, 0x0020), (13, 0x0020), (9, 0x0010), (10, 0x0040), (11, 0x0080)] {
        if on(i) {
            raw_bits |= bit;
        }
    }
    raw_bits |= crate::hat_bits(s.hat);
    let (st, tr) = (s.sticks, s.triggers);
    let (lt, rt) = (if on(6) { 255 } else { (tr[0].clamp(0.0, 1.0) * 255.0) as u8 }, if on(7) { 255 } else { (tr[1].clamp(0.0, 1.0) * 255.0) as u8 });
    XGamepad {
        buttons: XButtons { raw: raw_bits },
        left_trigger: lt,
        right_trigger: rt,
        thumb_lx: axis(st[0]),
        thumb_ly: -axis(st[1]),
        thumb_rx: axis(st[2]),
        thumb_ry: -axis(st[3]),
    }
}

static CAPTURE: AtomicBool = AtomicBool::new(false);

/// Un overlay de Hearth (menu guide…) est ouvert : la manette lui appartient, le jeu ne reçoit rien.
pub fn set_capture(on: bool) {
    CAPTURE.store(on, Ordering::Relaxed);
}

#[link(name = "user32")]
extern "system" {
    fn GetForegroundWindow() -> isize;
    fn GetWindowThreadProcessId(hwnd: isize, pid: *mut u32) -> u32;
}
#[link(name = "kernel32")]
extern "system" {
    fn GetCurrentProcessId() -> u32;
}

/// La manette ne va aux jeux que si ni un overlay, ni la console elle-même (au premier plan) n'en ont l'usage.
fn captured() -> bool {
    if CAPTURE.load(Ordering::Relaxed) || crate::mouse::active() {
        return true;
    }
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(GetForegroundWindow(), &mut pid);
        pid == GetCurrentProcessId()
    }
}
