//! HidHide (pilote libre de Nefarius) : les vraies manettes PlayStation/Nintendo sont cachées aux jeux, qui ne voient
//! que leurs copies Xbox (DS4Windows + ViGEmBus) ; DS4Windows et la console Hearth, sur liste blanche, les voient toujours.

use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

const NO_WINDOW: u32 = 0x0800_0000;

/// Outil en ligne de commande (selon la version, à la racine du dossier ou dans `x64`).
pub fn cli() -> Option<PathBuf> {
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".into());
    let dir = PathBuf::from(pf).join("Nefarius Software Solutions").join("HidHide");
    [dir.join("HidHideCLI.exe"), dir.join("x64").join("HidHideCLI.exe")].into_iter().find(|p| p.is_file())
}

pub fn installed() -> bool {
    cli().is_some()
}

pub fn run(args: &[&str]) -> Result<String, String> {
    let cli = cli().ok_or("HidHide non installé")?;
    let out = Command::new(cli).args(args).creation_flags(NO_WINDOW).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { format!("HidHide : code {}", out.status.code().unwrap_or(-1)) } else { err })
    }
}

/// Instance HID d'une manette Sony (054C) ou Nintendo (057E), en USB (`VID_054C`) ou en Bluetooth (`VID&0002054C`).
fn is_foreign(path: &str) -> bool {
    let p = path.to_uppercase();
    ["054C", "057E"].iter().any(|v| p.contains(&format!("VID_{v}")) || p.contains(&format!("VID&0002{v}")))
}

/// Chemins d'instance des manettes PlayStation/Nintendo dans l'inventaire JSON de `--dev-gaming`.
fn pad_paths(json: &str) -> Vec<String> {
    json.split("\"deviceInstancePath\"")
        .skip(1)
        .filter_map(|part| part.split('"').nth(1))
        .map(|v| v.replace("\\\\", "\\"))
        .filter(|p| is_foreign(p))
        .collect()
}

/// Applications autorisées (console, DS4Windows), manettes PlayStation/Nintendo présentes cachées, masquage activé (une seule commande).
pub fn enable(apps: &[&str]) -> Result<(), String> {
    let list = run(&["--dev-gaming"])?;
    let paths = pad_paths(&list);
    let mut args = vec![];
    for a in apps {
        args.extend(["--app-reg", *a]);
    }
    for p in &paths {
        args.extend(["--dev-hide", p.as_str()]);
    }
    args.push("--cloak-on");
    run(&args).map(|_| ())
}

pub fn disable() -> Result<(), String> {
    run(&["--cloak-off"]).map(|_| ())
}

pub fn active() -> bool {
    run(&["--cloak-state"]).is_ok_and(|s| s.contains("--cloak-on"))
}

#[cfg(test)]
mod tests {
    #[test]
    fn paths() {
        let j = r#"[{"friendlyName":"DualSense","devices":[{"present":true,"deviceInstancePath":"HID\\VID_054C&PID_0CE6&MI_03\\7&1&0&0000","baseContainerDeviceInstancePath":"USB\\VID_054C&PID_0CE6\\1"},{"deviceInstancePath":"HID\\{00001124-0000-1000-8000-00805f9b34fb}_VID&0002054c_PID&0ce6\\9&2"},{"deviceInstancePath":"HID\\VID_045E&PID_028E\\1"},{"deviceInstancePath":"HID\\VID_057E&PID_2009\\8&1"}]}]"#;
        assert_eq!(super::pad_paths(j), [r"HID\VID_054C&PID_0CE6&MI_03\7&1&0&0000", r"HID\{00001124-0000-1000-8000-00805f9b34fb}_VID&0002054c_PID&0ce6\9&2", r"HID\VID_057E&PID_2009\8&1"]);
    }
}
