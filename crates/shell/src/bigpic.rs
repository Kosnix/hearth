//! Steam Big Picture ouvert depuis Hearth, pour gérer un jeu dont le lancement est capricieux (ou toute
//! la bibliothèque Steam). Tant que la session dure, Hearth ne reprend pas le premier plan ; le bouton
//! guide ouvre son menu (« Fermer Big Picture ») ; quitter Big Picture par Steam ramène à la console.

use std::time::{Duration, Instant};

use crate::{tr, Shell};

/// Délai laissé à Steam pour démarrer et ouvrir Big Picture (ou afficher sa connexion).
const START_GRACE: Duration = Duration::from_secs(60);
/// Big Picture absent depuis ce délai : la session est finie.
const GONE: Duration = Duration::from_secs(3);

pub fn steam_installed() -> bool {
    stores::all().iter().any(|s| s.name() == "Steam" && s.detected())
}

/// Fenêtre Big Picture de Steam : titre « … Big Picture … », ou, si Steam le change ou le traduit,
/// fenêtre de Steam en plein écran qui n'est pas sa fenêtre principale (« Steam »).
fn window() -> Option<wm::HWND> {
    wm::main_windows().into_iter().find(|&h| {
        if !matches!(wm::exe_name(h).as_str(), "steamwebhelper.exe" | "steam.exe") {
            return false;
        }
        let title = wm::window_title(h).to_lowercase();
        title.contains("big picture") || (!title.is_empty() && title != "steam" && wm::covers_monitor(h))
    })
}

/// La fenêtre `h` appartient-elle à Steam ou à un processus lancé par lui (un jeu) ?
pub(crate) fn steam_owned(h: wm::HWND) -> bool {
    let snap = wm::proctree::snapshot();
    let mut pid = wm::window_pid(h);
    for _ in 0..16 {
        let Some(p) = snap.iter().find(|p| p.pid == pid) else { return false };
        if matches!(p.exe.as_str(), "steam.exe" | "steamwebhelper.exe") {
            return true;
        }
        if p.parent == 0 || p.parent == pid {
            return false;
        }
        pid = p.parent;
    }
    false
}

impl Shell {
    /// Ouvre Big Picture, sur la page du jeu `appid` si donnée.
    pub fn bigpic_open(&self, appid: Option<String>) {
        self.bigpic.set(Some(Instant::now()));
        self.bigpic_lost.set(None);
        system::open_uri("steam://open/bigpicture");
        std::thread::spawn(move || {
            for i in 0..40 {
                std::thread::sleep(Duration::from_millis(500));
                if let Some(h) = window() {
                    wm::focus(h);
                    // Page du jeu une fois Big Picture affiché (ignorée par Steam s'il n'est pas encore prêt).
                    if let Some(id) = &appid {
                        std::thread::sleep(Duration::from_millis(1500));
                        system::open_uri(&format!("steam://nav/games/details/{id}"));
                    }
                    return;
                }
                // Toujours rien après 5 s : Steam attend sans doute sa connexion, sa fenêtre est amenée devant.
                if i == 10 {
                    wm::focus_window_of(&["steamwebhelper.exe", "steam.exe"]);
                }
            }
        });
        self.push_notif("Steam Big Picture", &tr("Bouton guide : revenir à Hearth ou fermer Big Picture"));
    }

    pub fn bigpic_active(&self) -> bool {
        self.bigpic.get().is_some()
    }

    /// Big Picture (ou un jeu lancé par Steam) est devant : Hearth ne reprend pas la main.
    pub fn bigpic_holds_focus(&self, fg: wm::HWND) -> bool {
        self.bigpic_active() && steam_owned(fg)
    }

    /// Appelé chaque seconde : fin de session quand Big Picture a disparu (quitté par Steam) et
    /// qu'aucun jeu lancé par Steam n'est devant.
    pub fn bigpic_tick(&self) {
        let Some(t0) = self.bigpic.get() else { return };
        let fg = wm::foreground();
        let alive = window().is_some() || (steam_owned(fg) && !matches!(wm::exe_name(fg).as_str(), "steam.exe" | "steamwebhelper.exe")) || (t0.elapsed() < START_GRACE && steam_owned(fg));
        if alive || t0.elapsed() < Duration::from_secs(10) {
            self.bigpic_lost.set(None);
            return;
        }
        match self.bigpic_lost.get() {
            None => self.bigpic_lost.set(Some(Instant::now())),
            Some(t) if t.elapsed() >= GONE => self.bigpic_end(false),
            _ => {}
        }
    }

    /// Fin de session (fermeture demandée par le guide, ou Big Picture quitté) : retour à la console.
    pub fn bigpic_end(&self, close: bool) {
        self.bigpic.set(None);
        self.bigpic_lost.set(None);
        if close {
            system::open_uri("steam://close/bigpicture");
            // Le client Steam reste ouvert derrière : réduit, comme au lancement d'un jeu Steam.
            std::thread::spawn(|| {
                for _ in 0..12 {
                    std::thread::sleep(Duration::from_millis(500));
                    if window().is_none() {
                        wm::minimize_windows_of(&["steam.exe", "steamwebhelper.exe"]);
                        break;
                    }
                }
            });
        }
        self.home();
    }

    /// Bouton guide pendant la session : menu du guide adapté (Reprendre, Accueil, Fermer Big Picture).
    pub fn bigpic_guide_action(&self, item: i32) -> bool {
        match item {
            -1 | 0 => {
                self.hide_guide();
                match window() {
                    Some(h) => wm::focus(h),
                    None => {
                        wm::focus_window_of(&["steamwebhelper.exe", "steam.exe"]);
                    }
                }
            }
            1 => {
                self.hide_guide();
                self.home();
            }
            2 => {
                self.hide_guide();
                self.bigpic_end(true);
            }
            _ => return false,
        }
        true
    }
}
