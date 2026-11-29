//! Manettes Sony (DualSense, DualSense Edge, DualShock 4) lues directement en HID, en plus de
//! Windows.Gaming.Input. En Bluetooth, ces manettes démarrent en rapport « simplifié » (0x01, le seul
//! que décrit leur descripteur HID, donc le seul que Windows.Gaming.Input sache lire) ; beaucoup de
//! jeux (prise en charge native, SDL, Unity…) les passent en rapport « étendu » (0x31 DualSense,
//! 0x11 DualShock 4), et elles y restent jusqu'à leur extinction. Windows.Gaming.Input renvoie alors
//! le dernier état connu, sans erreur : la manette ne répondait plus dans Hearth en sortie de ces jeux.
//! Ici, les trois formats (USB, Bluetooth simplifié, Bluetooth étendu) sont décodés, d'après les
//! formats documentés par le pilote Linux `hid-playstation` et SDL (aucun code repris).
//!
//! Ouverture en mode partagé : Windows remet à chaque lecteur sa propre copie des rapports, ni les
//! jeux ni Windows.Gaming.Input n'en sont privés.

use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use hidapi::HidApi;

const SONY: u16 = 0x054C;
const DS4: [u16; 2] = [0x05C4, 0x09CC];
const DUALSENSE: [u16; 2] = [0x0CE6, 0x0DF2];

/// État d'une manette Sony, dans la numérotation de Windows.Gaming.Input pour rester interchangeable
/// avec elle : boutons 0 Carré, 1 Croix, 2 Rond, 3 Triangle, 4 L1, 5 R1, 6 L2, 7 R2, 8 Create/Share,
/// 9 Options, 10 L3, 11 R3, 12 PS, 13 pavé tactile ; croix directionnelle 0..7 (haut, puis sens
/// horaire), 8 au repos ; sticks 0..1 (0,5 au centre, Y croissant vers le bas) ; gâchettes 0..1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SonyState {
    pub buttons: [bool; 14],
    pub hat: u8,
    pub sticks: [f64; 4],
    pub triggers: [f64; 2],
}

/// Manette Sony ouverte en HID. Une entrée existe tant que la lecture fonctionne, même si la manette
/// n'envoie rien de neuf (l'état reste valable).
struct Pad {
    path: String,
    product: u16,
    state: Option<SonyState>,
    /// Rapport étendu Bluetooth (0x31 / 0x11) reçu.
    extended: bool,
    /// Bluetooth (rapports d'entrée plus courts qu'en USB, sorties avec CRC).
    bt: bool,
    /// Ordres de sortie (vibrations, voyants) traités par le fil de lecture de la manette.
    out: std::sync::mpsc::Sender<Output>,
    /// Numéro de joueur affiché (voyants), conservé pour les envois suivants (test de vibration).
    player: u8,
}

/// Sortie vers une manette : vibrations (moteur fort, moteur faible, 0-255) et numéro de joueur (1-4, 0 : inchangé).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Output {
    pub large: u8,
    pub small: u8,
    pub player: u8,
}

static STATES: Mutex<Vec<Pad>> = Mutex::new(Vec::new());

/// États des manettes Sony lues en HID, seulement si l'une d'elles est en rapport étendu Bluetooth
/// — le seul cas où Windows.Gaming.Input est muet. En USB ou en Bluetooth simplifié, il reste la
/// source (vide renvoyé), comme avant : aucun risque de régression sur ces modes qui fonctionnaient.
pub fn states() -> Vec<SonyState> {
    let l = STATES.lock().unwrap_or_else(|e| e.into_inner());
    if !l.iter().any(|p| p.extended && p.state.is_some()) {
        return vec![];
    }
    l.iter().filter_map(|p| p.state).collect()
}

/// Chaque manette Sony lue en HID, séparément (une manette Xbox virtuelle par manette) :
/// (chemin, produit, Bluetooth, état). Toutes les manettes ouvertes, quel que soit leur mode.
pub fn pads() -> Vec<(String, u16, bool, SonyState)> {
    STATES.lock().unwrap_or_else(|e| e.into_inner()).iter().filter_map(|p| p.state.map(|s| (p.path.clone(), p.product, p.bt, s))).collect()
}

/// Envoie vibrations et numéro de joueur à la manette `path` (sans effet si elle n'est plus là).
pub fn send(path: &str, o: Output) {
    if let Some(p) = STATES.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().find(|p| p.path == path) {
        if o.player != 0 {
            p.player = o.player;
        }
        let _ = p.out.send(Output { player: p.player, ..o });
    }
}

/// Test de vibration (Réglages > Manettes) : toutes les manettes Sony lues en HID, voyants conservés.
pub fn test_rumble(on: bool) {
    let v = if on { 200 } else { 0 };
    for p in STATES.lock().unwrap_or_else(|e| e.into_inner()).iter() {
        let _ = p.out.send(Output { large: v, small: v, player: p.player });
    }
}

/// Rapport de sortie : vibrations et (DualSense) voyants de joueur, sans toucher au bandeau lumineux.
/// Formats du pilote Linux `hid-playstation` (documentation du format uniquement).
fn output_report(product: u16, bt: bool, o: Output) -> Vec<u8> {
    let ds5 = DUALSENSE.contains(&product);
    // Voyants de joueur de la DualSense (5 diodes) : 1 = centre, 2 = deux, 3 = trois, 4 = quatre.
    let leds = match o.player {
        1 => 0x04,
        2 => 0x0A,
        3 => 0x15,
        4 => 0x1B,
        _ => 0,
    };
    let mut r = if bt { vec![0u8; 78] } else if ds5 { vec![0u8; 63] } else { vec![0u8; 32] };
    // Début de la partie commune : après l'en-tête (Bluetooth : numéro de rapport + 2 octets).
    let c = if bt { 3 } else { 1 };
    if ds5 {
        r[0] = if bt { 0x31 } else { 0x02 };
        if bt {
            r[2] = 0x10;
        }
        r[c] = 0x01 | 0x02; // vibration compatible + choix des moteurs
        r[c + 2] = o.small;
        r[c + 3] = o.large;
        if leds != 0 {
            r[c + 1] = 0x10; // voyants de joueur
            r[c + 43] = leds;
        }
    } else {
        r[0] = if bt { 0x11 } else { 0x05 };
        if bt {
            r[1] = 0xC0; // HID + CRC
        }
        r[c] = 0x01; // moteurs seulement (bandeau inchangé)
        r[c + 3] = o.small;
        r[c + 4] = o.large;
    }
    if bt {
        let mut seeded = Vec::with_capacity(75);
        seeded.push(0xA2);
        seeded.extend_from_slice(&r[..74]);
        let crc = crc32(&seeded).to_le_bytes();
        r[74..78].copy_from_slice(&crc);
    }
    r
}

/// CRC-32 standard (IEEE 802.3), attendu en Bluetooth par les manettes Sony.
fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in data {
        crc ^= byte as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// Recherche des manettes toutes les 2 s, un fil de lecture par manette ouverte.
pub fn spawn() {
    thread::spawn(|| {
        let Ok(mut api) = HidApi::new() else { return };
        loop {
            let _ = api.refresh_devices();
            let found: Vec<(String, u16)> = api
                .device_list()
                .filter(|d| d.vendor_id() == SONY && (DS4.contains(&d.product_id()) || DUALSENSE.contains(&d.product_id())))
                .filter(|d| d.usage_page() == 0x01 && d.usage() == 0x05)
                .map(|d| (d.path().to_string_lossy().into_owned(), d.product_id()))
                .collect();
            for (path, product) in found {
                if STATES.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|p| p.path == path) {
                    continue;
                }
                let Ok(cpath) = std::ffi::CString::new(path.clone()) else { continue };
                let Ok(dev) = api.open_path(&cpath) else { continue };
                let (tx, rx) = std::sync::mpsc::channel::<Output>();
                STATES.lock().unwrap_or_else(|e| e.into_inner()).push(Pad { path: path.clone(), product, state: None, extended: false, bt: false, player: 0, out: tx });
                thread::spawn(move || {
                    let mut buf = [0u8; 128];
                    let mut bt = false;
                    let mut last = Output::default();
                    loop {
                        // Sorties en attente (vibrations, voyants) : seule la plus récente compte.
                        if let Some(o) = rx.try_iter().last() {
                            if o != last {
                                let _ = dev.write(&output_report(product, bt, o));
                                last = o;
                            }
                        }
                        match dev.read_timeout(&mut buf, 20) {
                            Ok(0) => {}
                            Ok(n) => {
                                if let Some(s) = parse(product, &buf[..n]) {
                                    let extended = matches!(buf[0], 0x31 | 0x11);
                                    // USB : rapport complet de 64 octets ; Bluetooth : simplifié (court) ou étendu.
                                    bt = extended || n < 64;
                                    if let Some(e) = STATES.lock().unwrap_or_else(|e| e.into_inner()).iter_mut().find(|p| p.path == path) {
                                        e.state = Some(s);
                                        e.extended = extended;
                                        e.bt = bt;
                                    }
                                }
                            }
                            // Manette débranchée / éteinte : on l'oublie, la recherche la rouvrira.
                            Err(_) => break,
                        }
                    }
                    STATES.lock().unwrap_or_else(|e| e.into_inner()).retain(|p| p.path != path);
                });
            }
            thread::sleep(Duration::from_secs(2));
        }
    });
}

/// Décode un rapport d'entrée (premier octet = numéro de rapport, tel que le rend hidapi).
pub fn parse(product: u16, r: &[u8]) -> Option<SonyState> {
    let ds5 = DUALSENSE.contains(&product);
    // (début des sticks, gâchette gauche, droite, premier octet de boutons)
    let (st, l2, r2, b) = match (r.first()?, r.len()) {
        // USB : rapport complet de 64 octets.
        (0x01, n) if n >= 64 => {
            if ds5 {
                (1, 5, 6, 8)
            } else {
                (1, 8, 9, 5)
            }
        }
        // Bluetooth, mode simplifié (DualSense comme DualShock 4).
        (0x01, n) if n >= 10 => (1, 8, 9, 5),
        // Bluetooth, mode étendu : un (DualSense) ou deux (DualShock 4) octets d'en-tête de plus.
        (0x31, n) if ds5 && n >= 12 => (2, 6, 7, 9),
        (0x11, n) if !ds5 && n >= 12 => (3, 10, 11, 7),
        _ => return None,
    };
    let (b0, b1, b2) = (r[b], r[b + 1], r[b + 2]);
    let bit = |v: u8, m: u8| v & m != 0;
    let buttons = [
        bit(b0, 0x10),
        bit(b0, 0x20),
        bit(b0, 0x40),
        bit(b0, 0x80),
        bit(b1, 0x01),
        bit(b1, 0x02),
        bit(b1, 0x04),
        bit(b1, 0x08),
        bit(b1, 0x10),
        bit(b1, 0x20),
        bit(b1, 0x40),
        bit(b1, 0x80),
        bit(b2, 0x01),
        bit(b2, 0x02),
    ];
    let f = |i: usize| r[i] as f64 / 255.0;
    Some(SonyState { buttons, hat: (b0 & 0x0F).min(8), sticks: [f(st), f(st + 1), f(st + 2), f(st + 3)], triggers: [f(l2), f(r2)] })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(id: u8, len: usize) -> Vec<u8> {
        let mut r = vec![0u8; len];
        r[0] = id;
        r
    }

    #[test]
    fn dualsense_bluetooth_extended() {
        // Croix + chapeau à droite, Options, PS ; stick gauche poussé à gauche ; L2 à fond.
        let mut r = report(0x31, 78);
        r[2] = 0;
        r[3] = 128;
        r[4] = 128;
        r[5] = 128;
        r[6] = 255;
        r[9] = 0x20 | 2;
        r[10] = 0x20;
        r[11] = 0x01;
        let s = parse(0x0CE6, &r).unwrap();
        assert!(s.buttons[1] && s.buttons[9] && s.buttons[12] && !s.buttons[2]);
        assert_eq!(s.hat, 2);
        assert!(s.sticks[0] < 0.01 && (s.sticks[1] - 0.5).abs() < 0.01);
        assert!(s.triggers[0] > 0.99);
    }

    #[test]
    fn dualsense_usb_and_simple_bluetooth() {
        let mut usb = report(0x01, 64);
        usb[8] = 0x40 | 8; // Rond, chapeau au repos
        let s = parse(0x0CE6, &usb).unwrap();
        assert!(s.buttons[2] && s.hat == 8);
        let mut simple = report(0x01, 10);
        simple[5] = 0x20 | 4; // Croix, chapeau en bas
        simple[6] = 0x01; // L1
        let s = parse(0x0CE6, &simple).unwrap();
        assert!(s.buttons[1] && s.buttons[4] && s.hat == 4);
    }

    #[test]
    fn dualshock4_bluetooth_extended() {
        let mut r = report(0x11, 78);
        r[7] = 0x20 | 6; // Croix, chapeau à gauche
        r[9] = 0x01; // PS
        let s = parse(0x09CC, &r).unwrap();
        assert!(s.buttons[1] && s.buttons[12] && s.hat == 6);
    }

    #[test]
    fn unknown_reports_ignored() {
        assert!(parse(0x0CE6, &report(0x05, 64)).is_none());
        assert!(parse(0x0CE6, &report(0x31, 5)).is_none());
    }
}
