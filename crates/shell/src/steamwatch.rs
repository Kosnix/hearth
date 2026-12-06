//! Client Steam vu de la console :
//! - pendant un lancement, une fenêtre de Steam qui attend une réponse (contrat de licence, choix du
//!   mode de lancement, conflit de sauvegarde…) est montrée devant la console, mode souris activé ;
//! - un jeu de la bibliothèque lancé directement depuis Steam est suivi comme s'il l'avait été par Hearth.

use std::time::{Duration, Instant};

use crate::{leftovers, scmd, tr, ExtGame, Shell};

impl Shell {
    /// Une fois par seconde (tick).
    pub fn steam_watch_tick(&self) {
        self.steam_prompt_tick();
        let n = self.steam_poll_n.get().wrapping_add(1);
        self.steam_poll_n.set(n);
        if n % 3 == 0 {
            self.adopt_steam_game();
        }
    }

    pub fn steam_prompt_shown(&self) -> bool {
        self.steam_prompt.get().is_some_and(|(_, shown)| shown)
    }

    fn steam_prompt_tick(&self) {
        let pending = self.ext_pending.get().and_then(|(t, _)| {
            let games = self.games.borrow();
            let g = games.get(t).filter(|g| g.store == "Steam" && g.uri.is_some())?;
            Some((g.name.clone(), scmd::appid_of(&g.id)?.to_string()))
        });
        let waiting = pending.as_ref().and_then(|(_, a)| stores::steam_launch_prompt(a, self.steam_log_from.get()));
        match (waiting, self.steam_prompt.get()) {
            // Attente brève (certaines étapes se résolvent seules aussitôt) : rien à montrer encore.
            (Some(_), None) => self.steam_prompt.set(Some((Instant::now(), false))),
            (Some(task), Some((since, false))) if since.elapsed() >= Duration::from_millis(1500) => {
                self.steam_prompt.set(Some((since, true)));
                // Plus de réduction de la fenêtre de Steam : le dialogue s'y affiche.
                self.steam_until.set(None);
                // L'écran de lancement reste sinon dessiné par-dessus la fenêtre de Steam.
                self.hide_splash();
                wm::focus_window_of(&["steamwebhelper.exe", "steam.exe"]);
                if !input::mouse_active() && input::pad_connected() {
                    input::set_mouse_active(true);
                    self.pad_sync();
                    self.steam_prompt_mouse.set(true);
                }
                let name = pending.map(|(n, _)| n).unwrap_or_default();
                self.push_notif(&name, &tr("Steam attend votre réponse : répondez avec la souris (A = clic)"));
                eprintln!("steam: attente de réponse ({task})");
            }
            (Some(_), _) => {}
            (None, Some((_, shown))) => {
                self.steam_prompt.set(None);
                if shown {
                    if self.steam_prompt_mouse.replace(false) {
                        input::set_mouse_active(false);
                        self.pad_sync();
                    }
                    // Réponse donnée : le jeu démarre, la console garde l'écran de lancement en attendant.
                    if self.ext_pending.get().is_some() {
                        wm::minimize_windows_of(&["steam.exe", "steamwebhelper.exe"]);
                        if let Some(m) = wm::find_window(crate::MAIN_TITLE) {
                            wm::focus(m);
                        }
                    }
                }
            }
            (None, None) => {}
        }
    }

    /// Jeu lancé depuis Steam (fenêtre de Steam, raccourci…) : Steam note son identifiant dans le registre.
    /// S'il est dans la bibliothèque, sa fenêtre (processus lancé par Steam) est suivie.
    fn adopt_steam_game(&self) {
        if !self.running.borrow().is_empty() || self.ext_game.borrow().is_some() || self.ext_pending.get().is_some() || self.bigpic_active() || self.splash_start.get().is_some() || self.steam_wait.get() {
            return;
        }
        let appid = stores::steam_running_appid();
        if appid == 0 {
            return;
        }
        let id = format!("steam-{appid}");
        let Some(tile) = self.games.borrow().iter().position(|g| g.id == id && !g.install) else { return };
        let mut skip = vec!["explorer.exe", "hearth-shell.exe", "hearth.exe", "cmd.exe"];
        skip.extend_from_slice(leftovers::LAUNCHERS);
        let Some(h) = wm::main_windows().into_iter().find(|&h| !skip.contains(&wm::exe_name(h).as_str()) && crate::bigpic::steam_owned(h)) else { return };
        eprintln!("steam: jeu lancé hors de Hearth suivi ({id})");
        let tree = wm::ProcTree::new(wm::window_pid(h));
        *self.ext_game.borrow_mut() = Some(ExtGame { tile, hwnd: h, started: Instant::now(), closing: false, tree, lost: None, credited: 0 });
        crate::playtime::touch(&crate::playtime_key(&self.games.borrow()[tile]));
        self.rebuild();
    }
}
