//! Mises à jour de Hearth : dernière version publiée sur GitHub (releases), installée en silence après confirmation.

use std::os::windows::process::CommandExt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use slint::Model;

use crate::i18n::tr;
use crate::menus::Act;
use crate::{with_shell, Notif, Shell};

const API: &str = "https://api.github.com/repos/Kosnix/hearth/releases/latest";
const LIST: &str = "https://api.github.com/repos/Kosnix/hearth/releases?per_page=15";
const ASSET: &str = "Hearth-Setup.exe";
const ASSET_PREFIX: &str = "https://github.com/Kosnix/hearth/";

fn parts(v: &str) -> Vec<u32> {
    v.trim_start_matches('v').split('.').map(|p| p.chars().take_while(char::is_ascii_digit).collect::<String>().parse().unwrap_or(0)).collect()
}

/// `latest` est-elle strictement plus récente que `current` ?
pub fn newer(latest: &str, current: &str) -> bool {
    let (a, b) = (parts(latest), parts(current));
    (0..a.len().max(b.len())).map(|i| (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0))).find(|(x, y)| x != y).is_some_and(|(x, y)| x > y)
}

impl Shell {
    /// Première recherche 60 s après le démarrage, puis toutes les 6 h.
    pub fn schedule_hearth_updates() {
        slint::Timer::single_shot(Duration::from_secs(60), || {
            with_shell(|s| s.check_hearth_update(false));
        });
    }

    pub fn check_hearth_update(&self, manual: bool) {
        if manual {
            self.push_notif("Hearth", &tr("Recherche des mises à jour…"));
        }
        let test = crate::i18n::pref("update_channel").as_deref() == Some("test");
        std::thread::spawn(move || {
            // Canal test : la version la plus récente, préversions comprises (`/releases/latest` les ignore).
            let resp = if test {
                stores::fetch_json(LIST).and_then(|j| {
                    j.as_array()?
                        .iter()
                        .filter(|r| !r["draft"].as_bool().unwrap_or(false))
                        .max_by(|a, b| {
                            let (x, y) = (a["tag_name"].as_str().unwrap_or(""), b["tag_name"].as_str().unwrap_or(""));
                            if newer(x, y) { std::cmp::Ordering::Greater } else if newer(y, x) { std::cmp::Ordering::Less } else { std::cmp::Ordering::Equal }
                        })
                        .cloned()
                })
            } else {
                stores::fetch_json(API)
            };
            let reached = resp.is_some();
            let found = resp.and_then(|j| {
                let tag = j["tag_name"].as_str()?.to_string();
                let asset = j["assets"].as_array()?.iter().find(|a| a["name"] == ASSET)?;
                let url = asset["browser_download_url"].as_str()?.to_string();
                // Empreinte publiée par GitHub (« sha256:… ») : jointe à l'adresse, vérifiée après téléchargement.
                let url = match asset["digest"].as_str().and_then(|d| d.strip_prefix("sha256:")) {
                    Some(d) => format!("{url}#sha256={d}"),
                    None => url,
                };
                (url.starts_with(ASSET_PREFIX) && newer(&tag, env!("HEARTH_VERSION"))).then_some((tag.trim_start_matches('v').to_string(), url))
            });
            let _ = slint::invoke_from_event_loop(move || {
                with_shell(|s| {
                    s.hearth_checked.set(Some(reached));
                    // « À jour » seulement si GitHub a vraiment répondu (pas en cas d'échec réseau).
                    if manual && !reached {
                        s.push_notif("Hearth", &tr("Impossible de vérifier les mises à jour (réseau ?)"));
                    } else if manual && found.is_none() {
                        s.push_notif("Hearth", &tr("Hearth est à jour"));
                    }
                    if s.ui.get_zone() == 3 && s.ui.get_cat() == 6 {
                        s.open_cat_keep(6);
                    }
                    if let Some(f) = found {
                        let fresh = s.hearth_update.borrow().as_ref().is_none_or(|o| o.0 != f.0);                        if fresh {
                            s.hearth_prompted.set(false);
                        }
                        *s.hearth_update.borrow_mut() = Some(f.clone());
                        s.ui.set_hearth_upd(true);
                        if manual {
                            s.hearth_prompted.set(false);
                        }
                        // Notification épinglée (ne se supprime pas, déclenche l'installation) : reste
                        // affichée tant que la mise à jour n'est pas faite, pas juste le temps d'un toast.
                        if fresh || !s.notifs.iter().any(|n| n.pinned) {
                            s.push_hearth_update_notif(&f.0);
                        }
                    }
                });
                // Une seule chaîne de vérifications : une recherche manuelle n'en relance pas une autre.
                if !manual {
                    Shell::schedule_next_hearth_check();
                }
            });
        });
    }

    fn schedule_next_hearth_check() {
        slint::Timer::single_shot(Duration::from_secs(6 * 3600), || with_shell(|s| s.check_hearth_update(false)));
    }

    /// Appelé chaque seconde : propose la mise à jour quand la console est libre (pas en jeu, pas dans un menu).
    pub fn maybe_prompt_hearth_update(&self) {
        if self.hearth_prompted.get() || !matches!(self.ui.get_zone(), 0 | 1) || !self.running.borrow().is_empty() || self.oobe_active() || self.downloads_busy() {
            return;
        }
        let Some((ver, _)) = self.hearth_update.borrow().clone() else { return };
        if !wm::find_window(crate::MAIN_TITLE).is_some_and(|h| h == wm::foreground()) {
            return;
        }
        self.hearth_prompted.set(true);
        self.menu_show(
            format!("{} {ver}", tr("Mise à jour de Hearth disponible :")),
            vec![(tr("Installer la mise à jour (silencieux)"), Act::SelfUpdate), (tr("Plus tard"), Act::Cancel)],
        );
        // Fenêtre qui s'ouvre toute seule : un A destiné à autre chose ne doit pas installer (et redémarrer).
        self.ui.set_msel(1);
    }

    /// Après confirmation (menu ou notification épinglée) : télécharge l'installateur — progression
    /// visible dans Téléchargements, comme un jeu — puis le lance en mode silencieux (il ferme Hearth,
    /// installe, puis relance Hearth ; le PC n'est pas redémarré).
    pub fn hearth_update_install(&self) {
        if self.hearth_dl.borrow().is_some() {
            return; // déjà en cours
        }
        let Some((_, url)) = self.hearth_update.borrow().clone() else { return };
        // L'installateur ferme Hearth d'office : SteamCMD et les mises à jour de Windows seraient coupés en route.
        if self.downloads_busy() {
            self.push_notif("Hearth", &tr("Mise à jour possible à la fin des téléchargements en cours"));
            return;
        }
        let (url, digest) = match url.split_once("#sha256=") {
            Some((u, d)) => (u.to_string(), Some(d.to_lowercase())),
            None => (url, None),
        };
        let counters = Arc::new((AtomicU64::new(0), AtomicU64::new(0)));
        *self.hearth_dl.borrow_mut() = Some(counters.clone());
        self.dl_refresh();
        self.hearth_dl_timer.start(slint::TimerMode::Repeated, Duration::from_millis(200), || with_shell(|s| s.dl_refresh()));
        std::thread::spawn(move || {
            // Dossier de Hearth (pas le dossier temporaire partagé), empreinte revérifiée sur le fichier
            // écrit juste avant de le lancer.
            let _ = std::fs::create_dir_all(stores::base_dir().join("update"));
            let path = stores::base_dir().join("update").join("Hearth-Setup.exe");
            let c2 = counters.clone();
            let bytes = stores::download_with_progress(&url, move |done, total| {
                c2.0.store(done, Ordering::Relaxed);
                c2.1.store(total.unwrap_or(0), Ordering::Relaxed);
            });
            // Fichier altéré ou incomplet : refusé si son empreinte ne correspond pas à celle publiée.
            let intact = |b: &[u8]| digest.as_ref().is_none_or(|d| stores::sha256_hex(b).as_ref() == Some(d));
            let ok = bytes.is_some_and(|b| b.len() > 1_000_000 && b.starts_with(b"MZ") && intact(&b) && std::fs::write(&path, b).is_ok());
            let ok = ok && std::fs::read(&path).is_ok_and(|b| intact(&b));
            let started = ok && std::process::Command::new(&path).arg("/S").creation_flags(0x0000_0008 | 0x0800_0000).spawn().is_ok();
            let _ = slint::invoke_from_event_loop(move || {
                with_shell(|s| {
                    s.hearth_dl_timer.stop();
                    *s.hearth_dl.borrow_mut() = None;
                    if started {
                        s.push_notif("Hearth", &tr("Installation en cours… (Hearth va redémarrer)"));
                        // La notification épinglée a fait son office : l'installateur silencieux prend le relais.
                        s.notifs.set_vec(s.notifs.iter().filter(|n| !n.pinned).collect::<Vec<Notif>>());
                        s.update_unread();
                    } else {
                        s.push_notif("Hearth", &tr("Échec de la mise à jour"));
                    }
                    s.dl_refresh();
                })
            });
        });
    }

    /// Téléchargement de jeu (SteamCMD) ou installation de mises à jour Windows en cours.
    pub fn downloads_busy(&self) -> bool {
        self.wu_busy() || self.dl.borrow().iter().any(|d| matches!(d.state, crate::scmd::DlState::Active | crate::scmd::DlState::Queued))
    }

    /// Échec de la dernière mise à jour silencieuse (journal laissé par l'installateur) : signalé une fois.
    pub fn report_update_failure() {
        let log = stores::base_dir().join("update-failed.log");
        let Ok(why) = std::fs::read_to_string(&log) else { return };
        let _ = std::fs::rename(&log, stores::base_dir().join("update-failed.seen.log"));
        slint::Timer::single_shot(Duration::from_secs(5), move || {
            with_shell(|s| s.push_notif("Hearth", &format!("{} ({})", tr("La dernière mise à jour a échoué"), why.trim())))
        });
    }

    /// Progression 0..100 du téléchargement en cours de la mise à jour de Hearth, s'il y en a un.
    pub fn hearth_dl_pct(&self) -> Option<f32> {
        let g = self.hearth_dl.borrow();
        let c = g.as_ref()?;
        let total = c.1.load(Ordering::Relaxed);
        (total > 0).then(|| (c.0.load(Ordering::Relaxed) as f32 / total as f32 * 100.0).min(100.0))
    }

    /// Notification épinglée (ne se supprime pas tant que la mise à jour n'est pas faite) : son geste
    /// de suppression déclenche l'installation à la place (voir `notif_action`).
    fn push_hearth_update_notif(&self, ver: &str) {
        let keep: Vec<Notif> = self.notifs.iter().filter(|n| !n.pinned).collect();
        self.notifs.set_vec(keep);
        self.push_notif_ex("Hearth", &format!("{} {ver}", tr("Mise à jour disponible :")), true);
    }
}
