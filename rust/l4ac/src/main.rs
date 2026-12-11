//! `l4ac.exe`: the command-line wrapper around the `l4ac` library.
//!
//! The live daemon itself lives in [`l4ac::serve`], which the Tauri GUI runs
//! in-process. This binary keeps the historical CLI (flags, replay/analyze
//! output, `--send-cmd`) on top of it.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use l4ac::clock::Stamp;
use l4ac::cmd::CmdQueue;
use l4ac::detector::Detector;
use l4ac::policy::{Config, Policy};
use l4ac::record::RecordCtl;
use l4ac::replay;
use l4ac::serve;
use l4ac::state::Shared;
use l4ac::web::{self, AppState, PolicyState, WeightsState};

fn replay_session(path: &str, kick_vl: u32, pace: bool, weights: &HashMap<String, u32>) {
    let capture = match replay::load_session(Path::new(path)) {
        Ok(capture) => capture,
        Err(e) => {
            eprintln!("replay: {e}");
            std::process::exit(2);
        }
    };
    for (line, error) in &capture.damaged {
        eprintln!("replay: {path}:{line}: damaged record skipped ({error})");
    }
    let events = &capture.events;
    let mut det = Detector::new(1.0 / 30.0);
    if !weights.is_empty() {
        det.apply_weights(weights);
    }
    det.disable_grace();

    let first_t = events.first().map(|e| e.t).unwrap_or(0);
    let started = Instant::now();
    let mut alerts = 0u64;

    for (idx, ev) in events.iter().enumerate() {
        if pace {
            let target = Duration::from_millis(ev.t.saturating_sub(first_t));
            let elapsed = started.elapsed();
            if target > elapsed {
                thread::sleep(target - elapsed);
            }
        }
        for alert in det.on_event_at(
            ev.etype,
            ev.slot,
            ev.tick,
            &ev.text,
            Stamp::from_millis(ev.t),
        ) {
            alerts += 1;
            println!(
                "[{alerts}] ALERT @{idx} rule={} slot={} score={} detail={}",
                alert.rule, alert.slot, alert.score, alert.detail
            );
            if alert.score >= kick_vl {
                println!(
                    "  -> score {} crosses kick_vl={} (a live server punishes here)",
                    alert.score, kick_vl
                );
            }
        }
    }

    println!(
        "replay: {} events, {} alerts ({} damaged line(s) skipped)",
        events.len(),
        alerts,
        capture.damaged.len()
    );
    for (slot, vl) in det.scores() {
        println!("  slot {slot}: vl={vl}");
    }
}

/// Replays a recorded session into the live WebUI: the same detector and the
/// same debug cards as a live server, but the events come from a file instead of
/// the shared-memory ring. No punishments are issued -- this is a debugging
/// surface, not a punishment replay.
fn replay_into_web(
    path: &str,
    config: Config,
    port: u16,
    web_root: Option<PathBuf>,
    config_path: PathBuf,
    pace: bool,
) {
    let capture = match replay::load_session(Path::new(path)) {
        Ok(capture) => capture,
        Err(e) => {
            eprintln!("replay: {e}");
            std::process::exit(2);
        }
    };
    for (line, error) in &capture.damaged {
        eprintln!("replay: {path}:{line}: damaged record skipped ({error})");
    }

    let weights_state: WeightsState =
        Arc::new(Mutex::new((1u64, config.weights.clone(), config.debug)));
    let queue = CmdQueue::create();
    let policy = Arc::new(Mutex::new(Policy::new(config, queue)));
    let policy_state: PolicyState = policy.clone();
    let web_root_arg = web_root.as_ref().map(|p| p.to_string_lossy().into_owned());
    let web_root = web::find_web_root(web_root_arg.as_deref());
    let shared: AppState = Arc::new(Mutex::new(Shared::new()));
    if let Ok(mut s) = shared.lock() {
        s.info.map = format!("replay {path}");
    }

    let weights = match weights_state.lock() {
        Ok(w) => w.1.clone(),
        Err(_) => HashMap::new(),
    };
    let debug_on = weights_state.lock().map(|w| w.2).unwrap_or(false);
    println!("[l4ac] replaying {path} into the WebUI (debug={debug_on}, pace={pace})");

    let reader_shared = shared.clone();
    let events = capture.events;
    thread::Builder::new()
        .name("replay-web".to_string())
        .spawn(move || {
            let mut det = Detector::new(1.0 / 30.0);
            det.apply_weights(&weights);
            det.disable_grace();
            det.set_debug(debug_on);
            let first_t = events.first().map(|e| e.t).unwrap_or(0);
            let started = Instant::now();
            for ev in &events {
                if pace {
                    let target = Duration::from_millis(ev.t.saturating_sub(first_t));
                    let elapsed = started.elapsed();
                    if target > elapsed {
                        thread::sleep(target - elapsed);
                    }
                }
                let alerts = det.on_event_at(
                    ev.etype,
                    ev.slot,
                    ev.tick,
                    &ev.text,
                    Stamp::from_millis(ev.t),
                );
                let cards = if det.is_debug() {
                    det.publish_debug()
                } else {
                    Vec::new()
                };
                if let Ok(mut s) = reader_shared.lock() {
                    s.push_event(ev.etype, ev.slot, ev.tick, ev.t, ev.text.clone());
                    for alert in &alerts {
                        s.push_alert(
                            alert.rule,
                            alert.slot,
                            alert.score,
                            alert.detail.clone(),
                            alert.breakdown.clone(),
                            ev.t,
                        );
                    }
                    if !cards.is_empty() {
                        s.set_debug(true, cards);
                    }
                    l4ac::serve::apply_player_meta(&mut s, ev.etype, ev.slot, &ev.text);
                    s.info.players = s.players.len() as u32;
                    s.info.tick = ev.tick;
                    s.set_vl(ev.slot, det.score(ev.slot));
                }
            }
            println!("[l4ac] replay finished: {} events", events.len());
        })
        .expect("spawn replay thread");

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()
        .expect("tokio runtime");
    runtime.block_on(async move {
        let app = web::router(
            shared,
            web_root,
            policy_state,
            weights_state,
            config_path,
            RecordCtl::new(),
        );
        let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
        let listener = match tokio::net::TcpListener::bind(addr).await {
            Ok(listener) => listener,
            Err(e) => {
                eprintln!("[l4ac] cannot bind {addr}: {e}");
                return;
            }
        };
        println!("[l4ac] web api on http://{addr}");
        if let Err(e) = axum::serve(listener, app).await {
            eprintln!("[l4ac] web server stopped: {e}");
        }
    });
}

/// Analyzes one recorded session with the built-in default weights and writes
/// the resulting alert list to `manifest.txt` next to it. With `debug`, the final
/// per-player cards (statistics plus each rule's reasoning) also go to `debug.txt`.
fn analyze_session(path: &str, debug: bool) {
    let (analysis, cards) = match replay::analyze_debug(Path::new(path), debug) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("analyze: {e}");
            std::process::exit(2);
        }
    };
    match replay::write_manifest(&analysis) {
        Ok(manifest) => {
            println!(
                "analyze: {} event(s), {} alert(s) -> {}",
                analysis.events,
                analysis.alerts.len(),
                manifest.display()
            );
            if debug {
                match replay::write_debug_lines(Path::new(path), &cards) {
                    Ok(p) => println!("analyze: {} debug card(s) -> {}", cards.len(), p.display()),
                    Err(e) => eprintln!("analyze: {e}"),
                }
                // The cards are the point of a debug analysis: print them so the
                // numbers behind a hit can be read without opening the file.
                for card in &cards {
                    println!("\n{}  (tick {})", card.title, card.tick);
                    for f in &card.fields {
                        println!("  {:<10} {:<11} {}", f.section, f.label, f.value);
                    }
                }
            }
            for alert in &analysis.alerts {
                println!("  {}", replay::Analysis::alert_line(alert));
            }
            // A one-line histogram: an operator who only reads the terminal still
            // sees which rules carried the session.
            let mut rules: Vec<(&str, u64)> = analysis.by_rule().into_iter().collect();
            rules.sort();
            if !rules.is_empty() {
                let parts: Vec<String> = rules.iter().map(|(r, n)| format!("{r} x{n}")).collect();
                println!("  by rule: {}", parts.join(", "));
            }
        }
        Err(e) => {
            eprintln!("analyze: {e}");
            std::process::exit(2);
        }
    }
}

fn default_config_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join("configs.toml")))
        .unwrap_or_else(|| PathBuf::from("configs.toml"))
}

fn main() {
    let mut port: u16 = 8090;
    let mut web_root: Option<PathBuf> = None;
    let mut config_arg: Option<PathBuf> = None;
    let mut record_path: Option<PathBuf> = None;
    let mut replay_file: Option<String> = None;
    let mut analyze_file: Option<String> = None;
    let mut send_cmd: Option<String> = None;
    let mut want_debug = false;
    let mut pace = false;
    // `--replay FILE --serve` feeds the capture into the live WebUI instead of
    // printing alerts to the console: same detector, same debug cards, so a
    // recorded session can be inspected in the browser.
    let mut serve_replay = false;

    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--port" => {
                i += 1;
                if let Some(v) = args.get(i).and_then(|v| v.parse().ok()) {
                    port = v;
                }
            }
            "--web-root" => {
                i += 1;
                web_root = args.get(i).map(PathBuf::from);
            }
            "--config" => {
                i += 1;
                config_arg = args.get(i).map(PathBuf::from);
            }
            "--record" => {
                i += 1;
                record_path = args.get(i).map(PathBuf::from);
            }
            "--replay" => {
                i += 1;
                replay_file = args.get(i).cloned();
            }
            "--analyze" => {
                i += 1;
                analyze_file = args.get(i).cloned();
            }
            // Recording is opt-in now; the flag is still accepted so existing
            // scripts (smoke-test.bat) keep working unchanged.
            "--no-record" => {}
            "--debug" => want_debug = true,
            "--pace" => pace = true,
            "--serve" => serve_replay = true,
            "--send-cmd" => {
                i += 1;
                send_cmd = args.get(i).cloned();
            }
            other => eprintln!("l4ac: ignoring unknown argument {other}"),
        }
        i += 1;
    }

    if let Some(text) = send_cmd {
        let queue = match CmdQueue::create() {
            Some(queue) => queue,
            None => {
                eprintln!("send-cmd: cannot open {}. Try running with the same rights as the game server.", l4ac::cmd::command_name());
                std::process::exit(2);
            }
        };
        if !queue.push(&text) {
            eprintln!("send-cmd: queue is full, command dropped");
            std::process::exit(2);
        }
        // wait for the extension to consume it; a short timeout keeps `--send-cmd`
        // usable in scripts even when the server is not running
        let deadline = Instant::now() + Duration::from_secs(6);
        while queue.pending() > 0 && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
        }
        let left = queue.pending();
        if left > 0 {
            eprintln!("send-cmd: extension did not consume the command ({left} pending)");
            std::process::exit(1);
        }
        println!("send-cmd: delivered {text:?}");
        return;
    }

    let config_path = config_arg.clone().unwrap_or_else(default_config_path);
    let mut config = Config::load(&config_path);
    if !config_path.exists() {
        if let Err(e) = config.save(&config_path) {
            eprintln!(
                "config: cannot write defaults to {}: {e}",
                config_path.display()
            );
        }
    }
    // `--debug` forces the feed on for this run without rewriting the file, so a
    // one-off diagnostic session does not leave debug enabled for the next start.
    if want_debug {
        config.debug = true;
    }

    if let Some(file) = analyze_file {
        analyze_session(&file, want_debug);
        return;
    }

    if let Some(file) = replay_file {
        if serve_replay {
            replay_into_web(&file, config, port, web_root.clone(), config_path, pace);
            return;
        }
        println!(
            "replay: kick_vl={} weights={} file={}",
            config.kick_vl,
            config.weights.len(),
            file
        );
        replay_session(&file, config.kick_vl, pace, &config.weights);
        return;
    }

    // The CLI keeps its human-facing banner on stdout (a console exists here);
    // everything after `start` goes through the logger, which is stdout unless
    // the caller configured a log file.
    println!(
        "l4ac {} live (shm {}, port {})",
        env!("CARGO_PKG_VERSION"),
        serve::map_name(),
        port
    );
    let options = serve::Options {
        port,
        web_root,
        config,
        config_path,
        record: record_path,
        debug: want_debug,
        log: None,
    };
    match serve::start(options) {
        Ok(handle) => handle.wait(),
        Err(e) => {
            eprintln!("[l4ac] {e}");
            std::process::exit(2);
        }
    }
}
