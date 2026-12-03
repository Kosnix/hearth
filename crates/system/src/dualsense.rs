//! Lecture HID brute du DualSense (hidapi, accès partagé avec DS4Windows), en complément de Windows.Gaming.Input : batterie
//! fiable y compris en Bluetooth (où `RawGameController::TryGetBatteryReport` ment souvent). La couleur
//! du bandeau lumineux est confiée à DS4Windows. Offsets du protocole tirés du pilote noyau Linux `hid-playstation.c`
//! (GPL-2.0-or-later, documentation du format uniquement, aucun code repris) :
//! - Entrée USB (report 0x01, 64 o) : octet de statut batterie 53 (bits 0-3 capacité, bits 4-7 état
//!   de charge), vérifié manette branchée. Bluetooth (report 0x31, 78 o) : un octet de séquence en
//!   plus avant l'état, donc octet 54.

use std::sync::{Mutex, OnceLock};

use hidapi::HidApi;

const VENDOR: u16 = 0x054C;
/// DualSense et DualSense Edge (mêmes rapports HID).
const PRODUCTS: [u16; 2] = [0x0CE6, 0x0DF2];

/// `HidApi::new()` réénumère tous les périphériques HID du système (SetupAPI) : coûteux à refaire à
/// chaque appel alors que `battery()` est interrogée en continu toutes les 10 s. On garde une seule
/// instance, rafraîchie (beaucoup plus légère qu'une recréation complète) à chaque usage.
fn with_api<T>(f: impl FnOnce(&HidApi) -> Option<T>) -> Option<T> {
    static API: OnceLock<Mutex<Option<HidApi>>> = OnceLock::new();
    let mut guard = API.get_or_init(|| Mutex::new(None)).lock().ok()?;
    if guard.is_none() {
        *guard = HidApi::new().ok();
    }
    let api = guard.as_mut()?;
    let _ = api.refresh_devices();
    f(api)
}

fn open() -> Option<hidapi::HidDevice> {
    with_api(|api| {
        let path = api.device_list().find(|d| d.vendor_id() == VENDOR && PRODUCTS.contains(&d.product_id()) && d.usage_page() == 0x01 && d.usage() == 0x05)?.path().to_owned();
        api.open_path(&path).ok()
    })
}

/// Pourcentage (0-100) et indicateur de charge, si le décodage est plausible (bits de charge connus) :
/// mieux vaut garder la valeur de Windows.Gaming.Input que d'en afficher une inventée.
pub fn battery() -> Option<(u32, bool)> {
    let dev = open()?;
    let mut buf = [0u8; 78];
    let n = dev.read_timeout(&mut buf, 200).ok()?;
    // Octet 52 de l'état de la manette, qui commence après l'identifiant du rapport (USB) ou après
    // l'identifiant et un octet de séquence (Bluetooth) : 53 en USB, 54 en Bluetooth (l'octet 53
    // y vaut 0, d'où des « 5 % » permanents en Bluetooth).
    let status = match (n, buf[0]) {
        (64, 0x01) => buf[53],
        (78, 0x31) => buf[54],
        _ => return None,
    };
    let capacity = (status & 0x0F) as u32;
    let charging = (status >> 4) & 0x0F;
    if !matches!(charging, 0x0 | 0x1 | 0x2 | 0xA | 0xB | 0xF) {
        return None;
    }
    let pct = if charging == 0x2 { 100 } else { (capacity * 10 + 5).min(100) };
    // 0x1 (charge active) et 0x2 (pleine, câble toujours branché) sont tous deux « en charge » à
    // l'écran : à 100 % la manette ne tire plus de courant mais reste sur le câble, l'utilisateur
    // s'attend à le voir plutôt qu'à retomber sur l'alerte batterie basse par défaut.
    Some((pct, matches!(charging, 0x1 | 0x2)))
}

