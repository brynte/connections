//! Fyrklang: ett ordspel där sexton ord ska delas upp i fyra grupper om fyra.
//! Gåtorna läggs in för hand på /admin och sparas i en JSON-fil.

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use axum::response::sse::{Event, KeepAlive, Sse};
use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{Html, IntoResponse, Response},
    routing::{get, post, put},
};
use chrono::NaiveDate;
use rand::{Rng, seq::SliceRandom};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, broadcast};
use tokio_stream::{StreamExt, wrappers::BroadcastStream};

const SESSION_TTL: Duration = Duration::from_secs(30 * 24 * 3600);
const COOKIE: &str = "fk_admin";
const MAX_MISTAKES: u8 = 4;

#[derive(Clone, Serialize, Deserialize)]
struct Group {
    name: String,
    /// 1 (lättast) till 4 (svårast); styr färgen.
    level: u8,
    words: Vec<String>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Puzzle {
    id: u64,
    /// Utan datum är gåtan ett utkast som bara admin ser.
    date: Option<NaiveDate>,
    #[serde(default)]
    title: String,
    /// Obegränsat antal misstag i stället för fyra.
    #[serde(default)]
    unlimited: bool,
    /// Visa Ge upp-knappen när försöken är obegränsade.
    #[serde(default = "yes")]
    give_up: bool,
    /// Nivåerna i den ordning grupperna visas när spelet är slut;
    /// `None` = svårighetsordning (1–4).
    #[serde(default)]
    reveal_order: Option<Vec<u8>>,
    /// Visa grupperna i den ordning spelaren hittade dem i stället.
    #[serde(default)]
    reveal_found: bool,
    groups: Vec<Group>,
}

fn yes() -> bool {
    true
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    next_id: u64,
    puzzles: Vec<Puzzle>,
}

struct AppState {
    store: Mutex<Store>,
    path: PathBuf,
    password: String,
    secure_cookie: bool,
    sessions: Mutex<HashMap<String, Instant>>,
    login_gate: Mutex<()>,
    log_path: PathBuf,
    log: Mutex<Vec<LogEntry>>,
    live: broadcast::Sender<LogEntry>,
}

/// En rad i gissningsloggen: en gissning eller ett avslutat spel.
#[derive(Clone, Serialize, Deserialize)]
struct LogEntry {
    t: String,
    puzzle: u64,
    /// Slumpat id som webbläsaren skapar; inga namn eller adresser sparas.
    player: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    words: Option<Vec<String>>,
    /// correct, one_away, wrong – eller won, lost, gave_up när spelet tar slut.
    result: String,
}

type S = Arc<AppState>;
type ApiResult<T> = Result<T, (StatusCode, String)>;

fn bad(msg: impl Into<String>) -> (StatusCode, String) {
    (StatusCode::BAD_REQUEST, msg.into())
}
fn not_found() -> (StatusCode, String) {
    (StatusCode::NOT_FOUND, "Gåtan finns inte.".into())
}

fn today() -> NaiveDate {
    chrono::Local::now().date_naive()
}

fn is_public(p: &Puzzle) -> bool {
    p.date.is_some_and(|d| d <= today())
}

fn norm(w: &str) -> String {
    w.trim().to_lowercase()
}

#[tokio::main]
async fn main() {
    dotenvy::dotenv().ok();
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into()),
        )
        .init();

    let password = std::env::var("ADMIN_PASSWORD").unwrap_or_default();
    if password.len() < 8 {
        eprintln!("ADMIN_PASSWORD saknas eller är kortare än 8 tecken (sätt det i .env).");
        std::process::exit(1);
    }
    let path: PathBuf = std::env::var("DATA_FILE")
        .unwrap_or_else(|_| "data/puzzles.json".into())
        .into();
    let store = match std::fs::read_to_string(&path) {
        Ok(s) => serde_json::from_str(&s).expect("kunde inte läsa gåtfilen"),
        Err(_) => Store {
            next_id: 1,
            puzzles: vec![],
        },
    };
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).ok();
    }
    let log_path: PathBuf = std::env::var("GUESS_FILE")
        .map(PathBuf::from)
        .unwrap_or_else(|_| path.with_file_name("guesses.jsonl"));
    let log: Vec<LogEntry> = std::fs::read_to_string(&log_path)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let state = Arc::new(AppState {
        store: Mutex::new(store),
        path,
        password,
        secure_cookie: std::env::var("INSECURE_COOKIE").is_err(),
        sessions: Mutex::new(HashMap::new()),
        login_gate: Mutex::new(()),
        log: Mutex::new(log),
        log_path,
        live: broadcast::channel(256).0,
    });

    let app = Router::new()
        .route(
            "/",
            get(|| async { page(include_str!("../static/index.html")) }),
        )
        .route(
            "/admin",
            get(|| async { page(include_str!("../static/admin.html")) }),
        )
        .route("/health", get(|| async { "ok" }))
        .route("/api/puzzles", get(list_public))
        .route("/api/puzzle", get(get_puzzle))
        .route("/api/puzzle/{id}/guess", post(guess))
        .route("/api/puzzle/{id}/reveal", post(reveal))
        .route("/api/admin/login", post(login))
        .route("/api/admin/logout", post(logout))
        .route("/api/admin/me", get(me))
        .route("/api/admin/puzzles", get(admin_list).post(admin_create))
        .route(
            "/api/admin/puzzles/{id}",
            put(admin_update).delete(admin_delete),
        )
        .route("/api/admin/puzzles/{id}/guesses", get(admin_guesses))
        .route("/api/admin/puzzles/{id}/live", get(admin_live))
        .route("/api/admin/players", get(admin_players))
        .with_state(state);

    let addr = std::env::var("BIND_ADDR").unwrap_or_else(|_| "127.0.0.1:8100".into());
    let listener = tokio::net::TcpListener::bind(&addr).await.expect("bind");
    tracing::info!("Fyrklang lyssnar på http://{addr}");
    axum::serve(listener, app).await.unwrap();
}

fn page(html: &'static str) -> Response {
    ([(header::CACHE_CONTROL, "no-cache")], Html(html)).into_response()
}

// ---------- spelet ----------

#[derive(Serialize)]
struct ListItem {
    id: u64,
    date: Option<NaiveDate>,
    title: String,
}

async fn list_public(State(st): State<S>) -> Json<Vec<ListItem>> {
    let store = st.store.lock().await;
    let mut v: Vec<ListItem> = store
        .puzzles
        .iter()
        .filter(|p| is_public(p))
        .map(|p| ListItem {
            id: p.id,
            date: p.date,
            title: p.title.clone(),
        })
        .collect();
    v.sort_by(|a, b| b.date.cmp(&a.date).then(b.id.cmp(&a.id)));
    Json(v)
}

#[derive(Deserialize)]
struct PuzzleQuery {
    id: Option<u64>,
}

#[derive(Serialize)]
struct PlayPuzzle {
    id: u64,
    date: Option<NaiveDate>,
    title: String,
    words: Vec<String>,
    /// `None` när gåtan har obegränsat antal försök.
    max_mistakes: Option<u8>,
    give_up: bool,
    /// `None` = i den ordning spelaren hittade grupperna.
    reveal_order: Option<Vec<u8>>,
    /// Sant när admin förhandsgranskar ett utkast eller en kommande gåta.
    preview: bool,
}

/// Gåtan som spelaren får ser: en publik, eller (för admin) vilken som helst.
async fn visible(st: &AppState, headers: &HeaderMap, id: u64) -> ApiResult<Puzzle> {
    let p = {
        let store = st.store.lock().await;
        store.puzzles.iter().find(|p| p.id == id).cloned()
    };
    match p {
        Some(p) if is_public(&p) || is_admin(st, headers).await => Ok(p),
        _ => Err(not_found()),
    }
}

async fn get_puzzle(
    State(st): State<S>,
    headers: HeaderMap,
    Query(q): Query<PuzzleQuery>,
) -> ApiResult<Json<PlayPuzzle>> {
    let p = match q.id {
        Some(id) => visible(&st, &headers, id).await?,
        None => {
            // Dagens gåta, annars den senaste publicerade.
            let store = st.store.lock().await;
            store
                .puzzles
                .iter()
                .filter(|p| is_public(p))
                .max_by(|a, b| a.date.cmp(&b.date).then(a.id.cmp(&b.id)))
                .cloned()
                .ok_or((StatusCode::NOT_FOUND, "Det finns ingen gåta än.".into()))?
        }
    };
    let mut words: Vec<String> = p.groups.iter().flat_map(|g| g.words.clone()).collect();
    words.shuffle(&mut rand::rng());
    Ok(Json(PlayPuzzle {
        id: p.id,
        date: p.date,
        title: p.title.clone(),
        words,
        max_mistakes: (!p.unlimited).then_some(MAX_MISTAKES),
        give_up: p.unlimited && p.give_up,
        reveal_order: (!p.reveal_found)
            .then(|| p.reveal_order.clone().unwrap_or_else(|| vec![1, 2, 3, 4])),
        preview: !is_public(&p),
    }))
}

#[derive(Deserialize)]
struct GuessIn {
    words: Vec<String>,
    #[serde(default)]
    player: String,
}

#[derive(Deserialize, Default)]
struct RevealIn {
    #[serde(default)]
    player: String,
    /// won, lost eller gave_up.
    #[serde(default)]
    outcome: String,
}

fn player_id(raw: &str) -> String {
    let id: String = raw
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(32)
        .collect();
    if id.is_empty() { "okand".into() } else { id }
}

/// Sparar en rad i loggen och skickar den till öppna adminvyer. Admins egna spel räknas inte.
async fn record(
    st: &AppState,
    headers: &HeaderMap,
    puzzle: u64,
    player: &str,
    words: Option<Vec<String>>,
    result: &str,
) {
    if is_admin(st, headers).await {
        return;
    }
    let e = LogEntry {
        t: chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false),
        puzzle,
        player: player_id(player),
        words,
        result: result.into(),
    };
    let mut log = st.log.lock().await;
    let line = serde_json::to_string(&e).unwrap() + "\n";
    let written = async {
        use tokio::io::AsyncWriteExt;
        let mut f = tokio::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&st.log_path)
            .await?;
        f.write_all(line.as_bytes()).await
    }
    .await;
    if let Err(err) = written {
        tracing::error!("kunde inte skriva gissningsloggen: {err}");
    }
    log.push(e.clone());
    let _ = st.live.send(e);
}

#[derive(Serialize)]
#[serde(tag = "result", rename_all = "snake_case")]
enum GuessOut {
    Correct { group: Group },
    OneAway,
    Wrong,
}

async fn guess(
    State(st): State<S>,
    headers: HeaderMap,
    Path(id): Path<u64>,
    Json(g): Json<GuessIn>,
) -> ApiResult<Json<GuessOut>> {
    let p = visible(&st, &headers, id).await?;
    let picked: HashSet<String> = g.words.iter().map(|w| norm(w)).collect();
    if g.words.len() != 4 || picked.len() != 4 {
        return Err(bad("Välj fyra olika ord."));
    }
    let all: HashSet<String> = p
        .groups
        .iter()
        .flat_map(|g| g.words.iter().map(|w| norm(w)))
        .collect();
    if !picked.is_subset(&all) {
        return Err(bad("Okänt ord."));
    }
    let mut best = 0;
    for grp in &p.groups {
        let hits = grp
            .words
            .iter()
            .filter(|w| picked.contains(&norm(w)))
            .count();
        if hits == 4 {
            record(&st, &headers, id, &g.player, Some(g.words), "correct").await;
            return Ok(Json(GuessOut::Correct { group: grp.clone() }));
        }
        best = best.max(hits);
    }
    let one_away = best == 3;
    let result = if one_away { "one_away" } else { "wrong" };
    record(&st, &headers, id, &g.player, Some(g.words), result).await;
    Ok(Json(if one_away {
        GuessOut::OneAway
    } else {
        GuessOut::Wrong
    }))
}

async fn reveal(
    State(st): State<S>,
    headers: HeaderMap,
    Path(id): Path<u64>,
    body: Option<Json<RevealIn>>,
) -> ApiResult<Json<Vec<Group>>> {
    let p = visible(&st, &headers, id).await?;
    let r = body.map(|b| b.0).unwrap_or_default();
    if matches!(r.outcome.as_str(), "won" | "lost" | "gave_up") {
        record(&st, &headers, id, &r.player, None, &r.outcome).await;
    }
    Ok(Json(p.groups))
}

// ---------- admin ----------

fn cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|s| s.split(';'))
        .find_map(|part| {
            part.trim()
                .strip_prefix(name)
                .and_then(|r| r.strip_prefix('='))
                .map(str::to_string)
        })
}

async fn is_admin(st: &AppState, headers: &HeaderMap) -> bool {
    let Some(tok) = cookie(headers, COOKIE) else {
        return false;
    };
    let mut sessions = st.sessions.lock().await;
    match sessions.get(&tok) {
        Some(t) if t.elapsed() < SESSION_TTL => true,
        Some(_) => {
            sessions.remove(&tok);
            false
        }
        None => false,
    }
}

async fn require_admin(st: &AppState, headers: &HeaderMap) -> ApiResult<()> {
    if is_admin(st, headers).await {
        Ok(())
    } else {
        Err((StatusCode::UNAUTHORIZED, "Logga in först.".into()))
    }
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[derive(Deserialize)]
struct LoginIn {
    password: String,
}

async fn login(State(st): State<S>, Json(l): Json<LoginIn>) -> Response {
    // Ett försök i taget, och en sekunds väntan efter fel lösenord.
    let _gate = st.login_gate.lock().await;
    if !same(l.password.as_bytes(), st.password.as_bytes()) {
        tokio::time::sleep(Duration::from_secs(1)).await;
        tracing::warn!("fel adminlösenord");
        return (StatusCode::UNAUTHORIZED, "Fel lösenord.").into_response();
    }
    let bytes: [u8; 32] = rand::rng().random();
    let tok: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    {
        let mut sessions = st.sessions.lock().await;
        sessions.retain(|_, t| t.elapsed() < SESSION_TTL);
        sessions.insert(tok.clone(), Instant::now());
    }
    let secure = if st.secure_cookie { "; Secure" } else { "" };
    let c = format!(
        "{COOKIE}={tok}; HttpOnly; SameSite=Strict; Path=/; Max-Age={}{secure}",
        SESSION_TTL.as_secs()
    );
    (
        [(header::SET_COOKIE, HeaderValue::from_str(&c).unwrap())],
        StatusCode::NO_CONTENT,
    )
        .into_response()
}

async fn logout(State(st): State<S>, headers: HeaderMap) -> Response {
    if let Some(tok) = cookie(&headers, COOKIE) {
        st.sessions.lock().await.remove(&tok);
    }
    (
        [(header::SET_COOKIE, format!("{COOKIE}=; Path=/; Max-Age=0"))],
        StatusCode::NO_CONTENT,
    )
        .into_response()
}

async fn me(State(st): State<S>, headers: HeaderMap) -> Json<bool> {
    Json(is_admin(&st, &headers).await)
}

async fn admin_list(State(st): State<S>, headers: HeaderMap) -> ApiResult<Json<Vec<Puzzle>>> {
    require_admin(&st, &headers).await?;
    let store = st.store.lock().await;
    let mut v = store.puzzles.clone();
    // Utkast först, sedan nyast datum.
    v.sort_by(|a, b| match (a.date, b.date) {
        (None, None) => b.id.cmp(&a.id),
        (None, Some(_)) => std::cmp::Ordering::Less,
        (Some(_), None) => std::cmp::Ordering::Greater,
        (Some(x), Some(y)) => y.cmp(&x).then(b.id.cmp(&a.id)),
    });
    Ok(Json(v))
}

#[derive(Deserialize)]
struct PuzzleIn {
    date: Option<NaiveDate>,
    #[serde(default)]
    title: String,
    #[serde(default)]
    unlimited: bool,
    #[serde(default = "yes")]
    give_up: bool,
    /// Nivåerna i den ordning grupperna visas när spelet är slut;
    /// `None` = svårighetsordning (1–4).
    #[serde(default)]
    reveal_order: Option<Vec<u8>>,
    /// Visa grupperna i den ordning spelaren hittade dem i stället.
    #[serde(default)]
    reveal_found: bool,
    groups: Vec<Group>,
}

fn clean(input: PuzzleIn) -> ApiResult<PuzzleIn> {
    if input.groups.len() != 4 {
        return Err(bad("En gåta har fyra grupper."));
    }
    let mut levels = HashSet::new();
    let mut seen = HashSet::new();
    let mut groups = Vec::new();
    for (i, g) in input.groups.into_iter().enumerate() {
        let n = i + 1;
        let name = g.name.trim().to_string();
        if name.is_empty() {
            return Err(bad(format!("Grupp {n} saknar namn.")));
        }
        if !(1..=4).contains(&g.level) || !levels.insert(g.level) {
            return Err(bad("Varje nivå (1–4) ska användas en gång."));
        }
        let words: Vec<String> = g.words.iter().map(|w| w.trim().to_string()).collect();
        if words.len() != 4 || words.iter().any(|w| w.is_empty()) {
            return Err(bad(format!("Grupp {n} ({name}) ska ha fyra ord.")));
        }
        for w in &words {
            if w.chars().count() > 30 {
                return Err(bad(format!("”{w}” är för långt (högst 30 tecken).")));
            }
            if !seen.insert(norm(w)) {
                return Err(bad(format!("”{w}” finns med två gånger.")));
            }
        }
        groups.push(Group {
            name,
            level: g.level,
            words,
        });
    }
    groups.sort_by_key(|g| g.level);
    if let Some(order) = &input.reveal_order {
        let mut sorted = order.clone();
        sorted.sort();
        if sorted != [1, 2, 3, 4] {
            return Err(bad(
                "Varje plats i visningsordningen (1–4) ska användas en gång.",
            ));
        }
    }
    Ok(PuzzleIn {
        date: input.date,
        title: input.title.trim().to_string(),
        unlimited: input.unlimited,
        give_up: input.give_up,
        reveal_order: input.reveal_order,
        reveal_found: input.reveal_found,
        groups,
    })
}

async fn save(st: &AppState, store: &Store) -> ApiResult<()> {
    let json = serde_json::to_string_pretty(store).unwrap();
    let tmp = st.path.with_extension("json.tmp");
    let r = async {
        tokio::fs::write(&tmp, json).await?;
        tokio::fs::rename(&tmp, &st.path).await
    }
    .await;
    r.map_err(|e| {
        tracing::error!("kunde inte spara: {e}");
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            "Kunde inte spara.".into(),
        )
    })
}

async fn admin_create(
    State(st): State<S>,
    headers: HeaderMap,
    Json(input): Json<PuzzleIn>,
) -> ApiResult<Json<Puzzle>> {
    require_admin(&st, &headers).await?;
    let input = clean(input)?;
    let mut store = st.store.lock().await;
    store.next_id = store.next_id.max(1);
    let p = Puzzle {
        id: store.next_id,
        date: input.date,
        title: input.title,
        unlimited: input.unlimited,
        give_up: input.give_up,
        reveal_order: input.reveal_order,
        reveal_found: input.reveal_found,
        groups: input.groups,
    };
    store.next_id += 1;
    store.puzzles.push(p.clone());
    if let Err(e) = save(&st, &store).await {
        store.puzzles.pop();
        return Err(e);
    }
    Ok(Json(p))
}

async fn admin_update(
    State(st): State<S>,
    headers: HeaderMap,
    Path(id): Path<u64>,
    Json(input): Json<PuzzleIn>,
) -> ApiResult<Json<Puzzle>> {
    require_admin(&st, &headers).await?;
    let input = clean(input)?;
    let mut store = st.store.lock().await;
    let i = store
        .puzzles
        .iter()
        .position(|p| p.id == id)
        .ok_or_else(not_found)?;
    let new = Puzzle {
        id,
        date: input.date,
        title: input.title,
        unlimited: input.unlimited,
        give_up: input.give_up,
        reveal_order: input.reveal_order,
        reveal_found: input.reveal_found,
        groups: input.groups,
    };
    let old = std::mem::replace(&mut store.puzzles[i], new.clone());
    if let Err(e) = save(&st, &store).await {
        store.puzzles[i] = old;
        return Err(e);
    }
    Ok(Json(new))
}

async fn admin_delete(
    State(st): State<S>,
    headers: HeaderMap,
    Path(id): Path<u64>,
) -> ApiResult<StatusCode> {
    require_admin(&st, &headers).await?;
    let mut store = st.store.lock().await;
    let i = store
        .puzzles
        .iter()
        .position(|p| p.id == id)
        .ok_or_else(not_found)?;
    let old = store.puzzles.remove(i);
    if let Err(e) = save(&st, &store).await {
        store.puzzles.insert(i, old);
        return Err(e);
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn admin_guesses(
    State(st): State<S>,
    headers: HeaderMap,
    Path(id): Path<u64>,
) -> ApiResult<Json<Vec<LogEntry>>> {
    require_admin(&st, &headers).await?;
    let log = st.log.lock().await;
    Ok(Json(
        log.iter().filter(|e| e.puzzle == id).cloned().collect(),
    ))
}

/// Antal spelare per gåta, för listan i admin.
async fn admin_players(
    State(st): State<S>,
    headers: HeaderMap,
) -> ApiResult<Json<HashMap<u64, usize>>> {
    require_admin(&st, &headers).await?;
    let log = st.log.lock().await;
    let mut players: HashMap<u64, HashSet<&str>> = HashMap::new();
    for e in log.iter() {
        players.entry(e.puzzle).or_default().insert(&e.player);
    }
    Ok(Json(
        players.into_iter().map(|(k, v)| (k, v.len())).collect(),
    ))
}

/// Nya gissningar på en gåta i realtid (server-sent events).
async fn admin_live(
    State(st): State<S>,
    headers: HeaderMap,
    Path(id): Path<u64>,
) -> ApiResult<Response> {
    require_admin(&st, &headers).await?;
    let stream = BroadcastStream::new(st.live.subscribe()).filter_map(move |e| match e {
        Ok(e) if e.puzzle == id => Some(Ok::<_, std::convert::Infallible>(
            Event::default().json_data(&e).unwrap(),
        )),
        _ => None,
    });
    let mut resp = Sse::new(stream)
        .keep_alive(KeepAlive::default())
        .into_response();
    // nginx ska skicka händelserna direkt i stället för att buffra dem.
    resp.headers_mut()
        .insert("X-Accel-Buffering", HeaderValue::from_static("no"));
    Ok(resp)
}
