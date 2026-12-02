// HTTP API + UI serving.
//
//   GET /api/feed?since=N&limit=M   incremental event/alert feed
//   GET /api/health                 liveness probe
//   everything else                 the Svelte app
//
// The Svelte build (../../web/dist) is embedded at compile time by build.rs, so
// the detector is a single self-contained exe. If a real web/dist exists next to
// the working directory (or --web-root is given) that copy is served instead,
// which keeps `pnpm build` + refresh working without recompiling Rust.
//
// JSON is built by hand: the payload shape is fixed and small.

use axum::{
    body::Body,
    extract::{Extension, Query, State},
    http::{header, HeaderValue, StatusCode, Uri},
    response::{Html, IntoResponse, Response},
    routing::{get, post},
    Router,
};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tower_http::services::{ServeDir, ServeFile};

use crate::detector::DEFAULT_WEIGHTS;
use crate::policy::{parse_steam_id, steamid_to_steam2, Policy};
use crate::state::Shared;

mod embedded {
    include!(concat!(env!("OUT_DIR"), "/embedded_assets.rs"));
}

pub type AppState = Arc<Mutex<Shared>>;
pub type PolicyState = Arc<Mutex<Policy>>;

/// Live-editable check weights: `(generation, rule -> VL)`. The reader thread
/// re-applies the table whenever the generation bumps, so a WebUI edit takes
/// effect on the next event instead of requiring a detector restart.
pub type WeightsState = Arc<Mutex<(u64, HashMap<String, u32>)>>;

/// Builds the router. `web_root` is an on-disk UI dir; `None` uses the
/// snapshot that build.rs embedded into the exe.
pub fn router(
    state: AppState,
    web_root: Option<PathBuf>,
    policy: PolicyState,
    weights: WeightsState,
    cfg_path: PathBuf,
) -> Router {
    let app = Router::new()
        .route("/api/feed", get(feed))
        .route("/api/health", get(health))
        .route("/api/bans", get(api_bans))
        .route("/api/ban", post(api_ban))
        .route("/api/unban", post(api_unban))
        .route("/api/config", get(api_config_get).post(api_config_post));

    match web_root {
        Some(root) => {
            let index = root.join("index.html");
            let files = ServeDir::new(&root).not_found_service(ServeFile::new(&index));
            app.fallback_service(files)
                .with_state(state)
                .layer(axum::extract::Extension(policy))
                .layer(axum::extract::Extension(weights))
                .layer(axum::extract::Extension(cfg_path))
        }
        None => app
            .fallback(serve_embedded)
            .with_state(state)
            .layer(axum::extract::Extension(policy))
            .layer(axum::extract::Extension(weights))
            .layer(axum::extract::Extension(cfg_path)),
    }
}

/// Serves the embedded UI: exact asset match, else index.html (SPA routes).
async fn serve_embedded(uri: Uri) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };

    let hit = embedded::EMBEDDED.iter().find(|(name, _, _)| *name == path);
    let (bytes, mime) = match hit {
        Some((_, bytes, mime)) => (*bytes, *mime),
        None => match embedded::EMBEDDED
            .iter()
            .find(|(name, _, _)| *name == "index.html")
        {
            Some((_, bytes, mime)) => (*bytes, *mime),
            None => return missing_web_build().await.into_response(),
        },
    };

    let mut res = Response::new(Body::from(bytes));
    res.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(mime));
    res
}

async fn missing_web_build() -> Html<String> {
    Html(
        "<!doctype html><meta charset=utf-8><body style=\"font:14px monospace;background:#0f1216;color:#d7dde3;padding:2rem\">\
         <h3>L4AC: no UI in this build</h3>\
         <p>Build the frontend (<code>cd l4ac/web &amp;&amp; pnpm install &amp;&amp; pnpm build</code>) and rebuild the detector, \
         or point it at an existing build with <code>--web-root PATH</code>.</p>\
         <p>The JSON API is already live: <a style=\"color:#8fd0ff\" href=\"/api/health\">/api/health</a></p>"
            .to_string(),
    )
}

/// Resolves an on-disk UI dir: explicit flag, then a few common relative spots.
/// `None` means "use the embedded snapshot".
pub fn find_web_root(explicit: Option<&str>) -> Option<PathBuf> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Some(p) = explicit {
        candidates.push(PathBuf::from(p));
    }
    candidates.push(PathBuf::from("web/dist"));
    candidates.push(PathBuf::from("../web/dist"));
    candidates.push(PathBuf::from("../../web/dist"));
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("web/dist"));
            candidates.push(dir.join("../web/dist"));
        }
    }
    candidates
        .into_iter()
        .find(|c| c.join("index.html").is_file())
}

pub fn describe(root: &Option<PathBuf>) -> String {
    match root {
        Some(p) => format!("serving UI from {} (on disk)", p.display()),
        None => format!(
            "serving embedded UI ({} assets); pass --web-root to override",
            embedded::EMBEDDED.len()
        ),
    }
}

async fn health() -> &'static str {
    "ok"
}

fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 8);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => {}
            '\t' => out.push(' '),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out
}

async fn feed(
    State(state): State<AppState>,
    ext_policy: Extension<PolicyState>,
    Query(q): Query<HashMap<String, String>>,
) -> impl IntoResponse {
    // The UI renders "vl N = kick" and the per-player progress bar from this
    // number, so it has to be the live `[punish] kick_vl`, not a constant baked
    // into the bundle. Read before locking the shared state: `api_config_post`
    // takes the policy lock and never the state lock, so this order is safe.
    let kick_vl = match ext_policy.0.lock() {
        Ok(p) => p.cfg.kick_vl,
        Err(_) => 0,
    };
    let since: u64 = q.get("since").and_then(|v| v.parse().ok()).unwrap_or(0);
    let limit: usize = q
        .get("limit")
        .and_then(|v| v.parse().ok())
        .unwrap_or(400)
        .min(2000);

    let shared = match state.lock() {
        Ok(g) => g,
        Err(_) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                "state poisoned".to_string(),
            )
        }
    };

    let mut out = String::with_capacity(16 * 1024);
    out.push_str("{\"seq\":");
    out.push_str(&shared.seq.to_string());
    out.push_str(",\"info\":{");
    let i = &shared.info;
    out.push_str(&format!(
        "\"map\":\"{}\",\"tick\":{},\"players\":{},\"max_clients\":{},\"interval\":{:.4},\"written\":{},\"dropped\":{},\"events_seen\":{},\"producer_pid\":{},\"corrupt\":{},\"stale\":{},\"kick_vl\":{}",
        esc(&i.map),
        i.tick,
        i.players,
        i.max_clients,
        i.interval,
        i.written,
        i.dropped,
        i.events_seen,
        i.producer_pid,
        i.corrupt,
        i.stale,
        kick_vl
    ));
    out.push_str("},\"alerts\":[");
    let mut first = true;
    for a in shared.alerts.iter().rev().take(50) {
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&format!(
            "{{\"ts\":{},\"rule\":\"{}\",\"slot\":{},\"score\":{},\"detail\":\"{}\"}}",
            a.ts,
            esc(&a.rule),
            a.slot,
            a.score,
            esc(&a.detail)
        ));
    }
    out.push_str("],\"players\":[");
    first = true;
    for (slot, p) in shared.players.iter() {
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&format!(
            "{{\"slot\":{},\"name\":\"{}\",\"steamid\":{},\"session\":{}}}",
            slot,
            esc(&p.name),
            p.steamid,
            shared.sessions.get(&slot).copied().unwrap_or(0)
        ));
    }
    out.push_str("],\"vl\":[");
    first = true;
    for (slot, vl) in shared.vl.iter() {
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&format!("{{\"slot\":{},\"vl\":{}}}", slot, vl));
    }
    out.push_str("],\"kicks\":[");
    first = true;
    for k in shared.kicks.iter().rev().take(20) {
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&format!(
            "{{\"ts\":{},\"slot\":{},\"name\":\"{}\",\"steamid\":{},\"vl\":{},\"check\":\"{}\",\"reason\":\"{}\"}}",
            k.ts,
            k.slot,
            esc(&k.name),
            k.steamid,
            k.vl,
            esc(&k.check),
            esc(&k.reason)
        ));
    }
    out.push_str("],\"events\":[");
    first = true;
    let mut n = 0;
    for e in shared.events.iter().filter(|e| e.seq > since) {
        if n >= limit {
            break;
        }
        if !first {
            out.push(',');
        }
        first = false;
        n += 1;
        out.push_str(&format!(
            "{{\"seq\":{},\"type\":{},\"slot\":{},\"tick\":{},\"ts\":{},\"text\":\"{}\"}}",
            e.seq,
            e.etype,
            e.slot,
            e.tick,
            e.ts,
            esc(&e.text)
        ));
    }
    out.push_str("]}");
    (StatusCode::OK, out)
}

// ---------------------------------------------------------------- ban API ----
// POST /api/ban        {"steamid":"STEAM_1:0:123","reason":"aimlock"}
// POST /api/unban      {"steamid":"STEAM_1:0:123"}
// GET  /api/bans       -> {"bans":[{"steamid":"...","reason":"..."}]}
//
// The detector owns bans.txt and pushes a `ban`/`unban` command over the
// shared-memory ring; the extension is what actually enforces it at connect
// time and kicks the player if they are online right now.

async fn api_bans(ext: Extension<PolicyState>) -> Response {
    let policy = match ext.0.lock() {
        Ok(p) => p,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "policy poisoned").into_response(),
    };
    let mut out = String::from("{\"bans\":[");
    let mut first = true;
    for (sid, reason) in policy.bans_iter() {
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&format!(
            "{{\"steamid\":\"{}\",\"steamid64\":{},\"reason\":\"{}\"}}",
            steamid_to_steam2(*sid),
            sid,
            esc(reason)
        ));
    }
    out.push_str("]}");
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        out,
    )
        .into_response()
}

async fn api_ban(ext: Extension<PolicyState>, body: String) -> Response {
    let Some(raw) = json_string(&body, "steamid") else {
        return bad_request("missing \"steamid\"");
    };
    let Some(sid) = parse_steam_id(&raw) else {
        return bad_request("steamid is not a SteamID");
    };
    let reason = json_string(&body, "reason").unwrap_or_else(|| "administrator".to_string());

    let mut policy = match ext.0.lock() {
        Ok(p) => p,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "policy poisoned").into_response(),
    };
    policy.ban(sid, &reason);
    json_ok(&format!(
        "{{\"ok\":true,\"steamid\":\"{}\",\"steamid64\":{},\"reason\":\"{}\"}}",
        steamid_to_steam2(sid),
        sid,
        esc(&reason)
    ))
}

async fn api_unban(ext: Extension<PolicyState>, body: String) -> Response {
    let Some(raw) = json_string(&body, "steamid") else {
        return bad_request("missing \"steamid\"");
    };
    let Some(sid) = parse_steam_id(&raw) else {
        return bad_request("steamid is not a SteamID");
    };

    let mut policy = match ext.0.lock() {
        Ok(p) => p,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "policy poisoned").into_response(),
    };
    let removed = policy.unban(sid);
    json_ok(&format!(
        "{{\"ok\":true,\"removed\":{},\"steamid\":\"{}\",\"steamid64\":{}}}",
        removed,
        steamid_to_steam2(sid),
        sid
    ))
}

// -------------------------------------------------------------- config API ---
// GET  /api/config  -> threshold, notice text, and the effective rule table
// POST /api/config  -> form encoded: kick_vl=60&notice=L4AC&notice_reason=1
//                      &w.AIM_SNAP=30&w.AIMLOCK=25 ...
//
// A POST applies immediately (the reader thread re-applies the weight table on
// its next event) and rewrites configs.toml, so the value survives a restart.
// Form encoding instead of JSON keeps the parser honest and serde out of the
// dependency list.

async fn api_config_get(
    ext_policy: Extension<PolicyState>,
    ext_path: Extension<PathBuf>,
) -> Response {
    let policy = match ext_policy.0.lock() {
        Ok(p) => p,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "policy poisoned").into_response(),
    };
    let cfg = &policy.cfg;

    // effective table: built-in defaults overlaid with whatever the file sets
    let mut table: Vec<(String, u32)> = DEFAULT_WEIGHTS
        .iter()
        .map(|(k, v)| ((*k).to_string(), *v))
        .collect();
    for (k, v) in &cfg.weights {
        match table.iter_mut().find(|(name, _)| name == k) {
            Some(entry) => entry.1 = *v,
            None => table.push((k.clone(), *v)),
        }
    }
    table.sort_by(|a, b| a.0.cmp(&b.0));

    let mut out = String::from("{");
    out.push_str(&format!(
        "\"kick_vl\":{},\"notice\":\"{}\",\"notice_reason\":{},\"ban_on_kick\":{},",
        cfg.kick_vl,
        esc(&cfg.notice),
        cfg.notice_reason,
        cfg.ban_on_kick
    ));
    out.push_str(&format!(
        "\"path\":\"{}\",",
        esc(&ext_path.0.display().to_string())
    ));
    out.push_str("\"weights\":[");
    let mut first = true;
    for (rule, vl) in &table {
        if !first {
            out.push(',');
        }
        first = false;
        out.push_str(&format!("{{\"rule\":\"{}\",\"vl\":{}}}", esc(rule), vl));
    }
    out.push_str("]}");
    json_ok(&out)
}

async fn api_config_post(
    ext_policy: Extension<PolicyState>,
    ext_weights: Extension<WeightsState>,
    ext_path: Extension<PathBuf>,
    body: String,
) -> Response {
    let fields = parse_form(&body);
    let mut policy = match ext_policy.0.lock() {
        Ok(p) => p,
        Err(_) => return (StatusCode::INTERNAL_SERVER_ERROR, "policy poisoned").into_response(),
    };

    // Build the whole candidate first: nothing is applied until it validates
    // and the file was written (see `Policy::apply_config`).
    let mut candidate = policy.cfg.clone();

    if let Some(raw) = fields.get("kick_vl") {
        match raw.trim().parse::<u32>() {
            Ok(v) => candidate.kick_vl = v,
            Err(_) => {
                return json_ok(&format!(
                    "{{\"ok\":false,\"error\":\"kick_vl must be a whole number, got \\\"{}\\\"\"}}",
                    esc(raw)
                ))
            }
        }
    }
    if let Some(v) = fields.get("notice") {
        if !v.trim().is_empty() {
            candidate.notice = v.trim().to_string();
        }
    }
    if let Some(v) = fields.get("notice_reason") {
        candidate.notice_reason = is_truthy(v);
    }
    if let Some(v) = fields.get("ban_on_kick") {
        candidate.ban_on_kick = is_truthy(v);
    }

    let mut weights = candidate.weights.clone();
    for (key, value) in &fields {
        if let Some(rule) = key.strip_prefix("w.") {
            let rule = rule.to_ascii_uppercase();
            match value.trim().parse::<u32>() {
                Ok(vl) => {
                    weights.insert(rule, vl);
                }
                Err(_) => {
                    return json_ok(&format!(
                        "{{\"ok\":false,\"error\":\"weight {} must be a whole number, got \\\"{}\\\"\"}}",
                        esc(&rule),
                        esc(value)
                    ))
                }
            }
        }
    }
    candidate.weights = weights.clone();

    let path = ext_path.0.clone();
    if let Err(e) = policy.apply_config(candidate, &path) {
        let kick_vl = policy.cfg.kick_vl;
        return json_ok(&format!(
            "{{\"ok\":false,\"error\":\"{}\",\"kick_vl\":{}}}",
            esc(&e),
            kick_vl
        ));
    }

    // Bump the generation only after a successful apply, so a rejected edit can
    // never leave the reader running a table the file does not contain.
    if let Ok(mut live) = ext_weights.0.lock() {
        live.0 += 1;
        live.1 = weights.clone();
    }

    let kick_vl = policy.cfg.kick_vl;
    let notice = policy.cfg.notice.clone();
    let notice_reason = policy.cfg.notice_reason;
    json_ok(&format!(
        "{{\"ok\":true,\"kick_vl\":{},\"notice\":\"{}\",\"notice_reason\":{},\"weights\":{},\"saved\":\"{}\"}}",
        kick_vl,
        esc(&notice),
        notice_reason,
        weights.len(),
        esc(&path.display().to_string())
    ))
}

fn is_truthy(v: &str) -> bool {
    matches!(v.trim(), "1" | "true" | "yes" | "on")
}

/// Parses `a=1&b=hello%20world` into a map, percent-decoding both sides.
fn parse_form(body: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in body.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        out.insert(form_decode(k), form_decode(v));
    }
    out
}

fn form_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("");
                match u8::from_str_radix(hex, 16) {
                    Ok(b) => {
                        out.push(b);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(bytes[i]);
                        i += 1;
                    }
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn json_ok(body: &str) -> Response {
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/json")],
        body.to_string(),
    )
        .into_response()
}

fn bad_request(msg: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        [(header::CONTENT_TYPE, "application/json")],
        format!("{{\"ok\":false,\"error\":\"{}\"}}", esc(msg)),
    )
        .into_response()
}

/// Pulls a `"key": "value"` or `"key": 12345` out of a tiny JSON object. Good
/// enough for the two-field requests this API accepts, and keeps serde out.
fn json_string(body: &str, key: &str) -> Option<String> {
    let needle = format!("\"{}\"", key);
    let start = body.find(&needle)? + needle.len();
    let rest = &body[start..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    if let Some(stripped) = rest.strip_prefix('"') {
        let mut out = String::new();
        let mut chars = stripped.chars();
        while let Some(c) = chars.next() {
            match c {
                '"' => return Some(out),
                '\\' => match chars.next() {
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some(other) => out.push(other),
                    None => return None,
                },
                c => out.push(c),
            }
        }
        None
    } else {
        let end = rest.find(|c: char| c == ',' || c == '}' || c.is_whitespace())?;
        Some(rest[..end].to_string())
    }
}
