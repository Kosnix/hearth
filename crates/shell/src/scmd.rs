//! Steam sans le client : connexion et téléchargements par SteamCMD, file d'attente, mises à jour.

use std::sync::atomic::Ordering;
use std::time::Duration;

use slint::Model;
use stores::{steamclient, steamcmd};

use crate::i18n::{self, tr};
use crate::{with_shell, DlRow, Shell};

pub(crate) fn appid_of(game_id: &str) -> Option<&str> {
    game_id.strip_prefix("owned-steam-").or_else(|| game_id.strip_prefix("steam-"))
}

#[derive(Clone, PartialEq)]
pub enum DlState {
    Queued,
    Active,
    Done,
    Failed(String),
}

#[derive(Clone)]
pub struct Dl {
    pub appid: String,
    pub name: String,
    pub pct: f32,
    pub done: f64,
    pub total: f64,
    pub speed: f64,
    pub eta: Option<u64>,
    pub t: Option<std::time::Instant>,
    pub state: DlState,
    /// Jeu Steam : bibliothèque choisie, et s'il faut la créer.
    pub lib: Option<(std::path::PathBuf, bool)>,
}

/// Action d'une ligne de l'écran Téléchargements.
#[derive(Clone)]
pub enum RowAct {
    Search,
    Item(String),
    /// Téléchargement fait par Steam lui-même : affiché seulement.
    Info,
    /// Mises à jour de Windows : installer (ou relancer la recherche).
    Windows,
    WinReboot,
}

impl Shell {
    /// Le jeu a-t-il été installé par SteamCMD ?
    pub fn is_scmd_game(&self, exe: &str) -> bool {
        !exe.is_empty() && steamcmd::owns_path(std::path::Path::new(exe))
    }

    fn name_of(&self, appid: &str) -> String {
        if let Some(d) = self.dl.borrow().iter().find(|d| d.appid == appid) {
            return d.name.clone();
        }
        self.games.borrow().iter().find(|g| appid_of(&g.id) == Some(appid)).map(|g| g.name.clone()).unwrap_or_else(|| appid.to_string())
    }

    /// Installe un jeu Steam par le client Steam : taille lue d'avance, choix de la bibliothèque, file.
    pub fn steam_install(&self, game_id: &str) {
        let Some(appid) = appid_of(game_id).map(String::from) else { return };
        if !steamclient::available() {
            // Comme pour les autres boutiques : le client s'installe tout seul (winget), puis le jeu.
            *self.client_then.borrow_mut() = Some(("Steam".into(), game_id.to_string()));
            self.account_install_client("Steam".into());
            return;
        }
        // Déjà dans la file, ou taille en cours de lecture (second appui pendant ces quelques secondes).
        if self.dl.borrow().iter().any(|d| d.appid == appid && matches!(d.state, DlState::Queued | DlState::Active)) || !self.steam_sizing.borrow_mut().insert(appid.clone()) {
            self.push_notif(&tr("Téléchargements"), &tr("Déjà dans la file"));
            return;
        }
        self.steam_account_check();
        // Taille du jeu (SteamCMD anonyme, sans compte, quelques secondes), puis choix de la bibliothèque.
        // Tout premier usage : SteamCMD est d'abord téléchargé et mis à jour (une minute ou deux).
        let first = !steamcmd::dir().join("steamcmd.exe").exists();
        self.push_notif(&self.name_of(&appid), &tr(if first { "Préparation (première fois, une à deux minutes)…" } else { "Calcul de la place nécessaire…" }));
        let id = game_id.to_string();
        std::thread::spawn(move || {
            let size = steamcmd::app_size(&appid);
            let _ = slint::invoke_from_event_loop(move || {
                with_shell(|s| {
                    if let Some(a) = appid_of(&id) {
                        s.steam_sizing.borrow_mut().remove(a);
                    }
                    s.steam_pick_lib(&id, size)
                })
            });
        });
    }

    /// Bibliothèques Steam où installer (existantes, ou à créer sur un autre disque) ; refus si la place manque.
    fn steam_pick_lib(&self, game_id: &str, size: Option<u64>) {
        let Some(appid) = appid_of(game_id).map(String::from) else { return };
        let name = self.name_of(&appid);
        let drives: Vec<(String, u64, bool)> = system::storage::drives().into_iter().map(|d| (d.name, d.free, d.removable)).collect();
        let libs = steamclient::libs(&drives);
        let fits = |l: &steamclient::Lib| size.is_none_or(|n| l.free > n + n / 20 + 1_000_000_000);
        let go = |b: u64| format!("{:.1} Go", b as f64 / 1e9).replace('.', i18n::decimal_sep());
        let need = size.map(|n| format!(" ({} {})", tr("environ"), go(n))).unwrap_or_default();
        if libs.len() == 1 {
            let l = &libs[0];
            if !fits(l) {
                self.push_notif(&name, &format!("{}{need} : {} {}", tr("Espace disque insuffisant"), go(l.free), tr("libres")));
                return;
            }
            self.steam_queue(&appid, Some((l.path.clone(), l.new)));
            return;
        }
        let mut items: Vec<(String, crate::menus::Act)> = libs
            .iter()
            .map(|l| {
                let drive = l.path.to_string_lossy().chars().take(2).collect::<String>().to_uppercase();
                let place = format!("{} {drive}", tr(if l.new { "Nouveau dossier sur" } else { "Bibliothèque Steam sur" }));
                let mut label = format!("{place} — {} {}", go(l.free), tr("libres"));
                if !fits(l) {
                    label = format!("{label} ({})", tr("place insuffisante"));
                }
                (label, crate::menus::Act::InstallOn(game_id.to_string(), l.path.to_string_lossy().into_owned(), l.new, fits(l)))
            })
            .collect();
        items.push((tr("Annuler"), crate::menus::Act::Cancel));
        // Titre court (le nom du jeu, parfois long, le couperait) : le jeu vient d'être choisi.
        self.menu_show(format!("{}{need}", tr("Où installer ?")), items);
    }

    /// Bibliothèque choisie dans le menu.
    pub fn steam_install_on(&self, game_id: &str, lib: String, new: bool, fits: bool) {
        let Some(appid) = appid_of(game_id).map(String::from) else { return };
        if !fits {
            self.push_notif(&self.name_of(&appid), &tr("Espace disque insuffisant : choisissez un autre disque ou libérez de la place"));
            return;
        }
        self.steam_queue(&appid, Some((std::path::PathBuf::from(lib), new)));
    }

    fn steam_queue(&self, appid: &str, lib: Option<(std::path::PathBuf, bool)>) {
        // Deux menus « Où installer ? » validés : le téléchargement en cours n'est pas remplacé.
        if self.dl.borrow().iter().any(|d| d.appid == appid && matches!(d.state, DlState::Queued | DlState::Active)) {
            self.push_notif(&tr("Téléchargements"), &tr("Déjà dans la file"));
            return;
        }
        self.dl.borrow_mut().retain(|d| d.appid != appid);
        let name = self.name_of(appid);
        self.dl.borrow_mut().push(Dl { appid: appid.to_string(), name: name.clone(), pct: 0.0, done: 0.0, total: 0.0, speed: 0.0, eta: None, t: None, state: DlState::Queued, lib });
        self.push_notif(&tr("Téléchargements"), &format!("{name} : {}", tr("ajouté à la file")));
        self.dl_next();
        self.dl_refresh();
    }

    /// Un jeu Steam est-il ouvert (Big Picture compris) ? Relancer Steam le fermerait.
    pub fn steam_busy(&self) -> bool {
        // Fenêtre de Steam au premier plan : l'utilisateur s'en sert (version bureau, connexion…).
        let steam_fg = matches!(wm::exe_name(wm::foreground()).as_str(), "steam.exe" | "steamwebhelper.exe");
        steam_fg || self.bigpic_active() || self.ext_game.borrow().as_ref().is_some_and(|e| self.games.borrow().get(e.tile).is_some_and(|g| g.store == "Steam"))
            || self.running.borrow().iter().any(|r| self.games.borrow().get(r.tile).is_some_and(|g| g.store == "Steam"))
    }

    /// Lance le prochain téléchargement de la file (un seul à la fois). Rappelé chaque seconde : une
    /// installation Steam attend qu'aucun jeu Steam ne soit ouvert.
    pub fn dl_next(&self) {
        if self.dl.borrow().iter().any(|d| d.state == DlState::Active) {
            return;
        }
        // Une installation Steam annulée finit d'arrêter et de relancer Steam : la suivante attend.
        let steam_busy = self.steam_busy() || steamclient::busy();
        let next = {
            let mut dl = self.dl.borrow_mut();
            let Some(d) = dl.iter_mut().find(|d| d.state == DlState::Queued && (d.appid.starts_with("epic:") || !steam_busy)) else { return };
            d.state = DlState::Active;
            (d.appid.clone(), d.name.clone(), d.lib.clone())
        };
        let (next, name, lib) = next;
        let pid = self.dl_pid.clone();
        if let Some(app) = next.strip_prefix("epic:").map(String::from) {
            let base = lib.map(|(p, _)| p);
            std::thread::spawn(move || {
                let id = next.clone();
                let r = stores::epiccmd::install(&app, base.as_deref(), &pid, move |pct, speed, eta| {
                    let id = id.clone();
                    let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.dl_progress_epic(&id, pct, speed, eta)));
                });
                let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.dl_done(&next, r)));
            });
            return;
        }
        let Some((lib, new)) = lib else { return };
        std::thread::spawn(move || {
            let (id, id2) = (next.clone(), next.clone());
            let r = steamclient::install(
                &next,
                &name,
                &lib,
                new,
                move |done, total| {
                    let id = id.clone();
                    let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.dl_progress(&id, done as f64, total as f64)));
                },
                move |step| {
                    let name = id2.clone();
                    let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.steam_step(&name, step)));
                },
            );
            let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.dl_done(&next, r)));
        });
    }

    /// « Confier à Steam » : le jeu installé par SteamCMD rejoint une bibliothèque Steam du même disque.
    pub fn give_to_steam(&self, game_id: &str) {
        let Some(appid) = appid_of(game_id).map(String::from) else { return };
        let name = self.name_of(&appid);
        if self.steam_busy() {
            self.push_notif(&name, &tr("Fermez d'abord le jeu Steam en cours"));
            return;
        }
        let Some((dir, manifest)) = steamcmd::game_paths(&appid) else {
            self.push_notif(&name, &tr("Jeu introuvable"));
            return;
        };
        self.push_notif(&name, &tr("Transfert vers Steam…"));
        std::thread::spawn(move || {
            let r = steamclient::adopt(&appid, &dir, &manifest);
            if r.is_ok() {
                steamcmd::forget(&appid);
            }
            let _ = slint::invoke_from_event_loop(move || {
                with_shell(|s| {
                    match r {
                        Ok(()) => s.push_notif(&name, &tr("Confié à Steam : il se lance et se met à jour par Steam")),
                        Err(e) => s.push_notif(&name, &format!("{} ({e})", tr("Transfert impossible"))),
                    }
                    s.poll_installed();
                })
            });
        });
    }

    /// Steam attend une action : la fenêtre concernée est amenée devant la console.
    fn steam_step(&self, appid: &str, step: steamclient::Step) {
        let msg = match step {
            steamclient::Step::Login => {
                // Fenêtre réduite une fois connecté (pas la fenêtre d'installation : elle attend une validation).
                self.steam_keep(900);
                "Connectez-vous dans la fenêtre Steam (une seule fois) : l'installation continuera"
            }
            steamclient::Step::Dialog => "Validez l'installation dans la fenêtre de Steam",
            steamclient::Step::Queued => {
                self.push_notif(&self.name_of(appid), &tr("En attente : Steam termine d'abord un autre téléchargement"));
                return;
            }
        };
        self.push_notif(&self.name_of(appid), &tr(msg));
        slint::Timer::single_shot(Duration::from_millis(1500), || {
            wm::focus_window_of(&["steamwebhelper.exe", "steam.exe"]);
        });
    }

    fn dl_progress_epic(&self, appid: &str, pct: f32, speed: f64, eta: Option<u64>) {
        if let Some(d) = self.dl.borrow_mut().iter_mut().find(|d| d.appid == appid && d.state == DlState::Active) {
            d.pct = pct.min(100.0);
            d.speed = speed;
            d.eta = eta;
        }
        self.dl_refresh();
        self.refresh_dl_tile(appid);
    }

    /// Met à jour l'anneau de progression de la tuile Jeux de ce jeu (appid Steam/Epic), sans tout
    /// reconstruire (`rebuild`, coûteux — relit `playtime.json` — et appelé à chaque ligne de
    /// progression). La première fois (le jeu est encore dans Bibliothèque), un `rebuild` est inévitable.
    pub(crate) fn refresh_dl_tile(&self, appid: &str) {
        let Some(gid) = self.games.borrow().iter().position(|g| appid_of(&g.id) == Some(appid)) else { return };
        for r in 0..self.tiles.row_count() {
            if let Some(mut t) = self.tiles.row_data(r) {
                if t.gid == gid as i32 {
                    t.dl_pct = self.dl_pct_of(&self.games.borrow()[gid]);
                    self.tiles.set_row_data(r, t);
                    return;
                }
            }
        }
        self.rebuild();
    }

    /// Met un jeu Epic dans la file (Legendary, session de Hearth : aucune saisie).
    pub fn epic_install(&self, game_id: &str) {
        let owned = self.owned.borrow().iter().find(|(_, id)| id == game_id).map(|(o, _)| (o.key.rsplit(':').next().unwrap_or("").to_string(), o.title.clone()));
        let Some((app, title)) = owned.filter(|(a, _)| !a.is_empty()) else { return };
        if stores::account::session("Epic Games").is_none() {
            self.push_notif(&tr("Téléchargements"), &tr("Connectez-vous à Epic (Réglages > Comptes)"));
            return;
        }
        let key = format!("epic:{app}");
        if self.dl.borrow().iter().any(|d| d.appid == key && matches!(d.state, DlState::Queued | DlState::Active)) {
            self.push_notif(&tr("Téléchargements"), &tr("Déjà dans la file"));
            return;
        }
        // Taille du jeu (Epic), puis choix du disque : Hearth y range ses jeux Epic.
        if !self.steam_sizing.borrow_mut().insert(key.clone()) {
            return;
        }
        self.push_notif(&title, &tr("Calcul de la place nécessaire…"));
        std::thread::spawn(move || {
            let size = stores::epiccmd::size(&app);
            let _ = slint::invoke_from_event_loop(move || {
                with_shell(|s| {
                    s.steam_sizing.borrow_mut().remove(&key);
                    s.epic_pick_drive(&key, &title, size);
                })
            });
        });
    }

    /// Disque des jeux Epic : celui de Hearth (C:) ou un dossier `X:\Hearth\Epic` sur un autre disque.
    fn epic_pick_drive(&self, key: &str, title: &str, size: Option<u64>) {
        let disks: Vec<system::storage::Drive> = system::storage::drives().into_iter().filter(|d| !d.removable).collect();
        let home = stores::epiccmd::dir().to_string_lossy().chars().take(3).collect::<String>().to_uppercase();
        let fits = |free: u64| size.is_none_or(|n| free > n + n / 20 + 1_000_000_000);
        let go = |b: u64| format!("{:.1} Go", b as f64 / 1e9).replace('.', i18n::decimal_sep());
        let need = size.map(|n| format!(" ({} {})", tr("environ"), go(n))).unwrap_or_default();
        if disks.len() <= 1 {
            if let Some(d) = disks.first().filter(|d| !fits(d.free)) {
                self.push_notif(title, &format!("{}{need} : {} {}", tr("Espace disque insuffisant"), go(d.free), tr("libres")));
                return;
            }
            self.epic_queue(key, title, None);
            return;
        }
        let mut items: Vec<(String, crate::menus::Act)> = disks
            .iter()
            .map(|d| {
                let mut label = format!("{} — {} {}", d.name.trim_end_matches('\\'), go(d.free), tr("libres"));
                if !fits(d.free) {
                    label = format!("{label} ({})", tr("place insuffisante"));
                }
                let base = (!d.name.eq_ignore_ascii_case(&home)).then(|| stores::epiccmd::games_dir_on(&d.name).to_string_lossy().into_owned());
                (label, crate::menus::Act::EpicOn(key.to_string(), title.to_string(), base, fits(d.free)))
            })
            .collect();
        items.push((tr("Annuler"), crate::menus::Act::Cancel));
        self.menu_show(format!("{}{need}", tr("Où installer ?")), items);
    }

    pub fn epic_queue(&self, key: &str, title: &str, base: Option<String>) {
        if self.dl.borrow().iter().any(|d| d.appid == key && matches!(d.state, DlState::Queued | DlState::Active)) {
            self.push_notif(&tr("Téléchargements"), &tr("Déjà dans la file"));
            return;
        }
        self.dl.borrow_mut().retain(|d| d.appid != key);
        let lib = base.map(|b| (std::path::PathBuf::from(b), false));
        self.dl.borrow_mut().push(Dl { appid: key.to_string(), name: title.to_string(), pct: 0.0, done: 0.0, total: 0.0, speed: 0.0, eta: None, t: None, state: DlState::Queued, lib });
        self.push_notif(&tr("Téléchargements"), &format!("{title} : {}", tr("ajouté à la file")));
        self.dl_next();
        self.dl_refresh();
    }

    /// Ouvre la session Legendary après la connexion Epic de Hearth (en tâche de fond).
    pub fn epic_prepare(&self) {
        std::thread::spawn(|| {
            let r = stores::epiccmd::auth();
            if let Err(e) = r {
                let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.push_notif("Epic", &format!("{} ({e})", tr("Préparation de l'installation impossible")))));
            }
        });
    }

    fn dl_progress(&self, appid: &str, done: f64, total: f64) {
        if let Some(d) = self.dl.borrow_mut().iter_mut().find(|d| d.appid == appid && d.state == DlState::Active) {
            let now = std::time::Instant::now();
            if let Some(t) = d.t {
                let dt = now.duration_since(t).as_secs_f64();
                if dt > 0.5 && done >= d.done {
                    let inst = (done - d.done) / dt;
                    d.speed = if d.speed == 0.0 { inst } else { 0.7 * d.speed + 0.3 * inst };
                }
            }
            d.t = Some(now);
            d.done = done;
            d.total = total;
            d.pct = (done / total.max(1.0) * 100.0).min(100.0) as f32;
        }
        self.dl_refresh();
        self.refresh_dl_tile(appid);
    }


    fn dl_done(&self, appid: &str, r: Result<(), String>) {
        let name = self.name_of(appid);
        // Annulé par l'utilisateur : déjà retiré de la liste.
        let known = self.dl.borrow().iter().any(|d| d.appid == appid);
        if known {
            let state = match &r {
                Ok(()) => DlState::Done,
                Err(e) => DlState::Failed(e.clone()),
            };
            if let Some(d) = self.dl.borrow_mut().iter_mut().find(|d| d.appid == appid) {
                d.state = state;
                d.pct = 100.0;
            }
            match &r {
                Ok(()) => self.push_notif(&tr("Téléchargements"), &format!("{name} : {}", tr("installé"))),
                Err(e) => self.push_notif(&tr("Téléchargements"), &format!("{name} : {} ({})", tr("échec"), tr(e))),
            }
        }
        if r.is_ok() {
            self.poll_installed();
        } else {
            // Échec : le jeu reste à installer, sa tuile doit repasser de Jeux (anneau de progression) à Bibliothèque.
            self.rebuild();
        }
        self.dl_next();
        self.dl_refresh();
    }

    /// « Rechercher les mises à jour » : celles de Windows. Steam et Epic mettent leurs jeux à jour eux-mêmes.
    pub fn check_updates(&self, manual: bool) {
        self.wu_check(manual);
    }

    /// Première recherche 90 s après le démarrage.
    pub fn schedule_updates() {
        slint::Timer::single_shot(Duration::from_secs(90), || with_shell(|s| s.check_updates(false)));
    }

    /// Appelé chaque seconde : file d'attente, et téléchargements faits par Steam lui-même (mises à
    /// jour) relus toutes les 3 s pour l'écran Téléchargements.
    pub fn dl_tick(&self) {
        self.dl_next();
        let n = self.dl_tick_n.get().wrapping_add(1);
        self.dl_tick_n.set(n);
        // Lecture des manifestes de toutes les bibliothèques : hors du fil de l'interface.
        static READING: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if n % 3 == 0 && steamclient::available() && !READING.swap(true, Ordering::SeqCst) {
            std::thread::spawn(|| {
                let found = steamclient::downloads();
                READING.store(false, Ordering::SeqCst);
                let _ = slint::invoke_from_event_loop(move || {
                    with_shell(|s| {
                        let live: Vec<(String, String, u64, u64)> = found.into_iter().filter(|(a, ..)| !s.dl.borrow().iter().any(|d| d.appid == *a)).collect();
                        if live != *s.steam_live.borrow() {
                            *s.steam_live.borrow_mut() = live;
                            s.dl_refresh();
                        }
                    })
                });
            });
        }
    }

    /// Le client Steam est-il connecté au même compte que celui dont Hearth affiche les jeux ? Sinon
    /// l'installation d'un jeu de ce dernier risque d'être refusée par Steam : on prévient.
    fn steam_account_check(&self) {
        let client = stores::steam_client_user() as u64;
        let hearth = stores::account::session("Steam").and_then(|s| s.account_id.parse::<u64>().ok());
        if let Some(h) = hearth.filter(|_| client != 0) {
            let h = if h > 76_561_197_960_265_728 { h - 76_561_197_960_265_728 } else { h };
            if h != client {
                self.push_notif("Steam", &tr("Steam est connecté à un autre compte que celui de Hearth : l'installation peut être refusée"));
            }
        }
    }

    // --- Écran Téléchargements ---

    /// Reconstruit les lignes de l'écran et le badge de la barre du haut.
    pub fn dl_refresh(&self) {
        let dl = self.dl.borrow().clone();
        let live = self.steam_live.borrow().clone();
        let mut rows: Vec<(DlRow, RowAct)> = vec![];
        let row = |name: String, status: String, pct: i32, kind: i32| DlRow { name: name.into(), status: status.into(), pct, kind, cancel: false };
        rows.push((row(tr("Rechercher les mises à jour"), String::new(), -1, 3), RowAct::Search));
        if let Some(pct) = self.hearth_dl_pct() {
            rows.push((row("Hearth".into(), format!("{pct:.0} %"), pct as i32, 0), RowAct::Item("hearth-update".into())));
        }
        let (wu, wu_badge) = self.wu_rows();
        rows.extend(wu);
        for d in dl.iter().filter(|d| matches!(d.state, DlState::Active | DlState::Queued)) {
            let (status, pct) = match d.state {
                DlState::Active => (active_status(d), d.pct as i32),
                // Relancer Steam fermerait le jeu Steam ouvert : l'installation attend sa fin.
                _ if !d.appid.starts_with("epic:") && self.steam_busy() => (tr("En attente de la fin du jeu Steam"), -1),
                _ => (tr("En attente"), -1),
            };
            let mut r = row(d.name.clone(), status, pct, 0);
            r.cancel = true;
            rows.push((r, RowAct::Item(d.appid.clone())));
        }
        for (_, name, done, total) in &live {
            // Steam ne compte les octets reçus qu'à la fin : pourcentage affiché seulement s'il avance.
            let (status, pct) = match (*done as f64 / (*total).max(1) as f64 * 100.0) as i32 {
                0 => (tr("Mise à jour par Steam"), -1),
                p => (format!("{} · {p} %", tr("Mise à jour par Steam")), p),
            };
            rows.push((row(name.clone(), status, pct, 0), RowAct::Info));
        }
        for d in dl.iter().filter(|d| matches!(d.state, DlState::Done | DlState::Failed(_))) {
            let status = match &d.state {
                DlState::Failed(e) => format!("{} : {}", tr("échec"), tr(e)),
                _ => tr("Terminé"),
            };
            let kind = if matches!(d.state, DlState::Failed(_)) { 4 } else { 2 };
            rows.push((row(d.name.clone(), status, -1, kind), RowAct::Item(d.appid.clone())));
        }
        let badge = dl.iter().filter(|d| matches!(d.state, DlState::Active | DlState::Queued)).count() + live.len() + wu_badge;
        self.ui.set_dl_badge(badge as i32);
        self.ui.set_dl_done(dl.iter().any(|d| matches!(d.state, DlState::Done | DlState::Failed(_))));
        // Place libre de chaque disque fixe (les jeux peuvent être sur un autre que C:).
        let free: Vec<String> = system::storage::drives().into_iter().filter(|d| !d.removable).map(|d| format!("{} {} {}", d.free / 1_000_000_000, tr("Go libres sur"), d.name.trim_end_matches('\\'))).collect();
        self.ui.set_dl_free(free.join("  ·  ").into());
        *self.dl_acts.borrow_mut() = rows.iter().map(|(_, a)| a.clone()).collect();
        self.dl_rows.set_vec(rows.into_iter().map(|(r, _)| r).collect::<Vec<_>>());
        let max = self.dl_rows.row_count().saturating_sub(1) as i32;
        if self.ui.get_dlsel() > max {
            self.ui.set_dlsel(max);
        }
    }

    pub fn dl_pick(&self, i: usize) {
        let Some(act) = self.dl_acts.borrow().get(i).cloned() else { return };
        match act {
            RowAct::Search => self.check_updates(true),
            RowAct::Windows => self.wu_pick(false),
            RowAct::WinReboot => self.wu_pick(true),
            RowAct::Info => {}
            RowAct::Item(a) => {
                let busy = self.dl.borrow().iter().any(|d| d.appid == a && matches!(d.state, DlState::Active | DlState::Queued));
                if busy {
                    self.dl_cancel_ask(i);
                    return;
                }
                self.dl.borrow_mut().retain(|d| d.appid != a);
            }
        }
        self.dl_refresh();
    }
}

/// « 42 % · 12,3 Mo\/s · 8 min restantes ».
fn active_status(d: &Dl) -> String {
    let mut s = format!("{:.0} %", d.pct);
    if d.speed > 1.0 {
        let mbs = d.speed / 1_048_576.0;
        s.push_str(&format!("  ·  {} {}", format!("{mbs:.1}").replace('.', i18n::decimal_sep()), tr("Mo/s")));
        let left = d.eta.unwrap_or_else(|| ((d.total - d.done) / d.speed).max(0.0) as u64);
        let eta = if left < 60 {
            format!("{left} {}", tr("s"))
        } else if left < 3600 {
            format!("{} {}", left.div_ceil(60), tr("min"))
        } else {
            format!("{} {} {:02} {}", left / 3600, tr("h"), (left % 3600) / 60, tr("min"))
        };
        s.push_str(&format!("  ·  {eta} {}", tr("restant")));
    }
    s
}

impl Shell {
    /// Les jeux installés par SteamCMD utilisent l'API Steam : ils plantent si le client n'est pas lancé et connecté.
    /// Renvoie vrai si on peut lancer tout de suite ; sinon prépare Steam (démarrage, superposition désactivée une fois)
    /// et relance le jeu quand il est prêt.
    pub fn steam_ready(&self, g: &crate::Game) -> bool {
        if let (Some(id), Some(dir)) = (g.id.strip_prefix("steam-"), std::path::Path::new(&g.exe).parent()) {
            let f = dir.join("steam_appid.txt");
            if !f.exists() {
                let _ = std::fs::write(f, id);
            }
        }
        // `PREPARED` : Steam a déjà été préparé pendant cette session, même si la configuration n'a pas pu être modifiée
        // (autre PC sans `localconfig.vdf`) : sans cela le jeu se relançait en boucle, avec Steam relancé au premier plan.
        static PREPARED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let overlay_done = i18n::pref("steam_cfg_v2").is_some() || PREPARED.load(Ordering::Relaxed);
        if stores::steam_client_user() != 0 && overlay_done {
            self.steam_keep(30);
            return true;
        }
        if self.steam_wait.replace(true) {
            return false;
        }
        // Pas de notification : l'écran de lancement du jeu est déjà affiché, Steam démarre derrière.
        self.steam_keep(180);
        let id = g.id.clone();
        std::thread::spawn(move || {
            // Une fois : on coupe la superposition Steam (elle s'ouvre avec le bouton guide en même temps que le menu de Hearth).
            let patched = !overlay_done && stores::steam_disable_overlay();
            if stores::steam_client_user() == 0 {
                stores::steam_client_start(true);
            }
            let ok = (0..40).any(|_| {
                std::thread::sleep(Duration::from_secs(1));
                stores::steam_client_user() != 0
            });
            let _ = slint::invoke_from_event_loop(move || {
                with_shell(|s| {
                    s.steam_wait.set(false);
                    if ok {
                        PREPARED.store(true, Ordering::Relaxed);
                    }
                    if patched {
                        i18n::set_pref("steam_cfg_v2", "1");
                    }
                    if ok {
                        s.resume_launch(&id);
                    } else {
                        // Connexion requise : l'écran de lancement s'efface (la jaquette se rétracte) et
                        // laisse la fenêtre de Steam visible pour se connecter.
                        s.hide_splash();
                        stores::steam_client_start(false);
                        // Ramener la fenêtre de connexion devant la console, sinon elle reste cachée
                        // derrière, hors de portée. (`steam_keep` ne réduit Steam qu'une fois connecté.)
                        s.steam_keep(900);
                        slint::Timer::single_shot(Duration::from_millis(1500), || {
                            wm::focus_window_of(&["steamwebhelper.exe", "steam.exe"]);
                        });
                        s.push_notif("Steam", &tr("Connectez-vous dans la fenêtre Steam (une seule fois), puis relancez le jeu"));
                    }
                })
            });
        });
        false
    }
}


impl Shell {
    /// Attend jusqu'à `secs` secondes que la fenêtre du client Steam apparaisse (il prend sinon le
    /// focus du jeu) et la réduit — une seule fois, comme Playnite : la réduire en boucle a déjà piégé
    /// un dialogue qui réclamait une action de l'utilisateur (connexion…) en le refermant aussitôt rouvert.
    pub fn steam_keep(&self, secs: u64) {
        self.steam_until.set(Some(std::time::Instant::now() + Duration::from_secs(secs)));
        if !self.steam_timer.running() {
            self.steam_timer.start(slint::TimerMode::Repeated, Duration::from_millis(300), || with_shell(|s| s.steam_keep_tick()));
        }
    }

    fn steam_keep_tick(&self) {
        let done = match self.steam_until.get() {
            // Big Picture ouvert à la demande : ses fenêtres ne sont jamais réduites.
            _ if self.bigpic_active() => true,
            Some(t) if std::time::Instant::now() < t => stores::steam_client_user() != 0 && wm::minimize_windows_of(&["steam.exe", "steamwebhelper.exe"]) > 0,
            _ => true,
        };
        if done {
            self.steam_until.set(None);
            self.steam_timer.stop();
        }
    }
}

impl Shell {
    /// Demande confirmation avant d'annuler un téléchargement (bouton Annuler de la ligne).
    pub fn dl_cancel_ask(&self, i: usize) {
        let Some(RowAct::Item(a)) = self.dl_acts.borrow().get(i).cloned() else { return };
        let name = self.dl.borrow().iter().find(|d| d.appid == a).map(|d| d.name.clone()).unwrap_or_default();
        self.menu_show(
            format!("{} : {name} ?", tr("Annuler le téléchargement")),
            vec![(tr("Oui, annuler"), crate::menus::Act::CancelDlId(a)), (tr("Non, continuer"), crate::menus::Act::Cancel)],
        );
    }

    /// Options sur une ligne en échec : le téléchargement repart (remis en file).
    pub fn dl_retry(&self, i: usize) {
        let Some(RowAct::Item(a)) = self.dl_acts.borrow().get(i).cloned() else { return };
        if let Some(d) = self.dl.borrow_mut().iter_mut().find(|d| d.appid == a && matches!(d.state, DlState::Failed(_))) {
            d.state = DlState::Queued;
            d.pct = 0.0;
        }
        self.dl_next();
        self.dl_refresh();
        self.rebuild();
    }

    /// Triangle : retire les lignes « Terminé » et « Échec ».
    pub fn dl_clear_done(&self) {
        self.dl.borrow_mut().retain(|d| matches!(d.state, DlState::Active | DlState::Queued));
        self.ui.set_dlsel(0);
        self.dl_refresh();
    }

    /// Annule réellement (après confirmation) : arrête le processus s'il est actif, ou retire l'élément de la file.
    pub fn dl_cancel_id(&self, a: &str) {
        // Terminé entre-temps (la question est restée affichée) : plus rien à annuler.
        if !self.dl.borrow().iter().any(|d| d.appid == a && matches!(d.state, DlState::Active | DlState::Queued)) {
            return;
        }
        let active = self.dl.borrow().iter().any(|d| d.appid == a && d.state == DlState::Active);
        self.dl.borrow_mut().retain(|d| d.appid != a);
        if active {
            if a.starts_with("epic:") {
                stores::epiccmd::cancel(self.dl_pid.load(Ordering::SeqCst));
            } else {
                // Steam est arrêté, le jeu retiré, puis Steam relancé (fil de l'installation).
                steamclient::request_cancel();
            }
        }
        self.push_notif(&tr("Téléchargements"), &tr("Téléchargement annulé"));
        self.ui.set_dlbtn(false);
        self.dl_refresh();
        self.rebuild();
    }
}

/// Dossier d'installation d'un jeu Steam lancé par son exécutable (installé par Hearth) : le dossier
/// juste sous `steamapps\common`. Les options de lancement de Steam y sont relatives.
fn install_root(exe: &str) -> Option<std::path::PathBuf> {
    std::path::Path::new(exe).ancestors().find(|p| p.parent().and_then(|q| q.file_name()).is_some_and(|n| n.eq_ignore_ascii_case("common"))).map(|p| p.to_path_buf())
}

/// Découpe des arguments en unités à cocher : un mot sans `-`/`+` initial est la valeur de l'argument
/// qui le précède (`-w 1280`, `+connect hôte`) ; les guillemets gardent les espaces.
fn split_args(s: &str) -> Vec<String> {
    let mut words: Vec<String> = vec![];
    let (mut cur, mut quoted, mut any) = (String::new(), false, false);
    for c in s.chars() {
        match c {
            '"' => {
                quoted = !quoted;
                cur.push(c);
                any = true;
            }
            c if c.is_whitespace() && !quoted => {
                if any {
                    words.push(std::mem::take(&mut cur));
                    any = false;
                }
            }
            c => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        words.push(cur);
    }
    let mut out: Vec<String> = vec![];
    for w in words {
        match out.last_mut() {
            Some(prev) if !w.starts_with(['-', '+']) => {
                prev.push(' ');
                prev.push_str(&w);
            }
            _ => out.push(w),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn split_args() {
        assert_eq!(super::split_args(" -dx11  -w 1280 +connect \"a b\" -novid"), ["-dx11", "-w 1280", "+connect \"a b\"", "-novid"]);
        assert!(super::split_args("  ").is_empty());
    }
}

impl Shell {
    /// Menu des options de lancement publiées par Steam pour ce jeu (lues par SteamCMD, sans compte).
    pub fn steam_launch_options(&self, id: &str) {
        let Some(appid) = appid_of(id).map(String::from) else { return };
        self.push_notif(&tr("Options de lancement Steam"), &tr("Lecture des options…"));
        let id = id.to_string();
        std::thread::spawn(move || {
            let opts = steamcmd::launch_options(std::slice::from_ref(&appid)).remove(&appid);
            let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.launch_options_ready(&id, opts)));
        });
    }

    fn launch_options_ready(&self, id: &str, opts: Option<Vec<steamcmd::LaunchOpt>>) {
        if !self.games.borrow().iter().any(|g| g.id == id) {
            return;
        }
        let Some(opts) = opts else {
            self.push_notif(&tr("Options de lancement Steam"), &tr("Lecture impossible (réseau ?)"));
            return;
        };
        *self.steam_opts.borrow_mut() = (id.to_string(), opts);
        if !self.show_launch_options(0) {
            self.push_notif(&tr("Options de lancement Steam"), &tr("Steam ne propose aucune option pour ce jeu"));
        }
    }

    /// Menu des options : chaque argument se coche ou se décoche seul ; un autre exécutable se choisit à
    /// part (jeu lancé par son exécutable seulement). Faux s'il n'y a rien à proposer.
    fn show_launch_options(&self, sel: i32) -> bool {
        let (id, opts) = self.steam_opts.borrow().clone();
        let Some(g) = self.games.borrow().iter().find(|g| g.id == id).cloned() else { return false };
        let root = if g.uri.is_none() { install_root(&g.exe) } else { None };
        let default_exe = opts.first().map(|o| o.exe.clone()).unwrap_or_default();
        let current = split_args(&g.user_args);
        // Les options sans launcher d'abord.
        let mut sorted = opts.clone();
        sorted.sort_by_key(|o| !steamcmd::skips_launcher(o, &default_exe));
        let mut v: Vec<(String, crate::menus::Act)> = vec![];
        let mut seen: Vec<String> = vec![];
        for o in &sorted {
            for a in split_args(&o.args) {
                if seen.contains(&a) {
                    continue;
                }
                // « Sans launcher » jugé sur cet argument seul (et la description de son option).
                let skip = steamcmd::skips_launcher(&steamcmd::LaunchOpt { exe: o.exe.clone(), args: a.clone(), desc: o.desc.clone() }, &default_exe);
                let mark = if current.contains(&a) { "✓" } else { "    " };
                let mut label = format!("{mark} {a}");
                if !o.desc.is_empty() {
                    label.push_str(&format!("   ·   {}", o.desc));
                }
                if skip {
                    label.push_str(&format!(" ({})", tr("Sans launcher")));
                }
                v.push((label, crate::menus::Act::LaunchArg(id.clone(), a.clone())));
                seen.push(a);
            }
        }
        // Autre exécutable : seulement pour un jeu lancé par son exécutable (pas par le client Steam).
        if let Some(r) = &root {
            let mut exes: Vec<&steamcmd::LaunchOpt> = sorted.iter().filter(|o| !o.exe.eq_ignore_ascii_case(&default_exe)).collect();
            exes.dedup_by(|a, b| a.exe.eq_ignore_ascii_case(&b.exe));
            for o in exes {
                let path = r.join(&o.exe).to_string_lossy().into_owned();
                let on = g.exe_override.as_deref().is_some_and(|e| e.eq_ignore_ascii_case(&path));
                let name = if o.desc.is_empty() { o.exe.clone() } else { format!("{}   ·   {}", o.exe, o.desc) };
                let exe = if on { g.exe.clone() } else { path };
                v.push((format!("{} {name}", if on { "✓" } else { "    " }), crate::menus::Act::LaunchOption(id.clone(), g.user_args.clone(), Some(exe))));
            }
        }
        if v.is_empty() {
            return false;
        }
        if !g.user_args.trim().is_empty() || g.exe_override.is_some() {
            v.push((tr("Aucun argument"), crate::menus::Act::LaunchOption(id.clone(), String::new(), root.as_ref().map(|_| g.exe.clone()))));
        }
        v.push((tr("Retour"), crate::menus::Act::Cancel));
        let n = v.len() as i32;
        self.menu_show(format!("{} : {}", tr("Options de lancement Steam"), g.name), v);
        self.ui.set_msel(sel.clamp(0, n - 1));
        true
    }

    /// Ajoute ou retire un argument des arguments du jeu, menu gardé ouvert sur la même ligne.
    pub fn toggle_launch_arg(&self, id: &str, arg: &str) {
        let sel = self.ui.get_msel();
        let Some(cur) = self.games.borrow().iter().find(|g| g.id == id).map(|g| g.user_args.clone()) else { return };
        let mut args = split_args(&cur);
        match args.iter().position(|a| a == arg) {
            Some(i) => {
                args.remove(i);
            }
            None => args.push(arg.to_string()),
        }
        self.set_launch(id, args.join(" "), None);
        self.show_launch_options(sel);
    }

    /// Jeux Steam installés jamais examinés : leurs options de lancement sont lues (SteamCMD, sans
    /// compte) et, si l'une fait démarrer le jeu sans son launcher, elle est appliquée d'office (sauf
    /// arguments déjà choisis par l'utilisateur). Une seule fois par jeu.
    pub fn auto_launch_options(&self) {
        let todo: Vec<(String, String)> = self
            .games
            .borrow()
            .iter()
            .filter(|g| !g.install && g.id.starts_with("steam-"))
            .filter(|g| !self.overrides.borrow().get(&g.id).is_some_and(|o| o.launch_checked))
            .filter_map(|g| appid_of(&g.id).map(|a| (g.id.clone(), a.to_string())))
            .collect();
        if todo.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            let ids: Vec<String> = todo.iter().map(|(_, a)| a.clone()).collect();
            let found = steamcmd::launch_options(&ids);
            let _ = slint::invoke_from_event_loop(move || {
                with_shell(|s| {
                    for (id, appid) in todo {
                        let Some(opts) = found.get(&appid) else { continue }; // non lu : réessayé plus tard
                        s.auto_apply_launch(&id, opts);
                    }
                })
            });
        });
    }

    fn auto_apply_launch(&self, id: &str, opts: &[steamcmd::LaunchOpt]) {
        let Some(g) = self.games.borrow().iter().find(|g| g.id == id).cloned() else { return };
        let default_exe = opts.first().map(|o| o.exe.clone()).unwrap_or_default();
        let root = if g.uri.is_none() { install_root(&g.exe) } else { None };
        // Les options les plus sûres d'abord (arguments ou description « sans launcher »), puis un autre
        // exécutable que le launcher ; en dernier recours, la règle `XLauncher.exe` → `X.exe` à côté.
        let mut ranked: Vec<&steamcmd::LaunchOpt> = opts.iter().filter(|o| steamcmd::skips_launcher(o, &default_exe)).collect();
        ranked.sort_by_key(|o| std::cmp::Reverse(steamcmd::launcher_score(o, &default_exe)));
        let pick = ranked
            .into_iter()
            .find_map(|o| {
                let other_exe = !o.exe.eq_ignore_ascii_case(&default_exe);
                match (&root, other_exe) {
                    (Some(r), true) => Some((o.args.clone(), Some(r.join(&o.exe).to_string_lossy().into_owned()))),
                    (None, true) if !o.args.is_empty() => Some((o.args.clone(), None)),
                    (_, false) => Some((o.args.clone(), None)),
                    _ => None,
                }
            })
            .or_else(|| {
                let r = root.as_ref()?;
                steamcmd::sibling_game_exe(r, &default_exe).map(|x| (String::new(), Some(r.join(x).to_string_lossy().into_owned())))
            });
        match pick {
            Some((args, exe)) if g.user_args.trim().is_empty() && g.exe_override.is_none() => {
                self.set_launch(id, args.clone(), exe);
                let what = if args.is_empty() { tr("exécutable du jeu") } else { args };
                self.push_notif(&g.name, &format!("{} : {what}", tr("Lancement sans launcher appliqué")));
            }
            // Rien à appliquer (ou choix de l'utilisateur déjà fait) : examiné, on n'y revient plus.
            _ => {
                let mut ov = self.overrides.borrow_mut();
                ov.entry(id.to_string()).or_default().launch_checked = true;
                crate::prefs::save(&ov);
            }
        }
    }
}
