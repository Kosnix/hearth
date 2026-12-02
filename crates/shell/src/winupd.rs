//! Mises à jour de Windows dans l'écran Téléchargements, à côté de celles des jeux : recherche (sans
//! droits), installation par l'assistant administrateur, redémarrage proposé mais jamais imposé.

use std::time::Duration;

use crate::i18n::tr;
use crate::menus::Act;
use crate::scmd::RowAct;
use crate::{with_shell, DlRow, Shell};

#[derive(Default)]
pub struct Wu {
    /// Titres des mises à jour en attente (dernière recherche).
    pub pending: Vec<String>,
    /// Installation en cours : « k/n|titre » lu dans `progress.txt` (vide tant que la recherche tourne).
    pub installing: Option<String>,
    pub error: Option<String>,
    pub reboot: bool,
    searching: bool,
}

impl Shell {
    /// Recherche (en tâche de fond, sans droits administrateur).
    pub fn wu_check(&self, manual: bool) {
        self.wu_search(manual, manual);
    }

    /// `manual` : hors de la chaîne automatique des 6 h ; `tell` : messages de recherche et de résultat.
    fn wu_search(&self, manual: bool, tell: bool) {
        {
            let mut w = self.wu.borrow_mut();
            if w.searching || w.installing.is_some() {
                drop(w);
                if tell {
                    self.push_notif("Windows Update", &tr(if self.wu_busy() { "Installation des mises à jour…" } else { "Recherche des mises à jour…" }));
                } else if !manual {
                    // Recherche automatique tombée pendant une autre : la chaîne des 6 h ne doit pas s'arrêter.
                    slint::Timer::single_shot(Duration::from_secs(600), || with_shell(|s| s.wu_check(false)));
                }
                return;
            }
            w.searching = true;
        }
        if tell {
            self.push_notif("Windows Update", &tr("Recherche des mises à jour…"));
        }
        std::thread::spawn(move || {
            let r = system::updates::list();
            let reboot = system::updates::reboot_required();
            let _ = slint::invoke_from_event_loop(move || {
                with_shell(|s| {
                    let (fresh, found) = {
                        let mut w = s.wu.borrow_mut();
                        w.searching = false;
                        w.reboot = reboot;
                        match r {
                            Ok(list) => {
                                let fresh = list.iter().any(|t| !w.pending.contains(t));
                                w.pending = list;
                                w.error = None;
                                (fresh.then_some(w.pending.len()), Some(w.pending.len()))
                            }
                            Err(_) => (None, None),
                        }
                    };
                    if let Some(n) = fresh.filter(|_| !manual) {
                        s.push_notif("Windows Update", &format!("{n} {}", tr("mise(s) à jour disponible(s)")));
                    }
                    // Recherche demandée : toujours une réponse (à jour, trouvées, ou impossible).
                    if tell {
                        let msg = match found {
                            Some(0) if reboot => tr("Redémarrage nécessaire pour terminer"),
                            Some(0) => tr("Windows est à jour"),
                            Some(n) => format!("{n} {}", tr("mise(s) à jour disponible(s)")),
                            None => tr("Recherche impossible (réseau ?)"),
                        };
                        s.push_notif("Windows Update", &msg);
                    }
                    if !manual {
                        slint::Timer::single_shot(Duration::from_secs(6 * 3600), || with_shell(|s| s.wu_check(false)));
                    }
                    s.dl_refresh();
                })
            });
        });
    }

    pub fn wu_install(&self) {
        {
            let mut w = self.wu.borrow_mut();
            if w.installing.is_some() {
                return;
            }
            w.installing = Some(String::new());
            w.error = None;
        }
        self.dl_refresh();
        self.push_notif("Windows Update", &tr("Installation des mises à jour…"));
        let progress = system::admin::dir().join("progress.txt");
        let _ = std::fs::remove_file(&progress);
        std::thread::spawn(move || {
            let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let d2 = done.clone();
            // Progression relue toutes les 2 s pendant que l'assistant travaille.
            std::thread::spawn(move || {
                while !d2.load(std::sync::atomic::Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_secs(2));
                    let p = std::fs::read_to_string(&progress).unwrap_or_default().trim_start_matches('\u{feff}').trim().to_string();
                    let _ = slint::invoke_from_event_loop(move || {
                        with_shell(|s| {
                            let changed = {
                                let mut w = s.wu.borrow_mut();
                                let c = w.installing.as_ref().is_some_and(|x| *x != p);
                                if c {
                                    w.installing = Some(p);
                                }
                                c
                            };
                            if changed {
                                s.dl_refresh();
                            }
                        })
                    });
                }
            });
            let r = if system::admin::enabled() { system::admin::request_for("wu-install", 175 * 60) } else { Err(tr("autorisation administrateur nécessaire (Réglages > Comptes)")) };
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            let reboot = system::updates::reboot_required();
            let _ = slint::invoke_from_event_loop(move || {
                with_shell(|s| {
                    {
                        let mut w = s.wu.borrow_mut();
                        w.installing = None;
                        w.reboot = reboot;
                        w.error = r.as_ref().err().cloned();
                    }
                    match &r {
                        Ok(()) if reboot => s.push_notif("Windows Update", &tr("Mises à jour installées : redémarrage nécessaire")),
                        Ok(()) => s.push_notif("Windows Update", &tr("Mises à jour installées")),
                        Err(e) => s.push_notif("Windows Update", &format!("{} : {e}", tr("échec"))),
                    }
                    s.wu_search(true, false);
                })
            });
        });
    }

    pub fn wu_busy(&self) -> bool {
        self.wu.borrow().installing.is_some()
    }

    /// Lignes « Windows » de l'écran Téléchargements, et leur part du badge.
    pub fn wu_rows(&self) -> (Vec<(DlRow, RowAct)>, usize) {
        let w = self.wu.borrow();
        let row = |status: String, pct: i32, kind: i32| DlRow { name: "Windows".into(), status: status.into(), pct, kind, cancel: false };
        if let Some(p) = &w.installing {
            let (pct, status) = match p.split_once('|') {
                Some((k, title)) => {
                    let (a, b) = k.split_once('/').unwrap_or(("0", "1"));
                    let (a, b) = (a.parse::<i32>().unwrap_or(0), b.parse::<i32>().unwrap_or(1).max(1));
                    ((a - 1).max(0) * 100 / b, format!("{} {a}/{b} : {title}", tr("Installation")))
                }
                None => (-1, tr("Préparation…")),
            };
            return (vec![(row(status, pct, 0), RowAct::Windows)], 1);
        }
        if !w.pending.is_empty() {
            let status = format!("{} {}", w.pending.len(), tr("mise(s) à jour disponible(s)"));
            return (vec![(row(status, -1, 1), RowAct::Windows)], 1);
        }
        if w.reboot {
            return (vec![(row(tr("Redémarrage nécessaire pour terminer"), -1, 2), RowAct::WinReboot)], 0);
        }
        if let Some(e) = &w.error {
            return (vec![(row(format!("{} : {e}", tr("échec")), -1, 4), RowAct::Windows)], 0);
        }
        (vec![], 0)
    }

    pub fn wu_pick(&self, reboot: bool) {
        if reboot {
            self.menu_show(tr("Redémarrer pour terminer les mises à jour de Windows ?"), vec![(tr("Redémarrer"), Act::Power(1)), (tr("Plus tard"), Act::Cancel)]);
        } else if !self.wu_busy() {
            let n = self.wu.borrow().pending.len();
            if n == 0 {
                self.wu_check(true);
            } else {
                self.wu_install();
            }
        }
    }
}
