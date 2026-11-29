//! Visuels d'un jeu choisis un par un (jaquette, fond, logo) : grille d'images SteamGridDB, image
//! personnelle, ou retour au choix automatique (fait au départ, sans rien demander).

use std::path::Path;
use std::rc::Rc;

use slint::VecModel;

use crate::addflow::PickMode;
use crate::i18n::tr;
use crate::menus::Act;
use crate::{with_shell, PickItem, Shell};

/// Visuel en cours de choix : jeu, type, zone d'où le menu des visuels a été ouvert, images proposées.
pub struct ArtPick {
    pub id: String,
    pub kind: &'static str,
    pub back: i32,
    pub urls: Vec<String>,
    /// Sélecteur de fichiers ouvert pour une image personnelle.
    pub browsing: bool,
}

fn kind_label(kind: &str) -> String {
    tr(match kind {
        "cover" => "Jaquette",
        "hero" => "Fond",
        _ => "Logo",
    })
}

fn tile(label: &str, sub: &str, glyph: &str) -> PickItem {
    PickItem { label: label.into(), sub: sub.into(), glyph: glyph.into(), art: Default::default() }
}

fn sgdb_key() -> Option<String> {
    crate::i18n::pref("steamgriddb_key").or_else(|| std::env::var("HEARTH_SGDB_KEY").ok()).filter(|k| !k.trim().is_empty())
}

impl Shell {
    /// Menu « Visuels » d'un jeu : un visuel à la fois, ou tout à la fois.
    pub fn visuals_menu(&self, id: &str, back: i32) {
        let Some(name) = self.games.borrow().iter().find(|g| g.id == id).map(|g| g.name.clone()) else { return };
        self.ui.set_zone(back);
        let mut v: Vec<(String, Act)> = ["cover", "hero", "logo"]
            .into_iter()
            .map(|k| {
                let state = tr(if stores::user_art(id, k) { "personnalisé" } else { "automatique" });
                (format!("{} ({state})", kind_label(k)), Act::ArtKind(id.to_string(), k))
            })
            .collect();
        v.push((tr("Rechercher le jeu (tous les visuels)"), Act::Reart(id.to_string())));
        v.push((tr("Tout remettre en automatique"), Act::ArtReset(id.to_string())));
        v.push((tr("Annuler"), Act::Cancel));
        self.menu_show(format!("{} — {name}", tr("Visuels")), v);
    }

    /// Grille de choix d'un visuel : image personnelle, automatique, puis les images de SteamGridDB.
    pub fn art_grid(&self, id: String, kind: &'static str, back: i32) {
        let Some(title) = self.games.borrow().iter().find(|g| g.id == id).map(|g| g.name.clone()) else { return };
        *self.pick_mode.borrow_mut() = PickMode::Art;
        *self.art_pick.borrow_mut() = Some(ArtPick { id: id.clone(), kind, back, urls: vec![], browsing: false });
        let gen = self.pick_gen.get() + 1;
        self.pick_gen.set(gen);
        self.ui.set_pick_grid(match kind {
            "cover" => 1,
            "hero" => 2,
            _ => 3,
        });
        self.ui.set_pick_title(format!("{} — {title}", kind_label(kind)).into());
        let key = sgdb_key();
        self.ui.set_pick_hint(tr(if key.is_some() { "Recherche sur SteamGridDB…" } else { "Plus de choix avec une clé SteamGridDB (Réglages > Comptes)" }).into());
        self.ui.set_psel(0);
        self.ui.set_pick_items(Rc::new(VecModel::from(Self::art_base_items())).into());
        self.ui.set_zone(6);
        let Some(key) = key else { return };
        let (w, h) = match kind {
            "cover" => (300, 450),
            "hero" => (740, 240),
            _ => (560, 220),
        };
        std::thread::spawn(move || {
            let found = stores::sgdb_choices(&id, &title, kind, key.trim());
            let choices = found.as_ref().map(|v| v.as_slice()).unwrap_or_default();
            // Miniatures téléchargées à quatre en parallèle, décodées hors du fil de l'interface.
            let thumbs: Vec<Option<crate::imgload::Buf>> = std::thread::scope(|sc| {
                let chunks: Vec<_> = choices
                    .chunks(choices.len().div_ceil(4).max(1))
                    .map(|c| sc.spawn(move || c.iter().map(|ch| stores::fetch_thumb(&ch.thumb).and_then(|p| crate::imgload::decode(&p, w * 2, h * 2))).collect::<Vec<_>>()))
                    .collect();
                chunks.into_iter().flat_map(|j| j.join().unwrap_or_default()).collect()
            });
            let ok = found.is_ok();
            let urls: Vec<String> = choices.iter().map(|c| c.url.clone()).collect();
            let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.art_grid_ready(gen, ok, urls, thumbs)));
        });
    }

    fn art_base_items() -> Vec<PickItem> {
        vec![tile(&tr("Image personnelle"), &tr("PNG ou JPEG, sur ce PC ou une clé USB"), "\u{E8B9}"), tile(&tr("Automatique"), "", "\u{E895}")]
    }

    fn art_grid_ready(&self, gen: u32, ok: bool, urls: Vec<String>, thumbs: Vec<Option<crate::imgload::Buf>>) {
        if self.pick_gen.get() != gen || !matches!(*self.pick_mode.borrow(), PickMode::Art) {
            return;
        }
        let mut items = Self::art_base_items();
        let mut kept = vec![];
        for (u, t) in urls.into_iter().zip(thumbs) {
            if let Some(b) = t {
                let mut it = tile("", "", "");
                it.art = crate::imgload::image(&b);
                items.push(it);
                kept.push(u);
            }
        }
        let hint = if !ok {
            tr("SteamGridDB injoignable (réseau ?)")
        } else if kept.is_empty() {
            tr("Aucune image sur SteamGridDB pour ce jeu")
        } else {
            format!("{} {}", kept.len(), tr("images proposées par SteamGridDB"))
        };
        self.ui.set_pick_hint(hint.into());
        if let Some(p) = self.art_pick.borrow_mut().as_mut() {
            p.urls = kept;
        }
        let sel = self.ui.get_psel();
        self.ui.set_pick_items(Rc::new(VecModel::from(items)).into());
        self.ui.set_psel(sel);
    }

    /// Choix dans la grille.
    pub fn art_grid_pick(&self, i: usize) {
        let Some((id, kind, url)) = self.art_pick.borrow().as_ref().map(|p| (p.id.clone(), p.kind, i.checked_sub(2).and_then(|j| p.urls.get(j).cloned()))) else { return };
        match i {
            0 => {
                if let Some(p) = self.art_pick.borrow_mut().as_mut() {
                    p.browsing = true;
                }
                self.ui.set_pick_grid(0);
                self.show_browse(None);
            }
            1 => {
                stores::reset_art(&id, Some(kind));
                self.reload_art(&id);
                self.art_auto(&id);
                self.art_done(&tr("Visuel automatique rétabli"));
            }
            _ => {
                let Some(url) = url else { return };
                std::thread::spawn(move || {
                    let ok = stores::set_art_url(&id, kind, &url);
                    let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.art_saved(&id, ok)));
                });
                self.art_done(&tr("Téléchargement du nouveau visuel…"));
            }
        }
    }

    /// Image personnelle choisie dans le sélecteur de fichiers.
    pub fn art_file_pick(&self, path: &Path) {
        let Some((id, kind)) = self.art_pick.borrow().as_ref().map(|p| (p.id.clone(), p.kind)) else { return };
        let ok = stores::set_art_file(&id, kind, path);
        self.art_saved(&id, ok);
        self.art_done("");
    }

    fn art_saved(&self, id: &str, ok: bool) {
        if ok {
            self.reload_art(id);
            self.push_notif(&tr("Visuels"), &tr("Visuel mis à jour"));
        } else {
            self.push_notif(&tr("Visuels"), &tr("Image illisible ou téléchargement impossible"));
        }
    }

    /// Fin du choix : retour au menu des visuels du jeu.
    fn art_done(&self, notif: &str) {
        let Some(p) = self.art_pick.borrow_mut().take() else { return };
        self.ui.set_pick_grid(0);
        if !notif.is_empty() {
            self.push_notif(&tr("Visuels"), notif);
        }
        self.visuals_menu(&p.id, p.back);
    }

    /// Retour (bouton B) dans la grille ou dans le sélecteur de fichiers de l'image personnelle.
    pub fn art_back(&self) {
        let Some((id, kind, back, browsing)) = self.art_pick.borrow().as_ref().map(|p| (p.id.clone(), p.kind, p.back, p.browsing)) else { return };
        if browsing {
            self.art_grid(id, kind, back);
        } else {
            self.art_done("");
        }
    }

    /// Un autre sélecteur s'ouvre (ajout de jeu, jeux cachés, sons…) : plus de choix de visuel en cours.
    pub fn art_clear(&self) {
        *self.art_pick.borrow_mut() = None;
        self.ui.set_pick_grid(0);
    }

    pub fn art_browsing(&self) -> bool {
        self.art_pick.borrow().as_ref().is_some_and(|p| p.browsing)
    }

    /// Tous les visuels du jeu remis en automatique.
    pub fn art_reset_all(&self, id: &str, back: i32) {
        stores::reset_art(id, None);
        self.reload_art(id);
        self.art_auto(id);
        self.push_notif(&tr("Visuels"), &tr("Visuels automatiques rétablis"));
        self.visuals_menu(id, back);
    }

    /// Retélécharge les visuels automatiques manquants d'un seul jeu (boutique, catalogue ou SteamGridDB).
    fn art_auto(&self, id: &str) {
        let Some(title) = self.games.borrow().iter().find(|g| g.id == id).map(|g| g.name.clone()) else { return };
        let owned = self.owned.borrow().iter().find(|(_, oid)| oid == id).map(|(o, _)| stores::account::owned_art(o));
        let id = id.to_string();
        std::thread::spawn(move || {
            let art = owned.or_else(|| stores::installed().into_iter().find(|g| g.id == id).map(|g| g.art)).or_else(|| stores::resolve_art(&title)).unwrap_or_default();
            stores::ensure_art_for(&id, &title, &art, sgdb_key().as_deref());
            let _ = slint::invoke_from_event_loop(move || with_shell(|s| s.reload_art(&id)));
        });
    }
}
