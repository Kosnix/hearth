//! Programmes ouverts (guide, Réglages > À propos) : jeux en cours, lanceurs et applications de la
//! session, avec leur mémoire ; afficher, fermer ou forcer la fermeture à la manette.

use std::time::Duration;

use crate::i18n::tr;
use crate::leftovers::LAUNCHERS;
use crate::menus::Act;
use crate::{with_shell, Shell};

fn title() -> String {
    tr("Programmes ouverts")
}

fn mem(b: u64) -> String {
    if b >= 1 << 30 {
        format!("{:.1} Go", b as f64 / (1u64 << 30) as f64).replace('.', ",")
    } else {
        format!("{} Mo", (b >> 20).max(1))
    }
}

/// Noms lisibles des lanceurs dont l'exécutable ne déclare pas de description propre.
fn pretty(a: &wm::apps::App) -> String {
    match a.exe.as_str() {
        "epicgameslauncher.exe" => "Epic Games Launcher".into(),
        "upc.exe" | "ubisoftconnect.exe" => "Ubisoft Connect".into(),
        "eadesktop.exe" => "EA app".into(),
        "battle.net.exe" => "Battle.net".into(),
        "riotclientservices.exe" | "riotclientux.exe" => "Riot Client".into(),
        _ => a.name.clone(),
    }
}

fn find(pid: u32) -> Option<wm::apps::App> {
    wm::apps::apps(LAUNCHERS).into_iter().find(|a| a.pid == pid)
}

impl Shell {
    /// Jeux en cours : pid de leur fenêtre principale → identifiant du jeu.
    fn game_pids(&self) -> Vec<(u32, String)> {
        let games = self.games.borrow();
        let id = |tile: usize| games.get(tile).map(|g| g.id.clone());
        let mut v: Vec<(u32, String)> = self.running.borrow().iter().filter_map(|r| Some((wm::window_pid(r.session.main_window()?), id(r.tile)?))).collect();
        if let Some(e) = self.ext_game.borrow().as_ref() {
            if let Some(g) = id(e.tile) {
                v.push((wm::window_pid(e.hwnd), g));
            }
        }
        v
    }

    /// Ouvre (ou rafraîchit, sélection gardée) la liste ; recensement hors du thread UI.
    pub fn open_apps(&self) {
        self.apps_sel.set(0);
        self.refresh_apps();
    }

    /// Liste rafraîchie (retour d.un sous-menu, après une action, toutes les 2 s).
    pub fn refresh_apps(&self) {
        std::thread::spawn(|| {
            let list = wm::apps::apps(LAUNCHERS);
            let ds4 = stores::ds4w::running();
            let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.show_apps(list, ds4)));
        });
    }

    fn show_apps(&self, list: Vec<wm::apps::App>, ds4: bool) {
        let refresh = self.ui.get_zone() == 9 && self.ui.get_menu_title() == title();
        let sel = if refresh { self.ui.get_msel() } else { self.apps_sel.get() };
        let games = self.game_pids();
        let game_of = |a: &wm::apps::App| games.iter().find(|(p, _)| a.pids.contains(p)).map(|(_, id)| id.clone());
        let mut items: Vec<(String, Act)> = vec![];
        for a in list.iter().filter(|a| game_of(a).is_some()) {
            items.push((format!("{}   ·   {} · {}", self.game_name(&game_of(a).unwrap_or_default()).unwrap_or_else(|| pretty(a)), tr("Jeu en cours"), mem(a.mem)), Act::AppMenu(a.pid, game_of(a))));
        }
        for a in list.iter().filter(|a| a.launcher && game_of(a).is_none()) {
            items.push((format!("{}   ·   {} · {}", pretty(a), tr("Lanceur"), mem(a.mem)), Act::AppMenu(a.pid, None)));
        }
        for a in list.iter().filter(|a| !a.launcher && game_of(a).is_none()) {
            items.push((format!("{}   ·   {}", pretty(a), mem(a.mem)), Act::AppMenu(a.pid, None)));
        }
        if ds4 {
            items.push((format!("DS4Windows   ·   {}", tr("Service Hearth (manettes)")), Act::AppService));
        }
        if list.iter().any(|a| a.launcher && game_of(a).is_none()) {
            items.push((tr("Fermer tous les lanceurs"), Act::AppsCloseLaunchers));
        }
        items.push((tr("Fermer"), Act::Cancel));
        let n = items.len() as i32;
        self.menu_show(title(), items);
        self.ui.set_msel(sel.clamp(0, n - 1));
        // Mise à jour toutes les 2 s tant que la liste reste affichée.
        self.apps_timer.start(slint::TimerMode::SingleShot, Duration::from_secs(2), || {
            with_shell(|s| {
                if s.ui.get_zone() == 9 && s.ui.get_menu_title() == title() {
                    s.refresh_apps();
                }
            })
        });
    }

    fn game_name(&self, id: &str) -> Option<String> {
        self.games.borrow().iter().find(|g| g.id == id).map(|g| g.name.clone())
    }

    /// Actions possibles sur un programme de la liste.
    pub fn app_menu(&self, pid: u32, game: Option<String>) {
        if let Some(id) = game {
            // Jeu : mêmes actions que son menu sur l'accueil (fermeture polie, puis forcée).
            let Some(g) = self.gid_of(&id) else { return self.refresh_apps() };
            let forced = self.game_closing(g) == Some(true);
            let name = self.game_name(&id).unwrap_or_default();
            self.menu_show(
                name,
                vec![
                    (tr("Reprendre"), Act::Launch(id.clone())),
                    (tr(if forced { "Forcer la fermeture" } else { "Fermer le jeu" }), Act::CloseGame(id)),
                    (tr("Retour"), Act::AppsBack),
                ],
            );
            return;
        }
        let Some(a) = find(pid) else { return self.refresh_apps() };
        let mut v: Vec<(String, Act)> = vec![];
        if a.window().is_some() {
            v.push((tr("Afficher"), Act::AppShow(pid)));
        }
        if !a.windows.is_empty() || a.exe == "steam.exe" {
            v.push((tr("Fermer"), Act::AppClose(pid)));
        }
        v.push((tr("Forcer la fermeture"), Act::AppKill(pid, false)));
        v.push((tr("Retour"), Act::AppsBack));
        self.menu_show(format!("{}   ·   {}", pretty(&a), mem(a.mem)), v);
    }

    pub fn app_show(&self, pid: u32) {
        match find(pid).and_then(|a| a.window()) {
            Some(h) => {
                self.ui.set_zone(self.ui.get_menu_return());
                wm::focus(h);
            }
            None => self.refresh_apps(),
        }
    }

    pub fn app_close(&self, pid: u32) {
        let Some(a) = find(pid) else { return self.refresh_apps() };
        if a.exe == "steam.exe" {
            // Steam se ferme par sa propre commande (téléchargements arrêtés proprement).
            std::thread::spawn(stores::steam_client_shutdown);
        } else {
            wm::apps::close(&a);
            // Un lanceur se réduit souvent dans la zone de notification au lieu de quitter : fermeture
            // forcée 10 s plus tard s'il est toujours là (pas pour une application, qui peut demander
            // d'enregistrer).
            if a.launcher {
                slint::Timer::single_shot(Duration::from_secs(10), move || {
                    std::thread::spawn(move || {
                        if let Some(a) = find(pid) {
                            wm::apps::kill(&a);
                        }
                    });
                });
            }
        }
        self.push_notif(&tr("Fermer"), &pretty(&a));
        self.refresh_apps();
    }

    pub fn app_kill(&self, pid: u32, confirmed: bool) {
        let Some(a) = find(pid) else { return self.refresh_apps() };
        // Lanceur qui télécharge : les fichiers en cours d'écriture risquent d'être abîmés.
        let busy = a.launcher && (self.downloads_busy() || !self.steam_live.borrow().is_empty() || stores::steamclient::busy());
        if busy && !confirmed {
            self.menu_show(
                format!("{} : {}", pretty(&a), tr("téléchargement en cours")),
                vec![(tr("Forcer la fermeture quand même"), Act::AppKill(pid, true)), (tr("Retour"), Act::AppsBack)],
            );
            self.ui.set_msel(1);
            return;
        }
        wm::apps::kill(&a);
        self.push_notif(&tr("Forcer la fermeture"), &pretty(&a));
        self.refresh_apps();
    }

    /// Fermeture polie de tous les lanceurs, forcée 10 s plus tard pour ceux encore là. Pas pendant une
    /// partie : le jeu peut avoir besoin du sien.
    pub fn apps_close_launchers(&self) {
        if !self.game_pids().is_empty() {
            self.push_notif(&tr("Fermer tous les lanceurs"), &tr("Impossible pendant une partie"));
            return self.refresh_apps();
        }
        let launchers: Vec<wm::apps::App> = wm::apps::apps(LAUNCHERS).into_iter().filter(|a| a.launcher).collect();
        for a in &launchers {
            if a.exe == "steam.exe" {
                std::thread::spawn(stores::steam_client_shutdown);
            } else if !wm::apps::close(a) {
                wm::apps::kill(a);
            }
        }
        let pids: Vec<u32> = launchers.iter().map(|a| a.pid).collect();
        slint::Timer::single_shot(Duration::from_secs(10), move || {
            std::thread::spawn(move || {
                for a in wm::apps::apps(LAUNCHERS).into_iter().filter(|a| pids.contains(&a.pid)) {
                    wm::apps::kill(&a);
                }
            });
        });
        self.push_notif(&tr("Fermer tous les lanceurs"), &launchers.iter().map(pretty).collect::<Vec<_>>().join(", "));
        self.refresh_apps();
    }
}
