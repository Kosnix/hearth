//! Fin d'un jeu (quitté, terminé ou lancement annulé) : les clients de boutique et lanceurs démarrés
//! pour le lancer sont fermés aussi. Ce qui tournait déjà avant le lancement n'est pas touché.

use std::collections::HashSet;
use std::os::windows::process::CommandExt;

use crate::Shell;

/// Clients de boutique et lanceurs (noms d'exécutables en minuscules).
const LAUNCHERS: &[&str] = &[
    "steam.exe",
    "steamwebhelper.exe",
    "epicgameslauncher.exe",
    "epicwebhelper.exe",
    "eadesktop.exe",
    "origin.exe",
    "upc.exe",
    "ubisoftconnect.exe",
    "ubisoftgamelauncher.exe",
    "ubisoftgamelauncher64.exe",
    "galaxyclient.exe",
    "galaxyclient helper.exe",
    "battle.net.exe",
    "riotclientservices.exe",
    "riotclientux.exe",
    "rockstarlauncher.exe",
    "rockstarservice.exe",
    "socialclubhelper.exe",
    "bethesdanetlauncher.exe",
    "paradox launcher.exe",
    "amazon games.exe",
    "amazon games ui.exe",
    "itch.exe",
];

impl Shell {
    /// Au lancement d'un jeu : processus déjà présents (référence pour savoir ce qui a été démarré pour lui).
    pub fn launch_snapshot(&self, tile: usize) {
        let pids: HashSet<u32> = wm::proctree::snapshot().into_iter().map(|p| p.pid).collect();
        self.launch_pids.borrow_mut().insert(tile, pids);
    }

    /// Le jeu est fini : ferme les lanceurs apparus depuis son lancement (Steam proprement, les autres d'office).
    pub fn close_leftovers(&self, tile: usize) {
        let Some(before) = self.launch_pids.borrow_mut().remove(&tile) else { return };
        // Un autre jeu encore en cours peut avoir besoin du même client.
        if !self.running.borrow().is_empty() || self.ext_game.borrow().is_some() || self.bigpic_active() {
            return;
        }
        std::thread::spawn(move || {
            let new: Vec<wm::proctree::Proc> = wm::proctree::snapshot().into_iter().filter(|p| !before.contains(&p.pid) && LAUNCHERS.contains(&p.exe.as_str())).collect();
            let steam = new.iter().any(|p| p.exe == "steam.exe");
            if steam {
                stores::steam_client_shutdown();
            }
            for p in new.iter().filter(|p| !(steam && p.exe.starts_with("steam"))) {
                let _ = std::process::Command::new("taskkill").args(["/F", "/T", "/PID", &p.pid.to_string()]).creation_flags(0x0800_0000).output();
            }
        });
    }
}
