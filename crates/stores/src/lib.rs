//! Connecteurs de boutiques : bibliothèque installée (lecture locale), visuels, catalogue « à la une ».
//! Visuels mis en cache dans `%LOCALAPPDATA%\Hearth\assets\<id>\{cover,hero,logo}.<ext>`.

mod art;
mod import;
pub use import::{steam_shortcuts, Found};
mod epic;
pub mod epiccmd;
mod gog;
mod http;
mod reg;
mod steam;
pub mod steamcmd;
pub mod steamclient;
pub mod ds4w;

pub mod account;
pub mod qr;

pub use art::{asset, asset_dir, clear_art, ensure_art_for, fetch_first, fetch_thumb, purge_offers, reset_art, save_art, search_sgdb, set_art_file, set_art_url, sgdb_choices, user_art, ArtChoice};

/// Façon de lancer un jeu.
#[derive(Clone, Debug)]
pub enum Launch {
    /// Exécutable direct : le gestionnaire de fenêtres peut l'encapsuler.
    Exe { path: String, args: Vec<String> },
    /// Lancement par le client de la boutique (`steam://…`) : pas d'encapsulation.
    Uri(String),
}

/// URLs candidates des visuels, essayées dans l'ordre.
#[derive(Clone, Debug, Default)]
pub struct Art {
    pub cover: Vec<String>,
    pub hero: Vec<String>,
    pub logo: Vec<String>,
}

/// Jeu installé.
#[derive(Clone, Debug)]
pub struct Game {
    /// Identifiant stable, aussi nom du dossier de visuels (`steam-440`, `gog-123`…).
    pub id: String,
    pub store: &'static str,
    pub title: String,
    pub launch: Launch,
    pub art: Art,
}


/// Jeu proposé par le catalogue d'une boutique.
#[derive(Clone, Debug, Default)]
pub struct Offer {
    pub title: String,
    /// Prix affiché (« 19,99 € », « -50 % 9,99 € », « Gratuit »).
    pub price: String,
    /// Prix final en centimes, pour comparer les boutiques.
    pub cents: Option<i64>,
    /// Boutique(s) qui le proposent (« Steam », « Steam · GOG »).
    pub store: String,
    /// URLs d'images candidates (jaquette), essayées dans l'ordre.
    pub images: Vec<String>,
    /// Visuels larges (héros), si la boutique en fournit.
    pub heroes: Vec<String>,
    /// Page de la boutique (encodée en QR code pour l'achat sur téléphone).
    pub url: String,
    /// Description et genres/date, quand la boutique les donne dans ses listes.
    pub desc: String,
    pub meta: String,
    /// Une entrée par boutique qui le propose (renseigné par la fusion), la moins chère d'abord.
    pub deals: Vec<Deal>,
}

/// Prix d'un jeu dans une boutique donnée.
#[derive(Clone, Debug, Default)]
pub struct Deal {
    pub store: String,
    pub price: String,
    pub cents: Option<i64>,
    pub url: String,
}

/// Fiche détaillée d'un jeu (récupérée à la demande).
#[derive(Clone, Debug, Default)]
pub struct Details {
    pub desc: String,
    pub meta: String,
    pub shots: Vec<String>,
    /// Mêmes captures en pleine taille (visionneuse plein écran), dans le même ordre.
    pub shots_full: Vec<String>,
}

pub trait Store: Send + Sync {
    fn name(&self) -> &'static str;
    /// Le client de la boutique est-il installé ?
    fn detected(&self) -> bool;
    fn installed(&self) -> Vec<Game>;
    /// Sélection mise en avant (réseau, bloquant), au plus `limit` entrées.
    fn featured(&self, limit: usize) -> Vec<Offer>;
    /// Recherche dans le catalogue (réseau, bloquant), au plus `limit` entrées.
    fn search(&self, query: &str, limit: usize) -> Vec<Offer>;
}

pub fn all() -> Vec<Box<dyn Store>> {
    vec![Box::new(steam::Steam), Box::new(epic::Epic), Box::new(gog::Gog)]
}

/// Tous les jeux installés, toutes boutiques confondues.
pub fn installed() -> Vec<Game> {
    all().iter().flat_map(|s| s.installed()).collect()
}

fn norm(title: &str) -> String {
    let mut t = title.to_lowercase();
    for w in ["standard edition", "deluxe edition", "ultimate edition", "gold edition", "complete edition", "definitive edition", "game of the year edition", "goty edition", "digital edition"] {
        t = t.replace(w, "");
    }
    t.chars().filter(|c| c.is_alphanumeric()).collect()
}

/// Fusionne les listes de plusieurs boutiques : alternance des sources, un seul résultat par jeu
/// (même titre) avec le détail du prix dans chaque boutique, la moins chère en premier.
fn merge(lists: Vec<Vec<Offer>>) -> Vec<Offer> {
    let mut out: Vec<Offer> = vec![];
    let mut keys: Vec<String> = vec![];
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    for i in 0..longest {
        for list in &lists {
            let Some(o) = list.get(i) else { continue };
            let deal = Deal { store: o.store.clone(), price: o.price.clone(), cents: o.cents, url: o.url.clone() };
            let k = norm(&o.title);
            match keys.iter().position(|x| *x == k) {
                Some(p) => {
                    let e = &mut out[p];
                    if e.deals.iter().any(|d| d.store == deal.store) {
                        continue;
                    }
                    e.deals.push(deal);
                    if e.heroes.is_empty() {
                        e.heroes = o.heroes.clone();
                    }
                    if e.desc.is_empty() {
                        e.desc = o.desc.clone();
                    }
                    if e.meta.is_empty() {
                        e.meta = o.meta.clone();
                    }
                }
                None => {
                    keys.push(k);
                    let mut e = o.clone();
                    e.deals = vec![deal];
                    out.push(e);
                }
            }
        }
    }
    for e in &mut out {
        e.deals.sort_by_key(|d| d.cents.unwrap_or(i64::MAX));
        if let Some(d) = e.deals.first() {
            e.price = d.price.clone();
            e.cents = d.cents;
            e.url = d.url.clone();
        }
        e.store = e.deals.iter().map(|d| d.store.as_str()).collect::<Vec<_>>().join(" · ");
    }
    out
}

/// Fiche détaillée : description, genres, captures (Steam à la demande ; sinon ce que la liste donnait).
pub fn details(o: &Offer) -> Details {
    let mut d = Details { desc: o.desc.clone(), meta: o.meta.clone(), shots: vec![], shots_full: vec![] };
    for deal in &o.deals {
        if let Some(id) = deal.url.strip_prefix("https://store.steampowered.com/app/") {
            steam::details(id.trim_end_matches('/'), &mut d);
        }
    }
    d
}

/// Visuels Steam d'un jeu par son appid.
pub fn steam_art(appid: &str) -> Art {
    steam::art(appid)
}

/// Un compte Steam/Epic relié, ou le client GOG détecté (GOG n'a pas de compte dans Hearth : sa bibliothèque est locale).
pub fn connected(name: &str) -> bool {
    if name == "GOG" {
        all().iter().any(|s| s.name() == "GOG" && s.detected())
    } else {
        account::session(name).is_some()
    }
}

/// Au moins une boutique est reliée (sinon la Boutique n'a rien à montrer : ce n'est pas une panne réseau).
pub fn any_connected() -> bool {
    all().iter().any(|s| connected(s.name()))
}

fn collect_from(stores: &[Box<dyn Store>], f: impl Fn(&dyn Store) -> Vec<Offer> + Sync) -> Vec<Offer> {
    let lists = std::thread::scope(|sc| {
        let hs: Vec<_> = stores.iter().map(|s| sc.spawn(|| f(s.as_ref()))).collect();
        hs.into_iter().map(|h| h.join().unwrap_or_default()).collect::<Vec<_>>()
    });
    merge(lists)
}

fn collect(f: impl Fn(&dyn Store) -> Vec<Offer> + Sync) -> Vec<Offer> {
    collect_from(&all(), f)
}

/// Catalogue unifié « à la une » : seulement les boutiques reliées (écran Boutique — sans ça, GOG, qui a un
/// catalogue public sans compte, apparaissait même non connecté, alors qu'on ne peut rien y acheter/installer).
/// `limit` : au plus ce nombre d'entrées par boutique (« Voir plus » l'augmente et relit tout, GOG a un vrai
/// catalogue paginé ; Steam/Epic ont une liste déjà bornée côté serveur, donc finissent par ne plus grandir).
pub fn catalog(limit: usize) -> Vec<Offer> {
    let stores: Vec<Box<dyn Store>> = all().into_iter().filter(|s| connected(s.name())).collect();
    collect_from(&stores, |s| s.featured(limit))
}

/// Recherche dans les boutiques reliées (écran Boutique).
pub fn search(query: &str, limit: usize) -> Vec<Offer> {
    let stores: Vec<Box<dyn Store>> = all().into_iter().filter(|s| connected(s.name())).collect();
    collect_from(&stores, |s| s.search(query, limit))
}

/// Recherche dans toutes les boutiques, reliées ou non (identification d'un jeu local, visuels manquants :
/// les catalogues publics n'ont pas besoin d'un compte, et on n'achète rien ici).
pub fn search_any(query: &str) -> Vec<Offer> {
    collect(|s| s.search(query, 24))
}

/// Téléchargement HTTPS simple (bloquant).
pub fn download(url: &str) -> Option<Vec<u8>> {
    http::get(url, &[])
}

/// Téléchargement avec progression (octets reçus, total si connu) — pour un gros fichier (installateur)
/// qu'on veut montrer à l'écran pendant qu'il avance.
pub fn download_with_progress(url: &str, on_progress: impl FnMut(u64, Option<u64>)) -> Option<Vec<u8>> {
    http::get_with_progress(url, &[], on_progress)
}

pub use steam::{client_shutdown as steam_client_shutdown, client_start as steam_client_start, client_user as steam_client_user};
pub use steam::{applaunch as steam_applaunch, console_log_len as steam_log_len, launch_prompt as steam_launch_prompt, running_appid as steam_running_appid};
pub use steam::{disable_overlay as steam_disable_overlay, restore_overlay as steam_restore_overlay};

/// Visuels d'un jeu sans visuel connu (ajouté à la main…) : recherche par titre sur Steam.
pub fn resolve_art(title: &str) -> Option<Art> {
    let offers = steam::Steam.search(title, 24);
    let n = norm(title);
    let pick = offers.iter().find(|o| norm(&o.title) == n).or_else(|| offers.iter().find(|o| norm(&o.title).starts_with(&n) || n.starts_with(&norm(&o.title))))?;
    let id = pick.url.trim_end_matches('/').rsplit('/').next()?.to_string();
    Some(steam::art(&id))
}

static LANG: std::sync::Mutex<String> = std::sync::Mutex::new(String::new());

/// Langue de l'interface (« fr », « en »…) : descriptions et recherches des boutiques dans cette langue
/// (la région de prix, elle, reste la France).
pub fn set_lang(code: &str) {
    *LANG.lock().unwrap_or_else(|e| e.into_inner()) = code.to_string();
}

fn lang() -> String {
    let l = LANG.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if l.is_empty() { "fr".into() } else { l }
}

/// Paramètre `l=` des API Steam.
pub(crate) fn steam_lang() -> &'static str {
    match lang().as_str() {
        "fr" => "french",
        "zh" => "schinese",
        "es" => "spanish",
        "ar" => "arabic",
        "pt" => "brazilian",
        "ru" => "russian",
        _ => "english",
    }
}

/// Locale des API Epic et GOG (`fr`, `en-US`…).
pub(crate) fn locale() -> &'static str {
    match lang().as_str() {
        "fr" => "fr-FR",
        "zh" => "zh-Hans",
        "es" => "es-ES",
        "ar" => "ar",
        "pt" => "pt-BR",
        "ru" => "ru-RU",
        _ => "en-US",
    }
}

/// Écrit `path` via un fichier temporaire puis un renommage (atomique sur NTFS) : une coupure pendant
/// l'écriture laisse l'ancien contenu intact au lieu d'un fichier tronqué (connexions, bibliothèque perdues).
pub fn write_atomic(path: &std::path::Path, data: &[u8]) {
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, data).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

/// Dossier de données de Hearth (`%LOCALAPPDATA%\Hearth`).
pub fn base_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("Hearth")
}

/// Dossier du profil actif (comptes, liste de jeux, temps de jeu, personnalisations) ; `HEARTH_PROFILE_DIR` est fixé au démarrage.
pub fn profile_dir() -> std::path::PathBuf {
    std::env::var_os("HEARTH_PROFILE_DIR").map(std::path::PathBuf::from).unwrap_or_else(base_dir)
}

/// Titre normalisé pour comparer deux catalogues (sans casse, ponctuation ni mention d'édition).
pub fn norm_title(title: &str) -> String {
    norm(title)
}


/// JSON d'une API publique GitHub (en-têtes requis par l'API).
pub fn fetch_json(url: &str) -> Option<serde_json::Value> {
    http::get_json(url, &[("User-Agent", "Hearth"), ("Accept", "application/vnd.github+json")])
}

/// Empreinte SHA-256 (hexadécimal minuscule), pour vérifier un fichier téléchargé.
/// Lanceur Epic Games ou GOG Galaxy installé, où qu'il soit (registre de Windows), pour démarrer
/// avant un jeu qui en a besoin.
pub fn launcher_exe(store: &str) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    let p = match store {
        // Commande associée aux liens com.epicgames.launcher:// : « "C:\…\EpicGamesLauncher.exe" %1 ».
        "Epic Games" => reg::string(HKEY_LOCAL_MACHINE, r"SOFTWARE\Classes\com.epicgames.launcher\shell\open\command", "")
            .and_then(|c| c.split('"').nth(1).map(std::path::PathBuf::from)),
        "GOG" => reg::string(HKEY_LOCAL_MACHINE, r"SOFTWARE\WOW6432Node\GOG.com\GalaxyClient\paths", "client").map(|d| std::path::PathBuf::from(d).join("GalaxyClient.exe")),
        _ => None,
    };
    p.filter(|p| p.is_file())
}
pub fn sha256_hex(data: &[u8]) -> Option<String> {
    use windows::Win32::Security::Cryptography::{BCryptHash, BCRYPT_SHA256_ALG_HANDLE};
    let mut out = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) }.is_ok().then(|| out.iter().map(|b| format!("{b:02x}")).collect())
}
