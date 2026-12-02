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
        self.launch_seen.borrow_mut().remove(&tile);
    }

    /// Le jeu est là (sa fenêtre est repérée) : ce qui tourne à cet instant a pu être démarré pour lui ;
    /// un lanceur ouvert plus tard pendant la partie l'a été par l'utilisateur, et ne sera pas fermé.
    pub fn launch_found(&self, tile: usize) {
        let pids: HashSet<u32> = wm::proctree::snapshot().into_iter().map(|p| p.pid).collect();
        self.launch_seen.borrow_mut().insert(tile, pids);
    }

    /// Le jeu est fini. Tant qu'un autre jeu (ou Big Picture) tourne, rien n'est fermé : il peut avoir
    /// besoin du même client ; la fermeture est faite à la fin du dernier, pour tous les jeux finis entre-temps.
    pub fn close_leftovers(&self, tile: usize) {
        let Some(before) = self.launch_pids.borrow_mut().remove(&tile) else { return };
        let seen = self.launch_seen.borrow_mut().remove(&tile);
        self.ended_pids.borrow_mut().push((before, seen));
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
        let before: HashSet<u32> = sets.iter().skip(1).fold(sets[0].0.clone(), |acc, (s, _)| acc.intersection(s).copied().collect());
        // Présents quand l'un de ces jeux a été repéré (aucune restriction si un lancement n'a jamais abouti).
        let seen: Option<HashSet<u32>> = sets.iter().try_fold(HashSet::new(), |mut acc, (_, s)| {
            acc.extend(s.as_ref()?);
            Some(acc)
        });
        std::thread::spawn(move || {
            let keep_steam = keep_steam || !stores::steamclient::downloads().is_empty();
            let new: Vec<wm::proctree::Proc> =
                wm::proctree::snapshot().into_iter().filter(|p| !before.contains(&p.pid) && seen.as_ref().is_none_or(|s| s.contains(&p.pid)) && is_launcher(&p.exe) && !(keep_steam && p.exe.starts_with("steam"))).collect();
            let steam = new.iter().any(|p| p.exe == "steam.exe");
            if steam {
                stores::steam_client_shutdown();
            }
            // Fermeture normale d'abord (le lanceur finit sa synchronisation dans le cloud), forcée
            // seulement s'il est encore là 10 s plus tard.
            let others: Vec<&wm::proctree::Proc> = new.iter().filter(|p| !(steam && p.exe.starts_with("steam"))).collect();
            let kill = |p: &wm::proctree::Proc, force: bool| {
                let pid = p.pid.to_string();
                let args: Vec<&str> = if force { vec!["/F", "/T", "/PID", &pid] } else { vec!["/T", "/PID", &pid] };
                let _ = std::process::Command::new("taskkill").args(args).creation_flags(0x0800_0000).output();
            };
            for p in &others {
                kill(p, false);
            }
            if !others.is_empty() {
                std::thread::sleep(std::time::Duration::from_secs(10));
                let alive: HashSet<u32> = wm::proctree::snapshot().into_iter().map(|p| p.pid).collect();
                for p in others.iter().filter(|p| alive.contains(&p.pid)) {
                    kill(p, true);
                }
            }
        });
    }
}
