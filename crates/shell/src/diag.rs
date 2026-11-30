//! Diagnostic : les journaux de Hearth copiés sur une clé USB (Réglages > À propos), pour comprendre une
//! panne sur un PC sans explorateur. Rien de personnel : ni préférences (clé SteamGridDB) ni comptes.

use crate::i18n::tr;
use crate::{with_shell, Shell};

impl Shell {
    pub fn export_logs(&self) {
        std::thread::spawn(|| {
            let msg = match export() {
                Ok((n, dir)) => format!("{n} {} {dir}", tr("fichier(s) copié(s) dans")),
                Err(e) => e,
            };
            let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.push_notif(&tr("Journaux"), &msg)));
        });
    }
}

fn export() -> Result<(usize, String), String> {
    let usb = system::storage::drives().into_iter().find(|d| d.removable).ok_or_else(|| tr("Branchez une clé USB, puis recommencez"))?;
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let dest = std::path::PathBuf::from(&usb.name).join(format!("Hearth-journaux-{:04}{:02}{:02}-{:02}{:02}{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond));
    std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
    let base = stores::base_dir();
    let mut n = 0;
    for dir in [base.clone(), base.join("elevated"), stores::profile_dir()] {
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let p = e.path();
            let log = p.extension().is_some_and(|x| x.eq_ignore_ascii_case("log") || (dir.ends_with("elevated") && x.eq_ignore_ascii_case("txt")));
            if log && p.is_file() {
                let name = format!("{}{}", if dir.ends_with("elevated") { "elevated-" } else { "" }, e.file_name().to_string_lossy());
                if std::fs::copy(&p, dest.join(name)).is_ok() {
                    n += 1;
                }
            }
        }
    }
    let info = format!("Hearth {}\r\n", env!("HEARTH_VERSION"));
    let _ = std::fs::write(dest.join("version.txt"), info);
    Ok((n, dest.display().to_string()))
}
