//! Réglages système supplémentaires : Bluetooth (appairage), réseau actuel, plans d'alimentation, infos matérielles.

use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;

/// Lecture du registre (chaînes), pour les infos matérielles.
mod reg {
    use windows::core::{HSTRING, PCWSTR};
    use windows::Win32::System::Registry::{RegGetValueW, HKEY, RRF_RT_REG_SZ};

    pub fn string(root: HKEY, key: &str, name: &str) -> Option<String> {
        let (k, n) = (HSTRING::from(key), HSTRING::from(name));
        let mut buf = vec![0u16; 512];
        let mut len = (buf.len() * 2) as u32;
        let r = unsafe { RegGetValueW(root, PCWSTR(k.as_ptr()), PCWSTR(n.as_ptr()), RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr().cast()), Some(&mut len)) };
        r.is_ok().then(|| String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]))
    }
}

/// Lance une commande sans fenêtre et renvoie sa sortie (UTF-8 via chcp 65001).
fn command_output(cmd: &str) -> String {
    use std::os::windows::process::CommandExt;
    std::process::Command::new("cmd")
        .raw_arg(format!("/c chcp 65001 >nul & {cmd}"))
        .creation_flags(0x0800_0000)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .unwrap_or_default()
}

pub mod bluetooth {
    use windows::Devices::Bluetooth::{BluetoothConnectionStatus, BluetoothDevice};
    use windows::Devices::Enumeration::{DeviceInformation, DevicePairingKinds, DevicePairingResultStatus, DevicePairingRequestedEventArgs, DeviceUnpairingResultStatus};
    use windows::Foundation::TypedEventHandler;

    pub struct Dev {
        pub id: String,
        pub name: String,
        pub paired: bool,
        pub connected: bool,
    }

    /// Appareils Bluetooth appairés (`true`) ou détectés à proximité mais non appairés (`false`). Bloquant (secondes).
    pub fn devices(paired: bool) -> Vec<Dev> {
        let Ok(sel) = BluetoothDevice::GetDeviceSelectorFromPairingState(paired) else { return vec![] };
        let Some(list) = DeviceInformation::FindAllAsyncAqsFilter(&sel).ok().and_then(|a| a.join().ok()) else { return vec![] };
        let mut v: Vec<Dev> = list
            .into_iter()
            .filter_map(|d| {
                let name = d.Name().ok()?.to_string();
                if name.is_empty() {
                    return None;
                }
                let id = d.Id().ok()?;
                let connected = paired
                    && BluetoothDevice::FromIdAsync(&id)
                        .ok()
                        .and_then(|a| a.join().ok())
                        .and_then(|b| b.ConnectionStatus().ok())
                        .is_some_and(|s| s == BluetoothConnectionStatus::Connected);
                Some(Dev { id: id.to_string(), name, paired, connected })
            })
            .collect();
        v.sort_by_key(|d| (!d.connected, d.name.to_lowercase()));
        v
    }

    fn is_controller(name: &str) -> bool {
        let n = name.to_lowercase();
        ["wireless controller", "dualsense", "dualshock", "xbox", "gamepad", "controller"].iter().any(|k| n.contains(k))
    }

    /// Recherche d'appareils Bluetooth à proximité, en direct (`DeviceWatcher`) : chaque appareil est
    /// remonté dès sa découverte via `on_found`, pas seulement une fois les `secs` secondes écoulées
    /// (contrairement à `devices(false)`, qui prend une photo d'un coup — d'où une liste qui ne se
    /// remplissait qu'à la toute fin de la recherche). Couvre le Bluetooth classique et basse
    /// consommation (nécessaire pour les manettes Xbox, qui s'annoncent en BLE).
    pub fn scan(secs: u64, on_found: impl Fn(Dev) + Send + Sync + 'static) {
        use windows::Devices::Bluetooth::BluetoothLEDevice;
        use windows::Devices::Enumeration::DeviceWatcher;
        let on_found = std::sync::Arc::new(on_found);
        let mut watchers: Vec<DeviceWatcher> = vec![];
        let selectors = [BluetoothDevice::GetDeviceSelectorFromPairingState(false).ok(), BluetoothLEDevice::GetDeviceSelectorFromPairingState(false).ok()];
        for sel in selectors.into_iter().flatten() {
            let Ok(w) = DeviceInformation::CreateWatcherAqsFilter(&sel) else { continue };
            let cb = on_found.clone();
            let handler = TypedEventHandler::new(move |_, info: windows_core::Ref<'_, DeviceInformation>| {
                if let Some(info) = info.as_ref() {
                    if let (Ok(name), Ok(id)) = (info.Name(), info.Id()) {
                        let name = name.to_string();
                        if !name.is_empty() {
                            cb(Dev { id: id.to_string(), name, paired: false, connected: false });
                        }
                    }
                }
                Ok(())
            });
            if w.Added(&handler).is_ok() && w.Start().is_ok() {
                watchers.push(w);
            }
        }
        // Par pas de 100 ms : `scan_stop` (appairage demandé pendant la recherche) l'interrompt.
        SCAN_STOP.store(false, std::sync::atomic::Ordering::Relaxed);
        for _ in 0..secs * 10 {
            if SCAN_STOP.load(std::sync::atomic::Ordering::Relaxed) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
        for w in &watchers {
            let _ = w.Stop();
        }
    }

    static SCAN_STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

    /// Arrête la recherche en cours (`scan`) : on n'appaire pas pendant qu'elle tourne encore.
    pub fn scan_stop() {
        SCAN_STOP.store(true, std::sync::atomic::Ordering::Relaxed);
    }

    /// Manettes (DualSense, DualShock, Xbox…) à proximité et non appairées, en direct (voir `scan`).
    pub fn scan_controllers(secs: u64, on_found: impl Fn(Dev) + Send + Sync + 'static) {
        scan(secs, move |d| {
            if is_controller(&d.name) {
                on_found(d);
            }
        });
    }

    /// Appairage « personnalisé » plutôt que `PairAsync()` nu : une manette (ou tout appareil « appuyer
    /// pour confirmer ») attend un accord explicite de l'appli via l'événement `PairingRequested`, que
    /// l'appairage simple ne fournit pas — sans ça, Windows attend une confirmation qui ne vient jamais
    /// et l'appairage échoue ou expire (c'est ce que fait l'appli Paramètres de Windows en coulisses).
    pub fn pair(id: &str) -> Result<(), String> {
        let info = DeviceInformation::CreateFromIdAsync(&id.into()).and_then(|a| a.join()).map_err(|e| e.to_string())?;
        let custom = info.Pairing().and_then(|p| p.Custom()).map_err(|e| e.to_string())?;
        custom
            .PairingRequested(&TypedEventHandler::new(|_, args: windows_core::Ref<'_, DevicePairingRequestedEventArgs>| {
                if let Some(args) = args.as_ref() {
                    let _ = args.Accept();
                }
                Ok(())
            }))
            .map_err(|e| e.to_string())?;
        let r = custom.PairAsync(DevicePairingKinds::ConfirmOnly).and_then(|a| a.join()).map_err(|e| e.to_string())?;
        match r.Status() {
            Ok(DevicePairingResultStatus::Paired | DevicePairingResultStatus::AlreadyPaired) => Ok(()),
            Ok(s) => Err(format!("{s:?}")),
            Err(e) => Err(e.to_string()),
        }
    }

    pub fn unpair(id: &str) -> Result<(), String> {
        let info = DeviceInformation::CreateFromIdAsync(&id.into()).and_then(|a| a.join()).map_err(|e| e.to_string())?;
        let r = info.Pairing().and_then(|p| p.UnpairAsync()).and_then(|a| a.join()).map_err(|e| e.to_string())?;
        match r.Status() {
            Ok(DeviceUnpairingResultStatus::Unpaired | DeviceUnpairingResultStatus::AlreadyUnpaired) => Ok(()),
            Ok(s) => Err(format!("{s:?}")),
            Err(e) => Err(e.to_string()),
        }
    }
}

pub mod net {
    use windows::Networking::Connectivity::NetworkInformation;
    use windows::Networking::HostNameType;

    pub struct Link {
        pub name: String,
        pub wifi: bool,
        pub ip: String,
        /// Barres de signal Wi-Fi (0 à 5), si Windows les donne.
        pub bars: Option<u8>,
    }

    /// Connexion Internet active (Wi-Fi ou Ethernet) et adresse IPv4.
    pub fn current() -> Option<Link> {
        let p = NetworkInformation::GetInternetConnectionProfile().ok()?;
        let name = p.ProfileName().ok()?.to_string();
        let wifi = p.IsWlanConnectionProfile().unwrap_or(false);
        let adapter = p.NetworkAdapter().ok()?.NetworkAdapterId().ok()?;
        let ip = NetworkInformation::GetHostNames()
            .ok()?
            .into_iter()
            .find(|h| {
                h.Type().is_ok_and(|t| t == HostNameType::Ipv4)
                    && h.IPInformation().and_then(|i| i.NetworkAdapter()).and_then(|a| a.NetworkAdapterId()).is_ok_and(|id| id == adapter)
            })
            .and_then(|h| h.CanonicalName().ok())
            .map(|s| s.to_string())
            .unwrap_or_default();
        let bars = p.GetSignalBars().ok().and_then(|b| b.Value().ok());
        Some(Link { name, wifi, ip, bars })
    }
}

pub mod power {
    use super::command_output;

    pub struct Plan {
        pub guid: String,
        pub name: String,
        pub active: bool,
    }

    fn guid_in(s: &str) -> Option<String> {
        s.split(|c: char| !(c.is_ascii_hexdigit() || c == '-')).find(|t| t.len() == 36 && t.matches('-').count() == 4).map(String::from)
    }

    pub fn plans() -> Vec<Plan> {
        command_output("powercfg /list")
            .lines()
            .filter_map(|l| {
                let guid = guid_in(l)?;
                let name = l.split_once('(')?.1.split_once(')')?.0.trim().to_string();
                Some(Plan { guid, name, active: l.trim_end().ends_with('*') })
            })
            .collect()
    }

    pub fn set_plan(guid: &str) {
        command_output(&format!("powercfg /setactive {guid}"));
    }

    /// Délai en minutes (0 = jamais) sur secteur : mise en veille (`sleep`) ou extinction de l'écran.
    pub fn timeout(sleep: bool) -> Option<u32> {
        let sub = if sleep { "SUB_SLEEP STANDBYIDLE" } else { "SUB_VIDEO VIDEOIDLE" };
        let out = command_output(&format!("powercfg /query SCHEME_CURRENT {sub}"));
        let hex: Vec<&str> = out.lines().filter_map(|l| l.split("0x").nth(1)).collect();
        // Avant-dernière valeur : secteur ; dernière : batterie.
        let v = hex.get(hex.len().checked_sub(2)?)?;
        Some(u32::from_str_radix(v.trim(), 16).ok()? / 60)
    }

    /// Sur secteur et sur batterie (un portable débranché suit le même réglage).
    pub fn set_timeout(sleep: bool, minutes: u32) {
        let kind = if sleep { "standby-timeout" } else { "monitor-timeout" };
        command_output(&format!("powercfg /change {kind}-ac {minutes} & powercfg /change {kind}-dc {minutes}"));
    }

    /// Mise en veille. Les PC à veille moderne (S0, sans S3) refusent `SetSuspendState` : l'écran est
    /// alors éteint, ce qui les fait entrer dans leur veille. Faux si rien n'a pu être fait.
    pub fn sleep() -> bool {
        use windows::Win32::System::Power::{GetPwrCapabilities, SetSuspendState, SYSTEM_POWER_CAPABILITIES};
        let mut c = SYSTEM_POWER_CAPABILITIES::default();
        let s3 = unsafe { GetPwrCapabilities(&mut c) } && c.SystemS3;
        if s3 && unsafe { SetSuspendState(false, false, false) } {
            return true;
        }
        if c.AoAc || !s3 {
            use windows::Win32::Foundation::{LPARAM, WPARAM};
            use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, HWND_BROADCAST, SC_MONITORPOWER, WM_SYSCOMMAND};
            return unsafe { PostMessageW(Some(HWND_BROADCAST), WM_SYSCOMMAND, WPARAM(SC_MONITORPOWER as usize), LPARAM(2)) }.is_ok();
        }
        false
    }

    /// Redémarre (`restart`) ou éteint le PC tout de suite, sans délai ni avertissement de Windows et sans
    /// l'écran « des applications empêchent le redémarrage » (applications de la session fermées d'office).
    pub fn shutdown(restart: bool) -> bool {
        use windows::core::PCWSTR;
        use windows::Win32::Foundation::{CloseHandle, HANDLE, LUID};
        use windows::Win32::Security::{AdjustTokenPrivileges, LookupPrivilegeValueW, LUID_AND_ATTRIBUTES, SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY};
        use windows::Win32::System::Shutdown::{InitiateShutdownW, SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MAJOR_OTHER, SHUTDOWN_FORCE_OTHERS, SHUTDOWN_FORCE_SELF, SHUTDOWN_POWEROFF, SHUTDOWN_RESTART};
        use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        unsafe {
            let mut tok = HANDLE::default();
            if OpenProcessToken(GetCurrentProcess(), TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY, &mut tok).is_ok() {
                let mut luid = LUID::default();
                if LookupPrivilegeValueW(PCWSTR::null(), SE_SHUTDOWN_NAME, &mut luid).is_ok() {
                    let tp = TOKEN_PRIVILEGES { PrivilegeCount: 1, Privileges: [LUID_AND_ATTRIBUTES { Luid: luid, Attributes: SE_PRIVILEGE_ENABLED }] };
                    let _ = AdjustTokenPrivileges(tok, false, Some(&tp), 0, None, None);
                }
                let _ = CloseHandle(tok);
            }
            let kind = if restart { SHUTDOWN_RESTART } else { SHUTDOWN_POWEROFF };
            InitiateShutdownW(PCWSTR::null(), PCWSTR::null(), 0, kind | SHUTDOWN_FORCE_SELF | SHUTDOWN_FORCE_OTHERS, SHTDN_REASON_MAJOR_OTHER | SHTDN_REASON_FLAG_PLANNED) == 0
        }
    }

    /// Veille prolongée disponible (fichier d'hibernation présent ; `powercfg /hibernate on` sinon).
    pub fn hibernate_available() -> bool {
        use windows::Win32::System::Power::{GetPwrCapabilities, SYSTEM_POWER_CAPABILITIES};
        let mut c = SYSTEM_POWER_CAPABILITIES::default();
        let ok = unsafe { GetPwrCapabilities(&mut c) };
        ok && c.SystemS4 && c.HiberFilePresent
    }

    pub fn hibernate() {
        unsafe {
            let _ = windows::Win32::System::Power::SetSuspendState(true, false, false);
        }
    }
}

pub mod about {
    use super::{reg, HKEY_LOCAL_MACHINE};
    use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};

    /// Paires (libellé, valeur) : PC, Windows, processeur, mémoire.
    pub fn info() -> Vec<(&'static str, String)> {
        let win = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
        let get = |k: &str, n: &str| reg::string(HKEY_LOCAL_MACHINE, k, n).unwrap_or_default();
        let mut mem = MEMORYSTATUSEX { dwLength: size_of::<MEMORYSTATUSEX>() as u32, ..Default::default() };
        let ram = unsafe { GlobalMemoryStatusEx(&mut mem) }.map(|_| format!("{} Go", (mem.ullTotalPhys + 500_000_000) / 1_000_000_000)).unwrap_or_default();
        vec![
            ("PC", std::env::var("COMPUTERNAME").unwrap_or_default()),
            // Le registre garde « Windows 10 » même sous Windows 11 (build 22000 et plus).
            ("Windows", {
                let build = get(win, "CurrentBuild");
                let name = get(win, "ProductName");
                let name = if build.parse::<u32>().is_ok_and(|b| b >= 22000) { name.replace("Windows 10", "Windows 11") } else { name };
                format!("{name} {} (build {build})", get(win, "DisplayVersion"))
            }),
            ("Processeur", get(r"HARDWARE\DESCRIPTION\System\CentralProcessor\0", "ProcessorNameString").trim().to_string()),
            ("Mémoire", ram),
        ]
    }
}

pub mod install {
    /// Identifiant winget du client d'une boutique.
    pub fn client_id(store: &str) -> Option<&'static str> {
        match store {
            "Steam" => Some("Valve.Steam"),
            "Epic Games" => Some("EpicGames.EpicGamesLauncher"),
            "GOG" => Some("GOG.Galaxy"),
            _ => None,
        }
    }

    /// Installe un paquet via l'assistant administrateur (autorisation demandée une seule fois). Bloquant.
    pub fn winget(id: &str) -> Result<(), String> {
        if !crate::admin::enabled() {
            crate::admin::setup()?;
        }
        match crate::admin::request(&format!("winget {id}")) {
            // Assistant d'une ancienne version (liste d'opérations plus courte) : réinstallé une fois, puis nouvel essai.
            // (message déjà reformulé par `admin::explain`).
            Err(e) if e.contains("refusée") || e.contains("à mettre à jour") => {
                crate::admin::setup()?;
                crate::admin::request(&format!("winget {id}"))
            }
            r => r,
        }
    }

}
