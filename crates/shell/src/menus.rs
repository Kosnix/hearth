//! Menus contextuels : options d'un jeu (modifier, cacher, désinstaller) et ajout de jeux.

use std::path::Path;
use std::process::Command;
use std::rc::Rc;

use slint::{SharedString, VecModel};

use crate::i18n::tr;
use crate::{prefs, scmd, Shell};

#[derive(Clone)]
pub enum Act {
    // Identifiant stable du jeu (`Game::id`), pas son index dans `self.games` : celui-ci peut changer
    // pendant qu'un menu reste ouvert (poll_installed() tourne toutes les 20 s en fond et peut
    // réordonner la liste si un autre jeu est installé/désinstallé par une boutique) — un index capturé
    // à l'ouverture du menu agirait alors sur le jeu qui s'y trouve maintenant, pas celui affiché.
    Launch(String),
    /// Jeu en cours fermé depuis l'accueil (forcé si une fermeture est déjà demandée).
    CloseGame(String),
    /// Installer un jeu possédé (sans nouvelle question : c'est déjà la confirmation).
    Install(String),
    /// Jeu Steam, disque choisi (`None` : celui de Hearth), place suffisante.
    InstallOn(String, String, bool, bool),
    /// Jeu Epic (clé de téléchargement, titre) : dossier des jeux choisi (`None` : celui de Hearth), place suffisante.
    EpicOn(String, String, Option<String>, bool),
    /// Suppression d'un profil, confirmée.
    ConfirmDeleteProfile(usize),
    /// Passage au bureau Windows, confirmé.
    Desktop,
    /// Désinstallation de Hearth, confirmée.
    UninstallHearth,
    Rename(String),
    Args(String),
    SteamOptions(String),
    /// Option de lancement Steam choisie : (jeu, arguments, exécutable éventuel).
    LaunchOption(String, String, Option<String>),
    /// Un argument d'une option de lancement Steam, ajouté ou retiré des arguments du jeu.
    LaunchArg(String, String),
    Reart(String),
    /// Menu « Visuels » d'un jeu, puis choix d'un visuel (`cover`, `hero`, `logo`) ou retour à l'automatique.
    Visuals(String),
    ArtKind(String, &'static str),
    ArtReset(String),
    Hide(String),
    Uninstall(String),
    ConfirmUninstall(String),
    AddGame,
    /// Steam Big Picture, sur la page d'un jeu (appid) ou sur la bibliothèque.
    BigPicture(Option<String>),
    ShowHidden,
    /// Jeu installé par SteamCMD : confié au client Steam.
    GiveToSteam(String),
    DeleteProfile(usize),
    ProfileRename(String),
    ProfileAvatar(String),
    SelfUpdate,
    ConnectStore(usize),
    ConfirmBtUnpair,
    OfferStore(Option<String>),
    OfferSort(i32),
    OfferFree,
    LibFilter(u8),
    Power(i32),
    CancelDlId(String),
    /// Programmes ouverts : actions sur un programme (pid racine ; jeu en cours : son identifiant).
    AppMenu(u32, Option<String>),
    AppShow(u32),
    AppClose(u32),
    /// Fermeture forcée (confirmée si un lanceur télécharge).
    AppKill(u32, bool),
    AppsCloseLaunchers,
    AppsBack,
    AppService,
    Cancel,
}

impl Shell {
    pub fn menu_show(&self, title: String, items: Vec<(String, Act)>) {
        let from = self.ui.get_zone();
        self.ui.set_menu_title(title.into());
        let labels: Vec<SharedString> = items.iter().map(|(l, _)| l.as_str().into()).collect();
        self.ui.set_menu_items(Rc::new(VecModel::from(labels)).into());
        self.ui.set_msel(0);
        if from != 9 {
            self.ui.set_menu_return(from);
        }
        *self.menu_acts.borrow_mut() = items.into_iter().map(|(_, a)| a).collect();
        self.ui.set_zone(9);
    }

    /// Options d'un jeu (bouton Options, clic droit).
    pub fn game_menu(&self, gid: usize) {
        let Some(g) = self.games.borrow().get(gid).cloned() else { return };
        let closing = self.game_closing(gid);
        let running = closing.is_some();
        let mut v: Vec<(String, Act)> = vec![];
        if g.install {
            v.push((tr("Installer"), Act::Install(g.id.clone())));
        } else {
            v.push((tr(if running { "Reprendre" } else { "Jouer" }), Act::Launch(g.id.clone())));
            // Fermer le jeu sans y retourner (deuxième demande : fermeture forcée).
            if let Some(c) = closing {
                v.push((tr(if c { "Forcer la fermeture" } else { "Fermer le jeu" }), Act::CloseGame(g.id.clone())));
            }
            v.push((tr("Modifier le nom"), Act::Rename(g.id.clone())));
            v.push((tr("Visuels"), Act::Visuals(g.id.clone())));
            let args = if g.user_args.trim().is_empty() { tr("Arguments de lancement") } else { format!("{} ({})", tr("Arguments de lancement"), g.user_args.trim()) };
            v.push((args, Act::Args(g.id.clone())));
            // Jeux Steam : options de lancement publiées par Steam (dont, souvent, « sans launcher »).
            if let Some(appid) = scmd::appid_of(&g.id) {
                v.push((tr("Options de lancement Steam"), Act::SteamOptions(g.id.clone())));
                // Lancement capricieux : le jeu se gère (lancer, vérifier, options) dans Big Picture.
                if crate::bigpic::steam_installed() {
                    v.push((tr("Ouvrir dans Steam Big Picture"), Act::BigPicture(Some(appid.to_string()))));
                }
            }
        }
        if self.is_scmd_game(&g.exe) && !running && stores::steamclient::available() {
            v.push((tr("Confier à Steam"), Act::GiveToSteam(g.id.clone())));
        }
        v.push((tr(if g.hidden { "Afficher" } else { "Cacher" }), Act::Hide(g.id.clone())));
        if !g.install && !running {
            v.push((tr(if g.store.is_empty() { "Retirer de Hearth" } else { "Désinstaller" }), Act::Uninstall(g.id.clone())));
        }
        v.push((tr("Annuler"), Act::Cancel));
        // Titre : nom, temps de jeu et dernière partie (jeu installé déjà lancé).
        let pt = crate::playtime::load();
        let key = crate::playtime_key(&g);
        let title = match crate::playtime::last_in(&pt, &key) {
            last if !g.install && last != "—" => format!("{}  ·  {}  ·  {} {last}", g.name, crate::playtime::played_in(&pt, &key), tr("dernière partie")),
            _ => g.name,
        };
        self.menu_show(title, v);
    }

    /// Index courant d'un jeu par son identifiant stable (peut avoir bougé, ou disparu, depuis
    /// l'ouverture du menu).
    pub fn gid_of(&self, id: &str) -> Option<usize> {
        self.games.borrow().iter().position(|g| g.id == id)
    }

    /// Menu du bouton « + » : ajouter un jeu, retrouver les jeux cachés.
    pub fn add_menu(&self) {
        let hidden = self.games.borrow().iter().filter(|g| g.hidden).count();
        let mut v = vec![(tr("Ajouter un jeu depuis ce PC"), Act::AddGame)];
        if hidden > 0 {
            v.push((format!("{} ({hidden})", tr("Jeux cachés")), Act::ShowHidden));
        }
        if crate::bigpic::steam_installed() {
            v.push(("Steam Big Picture".to_string(), Act::BigPicture(None)));
        }
        v.push((tr("Annuler"), Act::Cancel));
        self.menu_show(tr("Ajouter"), v);
    }

    pub fn menu_pick(&self, i: usize) {
        let Some(act) = self.menu_acts.borrow().get(i).cloned() else { return };
        let back = self.ui.get_menu_return();
        match act {
            Act::Cancel => self.ui.set_zone(back),
            Act::AppMenu(pid, game) => {
                self.apps_sel.set(self.ui.get_msel());
                self.app_menu(pid, game)
            }
            Act::AppShow(pid) => self.app_show(pid),
            Act::AppClose(pid) => self.app_close(pid),
            Act::AppKill(pid, ok) => self.app_kill(pid, ok),
            Act::AppsCloseLaunchers => self.apps_close_launchers(),
            Act::AppsBack => self.refresh_apps(),
            Act::AppService => {
                self.push_notif("DS4Windows", &tr("Utilisé par Hearth pour les manettes PlayStation et Nintendo"));
            }
            Act::CloseGame(id) => {
                self.ui.set_zone(back);
                if let Some(g) = self.gid_of(&id) {
                    let forced = self.game_closing(g) == Some(true);
                    self.close_game(g);
                    let name = self.games.borrow().get(g).map(|g| g.name.clone()).unwrap_or_default();
                    self.push_notif(&tr(if forced { "Forcer la fermeture" } else { "Fermer le jeu" }), &name);
                }
            }
            Act::Launch(id) => {
                let Some(g) = self.gid_of(&id) else { return };
                self.ui.set_zone(0);
                self.launch(g);
            }
            Act::Install(id) => {
                self.ui.set_zone(back);
                let game = self.games.borrow().iter().find(|g| g.id == id).cloned();
                if let Some(g) = game {
                    self.install_owned(&g);
                }
            }
            Act::EpicOn(key, title, base, fits) => {
                self.ui.set_zone(back);
                if fits {
                    self.epic_queue(&key, &title, base);
                } else {
                    self.push_notif(&title, &tr("Espace disque insuffisant : choisissez un autre disque ou libérez de la place"));
                }
            }
            Act::ConfirmDeleteProfile(i) => {
                self.ui.set_zone(back);
                self.profile_delete(i);
            }
            Act::UninstallHearth => {
                // Le superviseur rétablit le bureau Windows, arrête la console et supprime le programme.
                let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("hearth.exe")));
                if exe.is_some_and(|e| std::process::Command::new(e).args(["remove", "--yes"]).spawn().is_ok()) {
                    self.push_notif("Hearth", &tr("Désinstallation…"));
                } else {
                    self.push_notif("Hearth", &tr("Désinstallation impossible"));
                }
                self.ui.set_zone(back);
            }
            Act::Desktop => {
                wm::cursor::restore();
                std::process::exit(crate::EXIT_DESKTOP)
            }
            Act::InstallOn(id, lib, new, fits) => {
                self.ui.set_zone(back);
                self.steam_install_on(&id, lib, new, fits);
            }
            Act::Args(id) => {
                let Some(cur) = self.games.borrow().iter().find(|g| g.id == id).map(|g| g.user_args.clone()) else { return };
                *self.kb_args.borrow_mut() = Some(id);
                self.settings.kb_open_text(&cur);
                self.kb_refresh();
                self.ui.set_kbx(0);
                self.ui.set_kby(0);
                self.ui.set_kb_title(tr("Arguments de lancement").into());
                self.ui.set_zone(4);
            }
            Act::SteamOptions(id) => self.steam_launch_options(&id),
            Act::LaunchOption(id, args, exe) => {
                self.ui.set_zone(back);
                self.set_launch(&id, args, exe);
                self.push_notif(&tr("Arguments de lancement"), &tr("Option de lancement appliquée"));
            }
            Act::LaunchArg(id, arg) => self.toggle_launch_arg(&id, &arg),
            Act::Rename(id) => {
                let Some(name) = self.games.borrow().iter().find(|g| g.id == id).map(|g| g.name.clone()) else { return };
                *self.rename_id.borrow_mut() = Some(id);
                self.settings.kb_open_text(&name);
                self.kb_refresh();
                self.ui.set_kbx(0);
                self.ui.set_kby(0);
                self.ui.set_kb_title(tr("Nom du jeu").into());
                self.ui.set_zone(4);
            }
            Act::Reart(id) => {
                let Some(name) = self.games.borrow().iter().find(|g| g.id == id).map(|g| g.name.clone()) else { return };
                *self.identify_target.borrow_mut() = Some(id);
                self.run_identify(name);
                self.ui.set_zone(6);
            }
            Act::Visuals(id) => self.visuals_menu(&id, back),
            Act::ArtKind(id, kind) => self.art_grid(id, kind, back),
            Act::ArtReset(id) => self.art_reset_all(&id, back),
            Act::Hide(id) => {
                let Some((name, now_hidden)) = self.games.borrow().iter().find(|g| g.id == id).map(|g| (g.name.clone(), !g.hidden)) else { return };
                self.set_hidden(&id, now_hidden);
                self.ui.set_zone(back);
                self.push_notif(&tr(if now_hidden { "Jeu caché" } else { "Jeu affiché" }), &name);
            }
            Act::Uninstall(id) => {
                let Some(name) = self.games.borrow().iter().find(|g| g.id == id).map(|g| g.name.clone()) else { return };
                self.menu_show(format!("{} {name} ?", tr("Désinstaller")), vec![(tr("Confirmer"), Act::ConfirmUninstall(id)), (tr("Annuler"), Act::Cancel)]);
            }
            Act::ConfirmUninstall(id) => {
                self.ui.set_zone(back);
                if let Some(g) = self.gid_of(&id) {
                    self.uninstall(g);
                }
            }
            Act::AddGame => self.add_open(),
            Act::BigPicture(appid) => {
                self.ui.set_zone(back);
                self.bigpic_open(appid);
            }
            Act::ShowHidden => self.show_hidden(),
            Act::ProfileRename(id) => self.profile_rename_open(&id),
            Act::ProfileAvatar(id) => self.profile_avatar_open(&id),
            Act::DeleteProfile(i) => {
                // Toutes les données du profil disparaissent : confirmation d'abord.
                let name = crate::profiles::load().profiles.get(i).map(|p| p.name.clone()).unwrap_or_default();
                self.menu_show(
                    format!("{} {name} ?", tr("Supprimer le profil")),
                    vec![(tr("Supprimer (temps de jeu, comptes et réglages du profil)"), Act::ConfirmDeleteProfile(i)), (tr("Annuler"), Act::Cancel)],
                );
                self.ui.set_msel(1);
            }
            Act::ConnectStore(i) => {
                self.ui.set_zone(back);
                self.connect_store(i);
            }
            Act::SelfUpdate => {
                self.ui.set_zone(back);
                self.hearth_update_install();
            }
            Act::GiveToSteam(id) => {
                self.ui.set_zone(back);
                self.give_to_steam(&id);
            }
            Act::OfferStore(f) => self.set_offer_store_filter(f),
            Act::OfferSort(s) => self.set_offer_sort(s),
            Act::OfferFree => {
                self.offer_free.set(!self.offer_free.get());
                self.reveal_offers();
                self.open_offer_filters();
            }
            Act::LibFilter(f) => self.set_lib_filter(f),
            Act::Power(a) => {
                self.ui.set_zone(back);
                crate::power_do(a);
            }
            Act::CancelDlId(id) => {
                self.ui.set_zone(back);
                self.dl_cancel_id(&id);
            }
            Act::ConfirmBtUnpair => {
                self.ui.set_zone(back);
                if let Some((id, name)) = self.bt_unpair_id.borrow_mut().take() {
                    self.bt_unpair_do(id, name);
                }
            }
        }
    }

    fn set_override(&self, id: &str, f: impl FnOnce(&mut prefs::Override)) {
        let mut m = self.overrides.borrow_mut();
        f(m.entry(id.to_string()).or_default());
        prefs::save(&m);
    }

    pub fn set_hidden(&self, id: &str, hidden: bool) {
        self.set_override(id, |o| o.hidden = hidden);
        if let Some(g) = self.games.borrow_mut().iter_mut().find(|g| g.id == id) {
            g.hidden = hidden;
        }
        self.rebuild();
    }

    /// Arguments (et éventuellement autre exécutable) de lancement d'un jeu, enregistrés par jeu.
    pub fn set_launch(&self, id: &str, args: String, exe: Option<String>) {
        let args = args.trim().to_string();
        let exe_set = exe.is_some();
        self.set_override(id, |o| {
            o.args = Some(args.clone()).filter(|a| !a.is_empty());
            if exe_set {
                o.exe = exe.clone();
            }
            o.launch_checked = true;
        });
        if let Some(g) = self.games.borrow_mut().iter_mut().find(|g| g.id == id) {
            g.user_args = args;
            if exe_set {
                g.exe_override = exe;
            }
        }
    }

    pub fn rename_game(&self, id: &str, name: &str) {
        if name.is_empty() {
            return;
        }
        self.set_override(id, |o| o.name = Some(name.to_string()));
        if let Some(g) = self.games.borrow_mut().iter_mut().find(|g| g.id == id) {
            g.name = name.to_string();
        }
        self.rebuild();
    }

    pub(crate) fn uninstall(&self, gid: usize) {
        let Some(g) = self.games.borrow().get(gid).cloned() else { return };
        if g.store.is_empty() {
            // Jeu ajouté à la main : on le retire seulement de Hearth, ses fichiers restent.
            self.games.borrow_mut().remove(gid);
            // Tout index de tuile capturé ailleurs (jeu encapsulé en cours, jeu de boutique suivi,
            // guide ouvert, splash) doit être décalé pareil, sinon il pointe sur le jeu suivant dans
            // la liste après la suppression.
            for r in self.running.borrow_mut().iter_mut() {
                if r.tile > gid {
                    r.tile -= 1;
                }
            }
            if let Some(e) = self.ext_game.borrow_mut().as_mut() {
                if e.tile > gid {
                    e.tile -= 1;
                }
            }
            if let Some((t, t0)) = self.ext_pending.get().filter(|(t, _)| *t > gid) {
                self.ext_pending.set(Some((t - 1, t0)));
            }
            if self.guide_tile.get() > gid {
                self.guide_tile.set(self.guide_tile.get() - 1);
            }
            if self.splash_tile.get().is_some_and(|t| t > gid) {
                self.splash_tile.set(self.splash_tile.get().map(|t| t - 1));
            }
            self.save_games();
            self.rebuild();
            self.push_notif(&tr("Jeu retiré"), &g.name);
            return;
        }
        if std::path::Path::new(&g.exe) == stores::epiccmd::exe() {
            let app = g.id.strip_prefix("epic-").unwrap_or_default().to_string();
            // Même précaution que pour SteamCMD : ne pas désinstaller pendant qu'un téléchargement
            // actif pour ce même jeu écrit encore dans son dossier.
            let had_active_dl = self.dl.borrow().iter().any(|d| d.appid == format!("epic:{app}") && matches!(d.state, scmd::DlState::Active));
            if had_active_dl {
                stores::epiccmd::cancel(self.dl_pid.load(std::sync::atomic::Ordering::SeqCst));
            }
            self.push_notif(&g.name, &tr("Désinstallation en cours…"));
            std::thread::spawn(move || {
                // Hors du thread UI : laisse le temps à l'annulation de libérer ses fichiers sans geler l'interface.
                if had_active_dl {
                    std::thread::sleep(std::time::Duration::from_millis(300));
                }
                let ok = stores::epiccmd::uninstall(&app);
                let _ = slint::invoke_from_event_loop(move || {
                    crate::with_shell(|s| {
                        s.push_notif("Epic", &tr(if ok { "Jeu désinstallé" } else { "Désinstallation impossible" }));
                        s.poll_installed();
                    })
                });
            });
            return;
        }
        if self.is_scmd_game(&g.exe) {
            let appid = g.id.strip_prefix("steam-").map(String::from);
            // Un téléchargement/mise à jour de ce jeu encore actif écrirait pendant qu'on supprime ses
            // fichiers (dossier recréé en partie juste après, manifeste corrompu) : on l'arrête d'abord.
            self.push_notif(&g.name, &tr("Désinstallation en cours…"));
            let name = g.name.clone();
            std::thread::spawn(move || {
                // Hors du thread UI : la suppression des fichiers ne doit pas geler l'interface.
                let ok = appid.as_deref().is_some_and(stores::steamcmd::uninstall);
                let _ = slint::invoke_from_event_loop(move || {
                    crate::with_shell(|s| {
                        s.push_notif(&name, &tr(if ok { "Jeu désinstallé" } else { "Désinstallation impossible" }));
                        s.poll_installed();
                        s.dl_refresh();
                    })
                });
            });
            return;
        }
        let started = match g.store.as_str() {
            "Steam" =>g.id.strip_prefix("steam-").is_some_and(|id| { system::open_uri(&format!("steam://uninstall/{id}")); true }),
            "GOG" => {
                let exe = Path::new(&g.exe);
                let found = exe.ancestors().skip(1).take(3).find_map(|d| {
                    std::fs::read_dir(d).ok()?.flatten().map(|e| e.path()).find(|p| {
                        let n = p.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default();
                        n.starts_with("unins") && n.ends_with(".exe")
                    })
                });
                found.is_some_and(|u| Command::new(u).arg("/SILENT").spawn().is_ok())
            }
            _ => {
                system::open_uri("com.epicgames.launcher://store/library");
                false
            }
        };
        let msg = if started { tr("Désinstallation lancée (à valider dans le client si besoin)") } else { tr("Désinstallez ce jeu depuis le client de sa boutique") };
        self.push_notif(&g.name, &msg);
    }

    fn show_hidden(&self) {
        let hidden: Vec<(String, String, String)> = self.games.borrow().iter().filter(|g| g.hidden).map(|g| (g.id.clone(), g.name.clone(), g.store.clone())).collect();
        if hidden.is_empty() {
            self.ui.set_zone(0);
            return;
        }
        self.pick_hidden(hidden);
    }
}
