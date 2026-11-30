//! Steam sans le client : connexion et téléchargements par SteamCMD, file d'attente, mises à jour.

use std::sync::atomic::Ordering;
use std::time::Duration;

use slint::Model;
use stores::steamcmd::{self, Login, Pending};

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
}

/// Action d'une ligne de l'écran Téléchargements.
#[derive(Clone)]
pub enum RowAct {
    Search,
    UpdateAll,
    Item(String),
    Outdated(String),
    /// Mises à jour de Windows : installer (ou relancer la recherche).
    Windows,
    WinReboot,
}

impl Shell {
    pub fn scmd_user(&self) -> Option<String> {
        i18n::pref(&user_key())
    }

    /// Le jeu a-t-il été installé par SteamCMD ?
    pub fn is_scmd_game(&self, exe: &str) -> bool {
        !exe.is_empty() && steamcmd::owns_path(std::path::Path::new(exe))
    }

    fn scmd_keyboard(&self, stage: u8, title: &str) {
        self.scmd_stage.set(stage);
        self.settings.kb_open("");
        self.kb_refresh();
        self.ui.set_kbx(0);
        self.ui.set_kby(0);
        self.ui.set_kb_title(tr(title).into());
        self.ui.set_zone(4);
    }

    /// Début de la connexion (identifiant puis mot de passe, puis code Steam Guard si besoin).
    pub fn scmd_begin(&self, pending: Option<String>) {
        *self.scmd_pending.borrow_mut() = pending;
        self.scmd_keyboard(1, "Identifiant Steam");
    }

    /// Clavier fermé sans valider pendant la connexion.
    pub fn scmd_cancel(&self) {
        self.scmd_stage.set(0);
        *self.scmd_pass.borrow_mut() = String::new();
        *self.scmd_pending.borrow_mut() = None;
        if let Some(p) = self.scmd_proc.borrow_mut().take() {
            steamcmd::abandon(p);
        }
    }

    /// Texte validé au clavier virtuel pendant la connexion.
    pub fn scmd_text(&self, text: String) {
        match self.scmd_stage.get() {
            1 => {
                *self.scmd_user_tmp.borrow_mut() = text.trim().to_string();
                self.scmd_keyboard(2, "Mot de passe Steam");
            }
            2 => {
                *self.scmd_pass.borrow_mut() = text;
                self.scmd_keyboard(4, "Code Steam Guard de l'application Steam (vide : validation sur le téléphone)");
            }
            4 => {
                self.ui.set_zone(0);
                self.scmd_stage.set(0);
                let user = self.scmd_user_tmp.borrow().clone();
                let pass = std::mem::take(&mut *self.scmd_pass.borrow_mut());
                let code = Some(text.trim().to_string()).filter(|c| !c.is_empty());
                self.push_notif("Steam", &tr("Connexion à Steam… (si besoin, validez sur votre téléphone, 1 minute)"));
                std::thread::spawn(move || {
                    let (r, p) = steamcmd::login(&user, &pass, code.as_deref());
                    let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.scmd_login_done(user, r, p)));
                });
            }
            _ => {
                self.ui.set_zone(0);
                self.scmd_stage.set(0);
                let user = self.scmd_user_tmp.borrow().clone();
                let Some(p) = self.scmd_proc.borrow_mut().take() else { return };
                self.push_notif("Steam", &tr("Vérification du code…"));
                let code = text.trim().to_string();
                std::thread::spawn(move || {
                    let r = steamcmd::submit_code(p, &code);
                    let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.scmd_login_done(user, r, None)));
                });
            }
        }
    }

    fn scmd_login_done(&self, user: String, r: Login, proc: Option<Pending>) {
        match r {
            Login::Ok => {
                i18n::set_pref(&user_key(), &user);
                self.push_notif("Steam", &format!("{} {user}", tr("Connecté à Steam :")));
                if self.ui.get_zone() == 3 && self.ui.get_cat() == 12 {
                    self.open_cat(12);
                }
                if let Some(id) = self.scmd_pending.borrow_mut().take() {
                    self.steam_install(&id);
                }
                self.check_updates(false);
            }
            Login::NeedCode => {
                *self.scmd_proc.borrow_mut() = proc;
                self.push_notif("Steam", &tr("Saisissez le code Steam Guard (ou validez sur votre téléphone)"));
                self.scmd_keyboard(3, "Code Steam Guard, ou Valider (vide) si approuvé sur le téléphone");
            }
            Login::Failed(e) => {
                self.push_notif("Steam", &format!("{} : {e}", tr("Connexion refusée")));
            }
        }
    }

    fn name_of(&self, appid: &str) -> String {
        if let Some(d) = self.dl.borrow().iter().find(|d| d.appid == appid) {
            return d.name.clone();
        }
        self.games.borrow().iter().find(|g| appid_of(&g.id) == Some(appid)).map(|g| g.name.clone()).unwrap_or_else(|| appid.to_string())
    }

    /// Met un jeu Steam dans la file de téléchargement (connexion demandée au besoin).
    pub fn steam_install(&self, game_id: &str) {
        let Some(appid) = appid_of(game_id).map(String::from) else { return };
        let Some(user) = self.scmd_user() else {
            self.scmd_begin(Some(game_id.to_string()));
            return;
        };
        // Mise à jour, ou déjà dans la file : il reste où il est.
        if steamcmd::is_installed(&appid) || self.dl.borrow().iter().any(|d| d.appid == appid && matches!(d.state, DlState::Queued | DlState::Active)) {
            self.steam_queue(game_id, true);
            return;
        }
        // Nouvelle installation : taille du jeu (SteamCMD, quelques secondes), puis choix du disque.
        self.push_notif(&self.name_of(&appid), &tr("Calcul de la place nécessaire…"));
        let id = game_id.to_string();
        std::thread::spawn(move || {
            let size = steamcmd::app_size(&user, &appid);
            let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.steam_pick_disk(&id, size)));
        });
    }

    /// Disques où installer : choix proposé s'il y en a plusieurs ; refus si la place manque.
    fn steam_pick_disk(&self, game_id: &str, size: Option<u64>) {
        let Some(appid) = appid_of(game_id).map(String::from) else { return };
        let name = self.name_of(&appid);
        let home = steamcmd::dir().to_string_lossy().chars().take(3).collect::<String>().to_uppercase();
        let disks: Vec<system::storage::Drive> = system::storage::drives().into_iter().filter(|d| !d.removable).collect();
        let fits = |d: &system::storage::Drive| size.is_none_or(|n| d.free > n + n / 20 + 1_000_000_000);
        let go = |b: u64| format!("{:.1} Go", b as f64 / 1e9).replace('.', ",");
        let need = size.map(|n| format!(" ({} {})", tr("environ"), go(n))).unwrap_or_default();
        if disks.len() <= 1 {
            if let Some(d) = disks.first().filter(|d| !fits(d)) {
                self.push_notif(&name, &format!("{}{need} : {} {}", tr("Espace disque insuffisant"), go(d.free), tr("libres")));
                return;
            }
            steamcmd::set_location(&appid, None);
            self.steam_queue(game_id, true);
            return;
        }
        let mut items: Vec<(String, crate::menus::Act)> = disks
            .iter()
            .map(|d| {
                let mut label = format!("{} — {} {}", d.name.trim_end_matches('\\'), go(d.free), tr("libres"));
                if !fits(d) {
                    label = format!("{label} ({})", tr("place insuffisante"));
                }
                let target = (!d.name.eq_ignore_ascii_case(&home)).then(|| d.name.clone());
                (label, crate::menus::Act::InstallOn(game_id.to_string(), target, fits(d)))
            })
            .collect();
        items.push((tr("Annuler"), crate::menus::Act::Cancel));
        self.menu_show(format!("{} {name}{need} {}", tr("Installer"), tr("sur :")), items);
    }

    /// Disque choisi (`None` : celui de Hearth).
    pub fn steam_install_on(&self, game_id: &str, drive: Option<String>, fits: bool) {
        let Some(appid) = appid_of(game_id).map(String::from) else { return };
        if !fits {
            self.push_notif(&self.name_of(&appid), &tr("Espace disque insuffisant : choisissez un autre disque ou libérez de la place"));
            return;
        }
        steamcmd::set_location(&appid, drive.map(|d| steamcmd::location_on(&d, &appid)));
        self.steam_queue(game_id, true);
    }

    /// `notify` faux : ajout groupé (« Tout mettre à jour »), une seule notification pour l'ensemble.
    fn steam_queue(&self, game_id: &str, notify: bool) {
        let Some(appid) = appid_of(game_id).map(String::from) else { return };
        if self.scmd_user().is_none() {
            self.scmd_begin(Some(game_id.to_string()));
            return;
        }
        if self.dl.borrow().iter().any(|d| d.appid == appid && matches!(d.state, DlState::Queued | DlState::Active)) {
            if notify {
                self.push_notif(&tr("Téléchargements"), &tr("Déjà dans la file"));
            }
            return;
        }
        self.dl.borrow_mut().retain(|d| d.appid != appid);
        let name = self.name_of(&appid);
        self.dl.borrow_mut().push(Dl { appid, name: name.clone(), pct: 0.0, done: 0.0, total: 0.0, speed: 0.0, eta: None, t: None, state: DlState::Queued });
        if notify {
            self.push_notif(&tr("Téléchargements"), &format!("{name} : {}", tr("ajouté à la file")));
        }
        self.dl_next();
        self.dl_refresh();
    }

    /// Lance le prochain téléchargement de la file (un seul à la fois).
    fn dl_next(&self) {
        if self.dl.borrow().iter().any(|d| d.state == DlState::Active) {
            return;
        }
        let next = {
            let mut dl = self.dl.borrow_mut();
            let Some(d) = dl.iter_mut().find(|d| d.state == DlState::Queued) else { return };
            // Steam exige une session SteamCMD ; Epic utilise Legendary (session de Hearth).
            if !d.appid.starts_with("epic:") && self.scmd_user().is_none() {
                return;
            }
            d.state = DlState::Active;
            d.appid.clone()
        };
        let pid = self.dl_pid.clone();
        if let Some(app) = next.strip_prefix("epic:").map(String::from) {
            std::thread::spawn(move || {
                let id = next.clone();
                let r = stores::epiccmd::install(&app, &pid, move |pct, speed, eta| {
                    let id = id.clone();
                    let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.dl_progress_epic(&id, pct, speed, eta)));
                });
                let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.dl_done(&next, r)));
            });
            return;
        }
        let Some(user) = self.scmd_user() else { return };
        std::thread::spawn(move || {
            let id = next.clone();
            let r = steamcmd::install(&user, &next, &pid, move |done, total| {
                let id = id.clone();
                let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.dl_progress(&id, done, total)));
            });
            let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.dl_done(&next, r)));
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
        self.dl.borrow_mut().retain(|d| d.appid != key);
        self.dl.borrow_mut().push(Dl { appid: key, name: title.clone(), pct: 0.0, done: 0.0, total: 0.0, speed: 0.0, eta: None, t: None, state: DlState::Queued });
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
                Err(e) => {
                    self.push_notif(&tr("Téléchargements"), &format!("{name} : {} ({e})", tr("échec")));
                    if !appid.starts_with("epic:") && (e.contains("connexion requise") || e.contains("mot de passe")) {
                        self.scmd_begin(Some(format!("steam-{appid}")));
                    }
                }
            }
        }
        if r.is_ok() {
            self.updates.borrow_mut().retain(|a| a != appid);
            self.poll_installed();
        } else {
            // Échec : le jeu reste à installer, sa tuile doit repasser de Jeux (anneau de progression) à Bibliothèque.
            self.rebuild();
        }
        self.dl_next();
        self.dl_refresh();
    }

    /// Cherche les mises à jour des jeux installés par SteamCMD (en tâche de fond).
    pub fn check_updates(&self, manual: bool) {
        self.wu_check(manual);
        let Some(user) = self.scmd_user() else {
            if manual {
                self.push_notif(&tr("Téléchargements"), &tr("Connectez-vous à Steam (Réglages > Comptes) pour gérer les mises à jour"));
            }
            return;
        };
        let ids = steamcmd::installed_ids();
        if ids.is_empty() {
            if manual {
                self.push_notif(&tr("Téléchargements"), &tr("Aucun jeu installé par Hearth à mettre à jour"));
            }
            return;
        }
        if manual {
            self.push_notif(&tr("Téléchargements"), &tr("Recherche des mises à jour…"));
        }
        std::thread::spawn(move || {
            let latest = steamcmd::latest_builds(&user, &ids);
            let old: Vec<String> = ids
                .into_iter()
                .filter(|id| match (steamcmd::local_build(id), latest.get(id)) {
                    (Some(l), Some(n)) => &l != n,
                    _ => false,
                })
                .collect();
            // Aucune version lue alors qu'il y a des jeux : la recherche a échoué (réseau, session).
            let failed = latest.is_empty();
            let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.updates_found(old, manual, failed)));
        });
    }

    fn updates_found(&self, old: Vec<String>, manual: bool, failed: bool) {
        if failed {
            if manual {
                self.push_notif(&tr("Téléchargements"), &tr("Recherche des mises à jour impossible (réseau ou connexion Steam)"));
            }
            return;
        }
        let fresh = old.iter().filter(|a| !self.updates.borrow().contains(a)).count();
        *self.updates.borrow_mut() = old.clone();
        if manual && old.is_empty() {
            self.push_notif(&tr("Téléchargements"), &tr("Tous les jeux sont à jour"));
        } else if fresh > 0 {
            self.push_notif(&tr("Téléchargements"), &format!("{fresh} {}", tr("mise(s) à jour disponible(s)")));
        }
        self.dl_refresh();
    }

    /// Un appid de mise à jour qui ne correspond plus à un jeu SteamCMD installé (désinstallé, y compris
    /// via le client Steam directement, hors de Hearth) ne doit pas rester proposé — notification,
    /// écran Téléchargements — jusqu'à la prochaine recherche programmée (jusqu'à 6 h).
    pub fn prune_updates(&self) {
        let known: std::collections::HashSet<String> =
            self.games.borrow().iter().filter(|g| self.is_scmd_game(&g.exe)).filter_map(|g| appid_of(&g.id).map(String::from)).collect();
        let had = self.updates.borrow().len();
        self.updates.borrow_mut().retain(|a| known.contains(a));
        self.prompted.borrow_mut().retain(|a| known.contains(a));
        if self.updates.borrow().len() != had {
            self.dl_refresh();
        }
    }

    /// Appelé chaque seconde : propose une mise à jour quand la console est libre (pas en jeu, pas dans un menu).
    pub fn maybe_prompt_update(&self) {
        if self.updates.borrow().is_empty() || !matches!(self.ui.get_zone(), 0 | 1) || !self.running.borrow().is_empty() {
            return;
        }
        if !wm::find_window(crate::MAIN_TITLE).is_some_and(|h| h == wm::foreground()) {
            return;
        }
        let busy = |a: &String| self.dl.borrow().iter().any(|d| d.appid == *a && matches!(d.state, DlState::Queued | DlState::Active));
        let Some(appid) = self.updates.borrow().iter().find(|a| !self.prompted.borrow().contains(*a) && !busy(a)).cloned() else { return };
        self.prompted.borrow_mut().insert(appid.clone());
        let gid = self.games.borrow().iter().position(|g| appid_of(&g.id) == Some(appid.as_str()) && self.is_scmd_game(&g.exe));
        if let Some(gid) = gid {
            self.update_menu(gid);
        }
    }

    /// Première recherche 90 s après le démarrage.
    pub fn schedule_updates() {
        slint::Timer::single_shot(Duration::from_secs(90), || with_shell(|s| s.check_updates(false)));
    }

    // --- Écran Téléchargements ---

    /// Reconstruit les lignes de l'écran et le badge de la barre du haut.
    pub fn dl_refresh(&self) {
        let dl = self.dl.borrow().clone();
        let busy = |a: &String| dl.iter().any(|d| d.appid == *a && matches!(d.state, DlState::Queued | DlState::Active));
        let outdated: Vec<String> = self.updates.borrow().iter().filter(|a| !busy(a)).cloned().collect();
        let mut rows: Vec<(DlRow, RowAct)> = vec![];
        let row = |name: String, status: String, pct: i32, kind: i32| DlRow { name: name.into(), status: status.into(), pct, kind, cancel: false };
        rows.push((row(tr("Rechercher les mises à jour"), String::new(), -1, 3), RowAct::Search));
        if outdated.len() > 1 {
            rows.push((row(format!("{} ({})", tr("Tout mettre à jour"), outdated.len()), String::new(), -1, 3), RowAct::UpdateAll));
        }
        if let Some(pct) = self.hearth_dl_pct() {
            rows.push((row("Hearth".into(), format!("{pct:.0} %"), pct as i32, 0), RowAct::Item("hearth-update".into())));
        }
        let (wu, wu_badge) = self.wu_rows();
        rows.extend(wu);
        for d in dl.iter().filter(|d| matches!(d.state, DlState::Active | DlState::Queued)) {
            let (status, pct) = if d.state == DlState::Active { (active_status(d), d.pct as i32) } else { (tr("En attente"), -1) };
            let mut r = row(d.name.clone(), status, pct, 0);
            r.cancel = true;
            rows.push((r, RowAct::Item(d.appid.clone())));
        }
        for a in &outdated {
            rows.push((row(self.name_of(a), tr("Mise à jour disponible"), -1, 1), RowAct::Outdated(a.clone())));
        }
        for d in dl.iter().filter(|d| matches!(d.state, DlState::Done | DlState::Failed(_))) {
            let status = match &d.state {
                DlState::Failed(e) => format!("{} : {e}", tr("échec")),
                _ => tr("Terminé"),
            };
            let kind = if matches!(d.state, DlState::Failed(_)) { 4 } else { 2 };
            rows.push((row(d.name.clone(), status, -1, kind), RowAct::Item(d.appid.clone())));
        }
        let badge = dl.iter().filter(|d| matches!(d.state, DlState::Active | DlState::Queued)).count() + outdated.len() + wu_badge;
        self.ui.set_dl_badge(badge as i32);
        self.ui.set_dl_done(dl.iter().any(|d| matches!(d.state, DlState::Done | DlState::Failed(_))));
        // Espace libre du disque où vont les jeux installés par Hearth.
        let root = steamcmd::dir().to_string_lossy().chars().take(3).collect::<String>().to_uppercase();
        let free = system::storage::drives().into_iter().find(|d| d.name.eq_ignore_ascii_case(&root)).map(|d| format!("{} {} {}", d.free / 1_000_000_000, tr("Go libres sur"), root.trim_end_matches('\\')));
        self.ui.set_dl_free(free.unwrap_or_default().into());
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
            RowAct::UpdateAll => {
                let all = self.updates.borrow().clone();
                let n = all.len();
                for a in all {
                    self.steam_queue(&format!("steam-{a}"), false);
                }
                // Une seule notification pour le lot (pas une par jeu).
                if self.scmd_user().is_some() {
                    self.push_notif(&tr("Téléchargements"), &tr("{n} mises à jour ajoutées à la file").replace("{n}", &n.to_string()));
                }
            }
            RowAct::Outdated(a) => self.steam_install(&format!("steam-{a}")),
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

/// Clé de l'identifiant SteamCMD dans settings.json : une par profil.
pub fn user_key() -> String {
    match std::env::var("HEARTH_PROFILE_ID").ok().filter(|p| p != "default" && !p.is_empty()) {
        Some(p) => format!("steamcmd_user_{p}"),
        None => "steamcmd_user".into(),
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
                steamcmd::cancel(self.dl_pid.load(Ordering::SeqCst));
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
        let Some(g) = self.games.borrow().iter().find(|g| g.id == id).cloned() else { return };
        let Some(opts) = opts else {
            self.push_notif(&tr("Options de lancement Steam"), &tr("Lecture impossible (réseau ?)"));
            return;
        };
        let root = if g.uri.is_none() { install_root(&g.exe) } else { None };
        let default_exe = opts.first().map(|o| o.exe.clone()).unwrap_or_default();
        let mut v: Vec<(String, crate::menus::Act)> = vec![];
        // Les options sans launcher d'abord.
        let mut sorted = opts.clone();
        sorted.sort_by_key(|o| !steamcmd::skips_launcher(o, &default_exe));
        for o in sorted {
            let skip = steamcmd::skips_launcher(&o, &default_exe);
            let mut label = if o.desc.is_empty() { o.exe.clone() } else { o.desc.clone() };
            if !o.args.is_empty() {
                label.push_str(&format!("  ({})", o.args));
            }
            if skip {
                label = format!("{} · {label}", tr("Sans launcher"));
            }
            // Autre exécutable : seulement pour un jeu lancé par son exécutable (pas par le client Steam).
            let other_exe = !o.exe.eq_ignore_ascii_case(&default_exe);
            let exe = match (&root, other_exe) {
                (Some(r), true) => Some(r.join(&o.exe).to_string_lossy().into_owned()),
                _ => None,
            };
            if other_exe && exe.is_none() && o.args.is_empty() {
                continue; // rien d'applicable via le client Steam
            }
            v.push((label, crate::menus::Act::LaunchOption(id.to_string(), o.args.clone(), exe)));
        }
        if v.is_empty() {
            self.push_notif(&tr("Options de lancement Steam"), &tr("Steam ne propose aucune option pour ce jeu"));
            return;
        }
        v.push((tr("Aucun argument"), crate::menus::Act::LaunchOption(id.to_string(), String::new(), root.as_ref().map(|_| g.exe.clone()))));
        v.push((tr("Annuler"), crate::menus::Act::Cancel));
        self.menu_show(format!("{} : {}", tr("Options de lancement Steam"), g.name), v);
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
