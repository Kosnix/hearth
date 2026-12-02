//! Fin d'un jeu (quitté, terminé ou lancement annulé) : les clients de boutique et lanceurs démarrés
//! pour le lancer sont fermés aussi. Ce qui tournait déjà avant le lancement n'est pas touché.

use std::collections::HashSet;
use std::os::windows::process::CommandExt;

use crate::Shell;

/// Clients de boutique et lanceurs (noms d'exécutables en minuscules).
pub const LAUNCHERS: &[&str] = &[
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

pub fn is_launcher(exe: &str) -> bool {
    LAUNCHERS.contains(&exe)
}

impl Shell {
    /// Au lancement d'un jeu : processus déjà présents (référence pour savoir ce qui a été démarré pour lui).
    pub fn launch_snapshot(&self, tile: usize) {
        let pids: HashSet<u32> = wm::proctree::snapshot().into_iter().map(|p| p.pid).collect();
        self.launch_pids.borrow_mut().insert(tile, pids);
    }

    /// Le jeu est fini. Tant qu'un autre jeu (ou Big Picture) tourne, rien n'est fermé : il peut avoir
    /// besoin du même client ; la fermeture est faite à la fin du dernier, pour tous les jeux finis entre-temps.
    pub fn close_leftovers(&self, tile: usize) {
        let Some(before) = self.launch_pids.borrow_mut().remove(&tile) else { return };
        self.ended_pids.borrow_mut().push(before);
        if !self.running.borrow().is_empty() || self.ext_game.borrow().is_some() || self.ext_pending.get().is_some() || self.bigpic_active() {
            return;
        }
        // Présents avant chacun de ces lancements : ce qui tournait déjà avant le premier.
        let sets = std::mem::take(&mut *self.ended_pids.borrow_mut());
        // Réglages > À propos > Fermer les lanceurs après un jeu : tous (défaut), tous sauf Steam, jamais.
        let mode = crate::i18n::pref("close_launchers").unwrap_or_default();
        if mode == "none" {
            return;
        }
        // Steam n'est jamais fermé pendant qu'il installe un jeu pour Hearth (il a pu être relancé par
        // l'installation pendant la partie, et paraître alors « démarré pour le jeu ») ni pendant ses
        // propres téléchargements.
        let steam_dl = stores::steamclient::busy() || self.dl.borrow().iter().any(|d| !d.appid.starts_with("epic:") && matches!(d.state, crate::scmd::DlState::Active | crate::scmd::DlState::Queued));
        let keep_steam = mode == "nosteam" || steam_dl;
        let before: HashSet<u32> = sets.iter().skip(1).fold(sets[0].clone(), |acc, s| acc.intersection(s).copied().collect());
        std::thread::spawn(move || {
            let keep_steam = keep_steam || !stores::steamclient::downloads().is_empty();
            let new: Vec<wm::proctree::Proc> =
                wm::proctree::snapshot().into_iter().filter(|p| !before.contains(&p.pid) && is_launcher(&p.exe) && !(keep_steam && p.exe.starts_with("steam"))).collect();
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
