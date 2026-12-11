//! `l4ac-sim` — synthetic producer for the L4AC detector.
//!
//! Creates the shared-memory event ring itself (the mapping a real L4D2
//! server + MetaMod extension would create), then replays a recorded capture
//! or a hand-written scenario into it, so `l4ac.exe` can be exercised with no
//! game server and no player.
//!
//! ```text
//! l4ac-sim --capture tests/replay/capture/plain_aimbot.jsonl --fast \
//!          --name 'Local\L4AC_Shm_simtest'
//! ```

mod scenario;
mod shm;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use l4ac::replay;
use scenario::{parse_scenario, Scenario, SimEvent, DEFAULT_MAP, SLOT_NONE, SLOT_SERVER};
use shm::{Mapping, DEFAULT_CAPACITY, DEFAULT_NAME};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const DEFAULT_CONSUMER_TIMEOUT_MS: u64 = 10_000;
const WRITE_ATTEMPTS: u32 = 100;

fn main() {
    std::process::exit(run());
}

fn usage() -> &'static str {
    "usage:\n  \
     l4ac-sim --capture FILE [--name NAME] [--fast] [--speed N] [--loop] [--hold]\n           \
     [--print] [--no-wait] [--consumer-timeout MS] [--capacity BYTES]\n  \
     l4ac-sim --scenario FILE [same flags]\n  \
     l4ac-sim --version | --help\n\
     \n\
     flags:\n  \
     --capture FILE        replay a recorder capture (session .jsonl)\n  \
     --scenario FILE       replay a line-oriented scenario file\n  \
     --name NAME           mapping name (default: $L4AC_SHM_NAME or Local\\L4AC_Shm_v1)\n  \
     --fast                no pacing, write as fast as the ring drains\n  \
     --speed N            pacing multiplier (default 1.0)\n  \
     --loop                restart the session after the last event\n  \
     --hold                stay alive (heartbeat only) after the last event\n  \
     --print               print every record written\n  \
     --no-wait             do not wait for the consumer to attach\n  \
     --consumer-timeout MS how long to wait for the consumer (default 10000)\n  \
     --capacity BYTES      ring size, 64..=64MiB, multiple of 8 (default 1MiB)\n"
}

struct Args {
    capture: Option<PathBuf>,
    scenario: Option<PathBuf>,
    name: Option<String>,
    fast: bool,
    speed: f64,
    looping: bool,
    hold: bool,
    print: bool,
    no_wait: bool,
    consumer_timeout_ms: u64,
    capacity: u32,
}

impl Default for Args {
    fn default() -> Self {
        Args {
            capture: None,
            scenario: None,
            name: None,
            fast: false,
            speed: 1.0,
            looping: false,
            hold: false,
            print: false,
            no_wait: false,
            consumer_timeout_ms: DEFAULT_CONSUMER_TIMEOUT_MS,
            capacity: DEFAULT_CAPACITY,
        }
    }
}

fn take_value(args: &[String], index: &mut usize, flag: &str) -> Result<String, String> {
    *index += 1;
    args.get(*index)
        .cloned()
        .ok_or_else(|| format!("{flag} needs a value"))
}

fn parse_args(raw: &[String]) -> Result<Option<Args>, String> {
    let mut args = Args::default();
    let mut index = 0;
    while index < raw.len() {
        match raw[index].as_str() {
            "--capture" => {
                args.capture = Some(PathBuf::from(take_value(raw, &mut index, "--capture")?));
            }
            "--scenario" => {
                args.scenario = Some(PathBuf::from(take_value(raw, &mut index, "--scenario")?));
            }
            "--name" => {
                args.name = Some(take_value(raw, &mut index, "--name")?);
            }
            "--fast" => args.fast = true,
            "--speed" => {
                let value = take_value(raw, &mut index, "--speed")?;
                let speed: f64 = value
                    .parse()
                    .map_err(|_| format!("bad --speed `{value}`"))?;
                if !speed.is_finite() || speed <= 0.0 {
                    return Err(format!("--speed must be > 0, got {value}"));
                }
                args.speed = speed;
            }
            "--loop" => args.looping = true,
            "--hold" => args.hold = true,
            "--print" => args.print = true,
            "--no-wait" => args.no_wait = true,
            "--consumer-timeout" => {
                let value = take_value(raw, &mut index, "--consumer-timeout")?;
                args.consumer_timeout_ms = value
                    .parse()
                    .map_err(|_| format!("bad --consumer-timeout `{value}`"))?;
            }
            "--capacity" => {
                let value = take_value(raw, &mut index, "--capacity")?;
                args.capacity = value
                    .parse()
                    .map_err(|_| format!("bad --capacity `{value}`"))?;
            }
            "--version" => {
                println!("l4ac-sim {VERSION}");
                return Ok(None);
            }
            "--help" | "-h" => {
                print!("{}", usage());
                return Ok(None);
            }
            other => return Err(format!("unknown argument `{other}`")),
        }
        index += 1;
    }

    match (&args.capture, &args.scenario) {
        (Some(_), Some(_)) => {
            return Err("--capture and --scenario are mutually exclusive".to_string())
        }
        (None, None) => {
            return Err("one of --capture or --scenario is required".to_string())
        }
        _ => {}
    }
    if let Some(name) = &args.name {
        if name.is_empty() {
            return Err("--name must not be empty".to_string());
        }
    }
    Ok(Some(args))
}

/// Everything the emitter needs, independent of where it came from.
struct Plan {
    events: Vec<SimEvent>,
    map: String,
    tick_interval: f32,
    max_clients: u32,
    player_count: u32,
    damaged: usize,
}

fn capture_plan(path: &Path) -> Result<Plan, String> {
    let capture = replay::load_session(path)?;
    let mut events = Vec::with_capacity(capture.events.len());
    let mut map = DEFAULT_MAP.to_string();
    let mut max_clients = 0u32;
    let mut slots: BTreeSet<u32> = BTreeSet::new();
    let mut last_tick = 0u32;
    // Pacing is relative to the first record: recordings carry absolute
    // GetTickCount64 values, which must not turn into a multi-day sleep.
    let first_t = capture.events.first().map(|event| event.t).unwrap_or(0);

    for event in &capture.events {
        let tick = if event.tick != 0 {
            event.tick
        } else {
            ((event.t as u32 as u64) * 30 / 1000) as u32
        };
        let tick = tick.max(last_tick);
        last_tick = tick;
        if event.etype == scenario::EV_LEVEL_INIT && !event.text.trim().is_empty() {
            map = event.text.trim().to_string();
        }
        if event.etype == scenario::EV_SERVER_ACTIVATE {
            if let Some(clients) = text_value(&event.text, "maxclients")
                .and_then(|value| value.parse::<u32>().ok())
            {
                if clients != 0 {
                    max_clients = clients;
                }
            }
        }
        if event.slot != SLOT_NONE && event.slot != SLOT_SERVER {
            slots.insert(event.slot);
        }
        events.push(SimEvent {
            t_ms: event.t.saturating_sub(first_t),
            etype: event.etype,
            slot: event.slot,
            tick,
            steamid: 0,
            text: event.text.clone(),
        });
    }

    Ok(Plan {
        events,
        map,
        tick_interval: 1.0 / 30.0,
        max_clients,
        player_count: slots.len() as u32,
        damaged: capture.damaged.len(),
    })
}

fn scenario_plan(path: &Path) -> Result<Plan, String> {
    let source = std::fs::read_to_string(path)
        .map_err(|error| format!("{}: {error}", path.display()))?;
    let Scenario {
        map,
        max_clients,
        tick_interval,
        players,
        events,
    } = parse_scenario(&source).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(Plan {
        events,
        map,
        tick_interval,
        max_clients,
        player_count: players.len() as u32,
        damaged: 0,
    })
}

fn text_value(text: &str, key: &str) -> Option<String> {
    text.split_whitespace()
        .find_map(|field| field.strip_prefix(key)?.strip_prefix('='))
        .map(str::to_string)
}

fn type_name(etype: u16) -> &'static str {
    match etype {
        1 => "HEARTBEAT",
        2 => "CLIENT_COMMAND",
        3 => "LEVEL_INIT",
        4 => "SERVER_ACTIVATE",
        5 => "PLAYER_CONNECT",
        6 => "PLAYER_DISCONNECT",
        7 => "LOG",
        8 => "USERCMD_BATCH",
        9 => "USERCMD",
        10 => "PLAYER_INFO",
        11 => "PLAYER_EYE",
        12 => "PLAYER_HIT",
        _ => "UNKNOWN",
    }
}

/// Header fields the heartbeat thread republishes once a second.
struct HeaderState {
    map: String,
    tick_interval: f32,
    max_clients: u32,
}

/// Writer -> heartbeat-thread handover. The writer only bumps atomics apart
/// from the rare LEVEL_INIT/SERVER_ACTIVATE metadata update.
struct Progress {
    tick: AtomicU32,
    players: AtomicU32,
    info: Mutex<HeaderState>,
    stop: AtomicBool,
}

fn run() -> i32 {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&raw) {
        Ok(Some(args)) => args,
        Ok(None) => return 0,
        Err(error) => {
            eprintln!("sim: {error}");
            eprint!("{}", usage());
            return 2;
        }
    };

    let plan = match (&args.capture, &args.scenario) {
        (Some(path), _) => match capture_plan(path) {
            Ok(plan) => plan,
            Err(error) => {
                eprintln!("sim: {error}");
                return 1;
            }
        },
        (None, Some(path)) => match scenario_plan(path) {
            Ok(plan) => plan,
            Err(error) => {
                eprintln!("sim: {error}");
                return 2;
            }
        },
        (None, None) => unreachable!("validated by parse_args"),
    };

    let name = args
        .name
        .clone()
        .or_else(|| {
            std::env::var("L4AC_SHM_NAME")
                .ok()
                .filter(|value| !value.is_empty())
        })
        .unwrap_or_else(|| DEFAULT_NAME.to_string());

    let mapping = match Mapping::create(&name, args.capacity) {
        Ok(mapping) => Arc::new(mapping),
        Err(error) => {
            eprintln!("sim: {error}");
            return 1;
        }
    };
    if plan.damaged > 0 {
        println!(
            "sim: {} damaged capture line(s) skipped",
            plan.damaged
        );
    }

    // Publish name/map/players/heartbeat immediately, like Create() followed
    // by UpdateServerInfo() + Heartbeat() in the extension.
    let header = HeaderState {
        map: plan.map.clone(),
        tick_interval: plan.tick_interval,
        max_clients: plan.max_clients,
    };
    mapping.update_server_info(
        &header.map,
        0,
        header.tick_interval,
        header.max_clients,
        plan.player_count,
    );
    mapping.heartbeat();

    if !args.no_wait {
        // The consumer sets read_pos = write_pos when it attaches, so anything
        // written earlier would be silently discarded.
        let deadline = Instant::now() + Duration::from_millis(args.consumer_timeout_ms);
        loop {
            if mapping.consumer_heartbeat() != 0 {
                break;
            }
            if Instant::now() >= deadline {
                eprintln!(
                    "sim: no consumer attached on {} (start l4ac with L4AC_SHM_NAME={})",
                    mapping.name(),
                    mapping.name()
                );
                mapping.shutdown();
                return 1;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }

    let progress = Arc::new(Progress {
        tick: AtomicU32::new(0),
        players: AtomicU32::new(plan.player_count),
        info: Mutex::new(header),
        stop: AtomicBool::new(false),
    });
    let heartbeat = {
        let mapping = Arc::clone(&mapping);
        let progress = Arc::clone(&progress);
        thread::spawn(move || heartbeat_loop(&mapping, &progress))
    };

    let started = Instant::now();
    let mut seq: u64 = 0;
    let mut sent: u64 = 0;
    let mut dropped: u64 = 0;
    let mut last_tick: u32 = 0;
    let mut tick_shift: u32 = 0;

    loop {
        let mut previous_t: Option<u64> = Some(0);
        for event in &plan.events {
            if let Some(previous) = previous_t {
                let delta = event.t_ms.saturating_sub(previous);
                if !args.fast && delta > 0 {
                    let seconds = (delta as f64) / 1000.0 / args.speed;
                    thread::sleep(Duration::from_secs_f64(seconds));
                }
            }
            previous_t = Some(event.t_ms);

            let tick = event
                .tick
                .saturating_add(tick_shift)
                .max(last_tick);
            last_tick = tick;
            progress.tick.store(tick, Ordering::Relaxed);

            let ok = send_with_retry(
                &mapping,
                event.etype,
                0,
                tick,
                event.slot,
                event.steamid,
                event.text.as_bytes(),
            );
            seq += 1;
            if ok {
                sent += 1;
                if args.print {
                    println!(
                        "[{seq}] {} slot={} tick={} {}",
                        type_name(event.etype),
                        event.slot,
                        tick,
                        event.text
                    );
                }
                // A capture may carry its own lead-in records; keep the
                // heartbeat metadata truthful about them too.
                match event.etype {
                    scenario::EV_LEVEL_INIT => {
                        let map = event.text.trim();
                        if !map.is_empty() {
                            lock_info(&progress).map = map.to_string();
                        }
                    }
                    scenario::EV_SERVER_ACTIVATE => {
                        if let Some(clients) = text_value(&event.text, "maxclients")
                            .and_then(|value| value.parse::<u32>().ok())
                        {
                            if clients != 0 {
                                lock_info(&progress).max_clients = clients;
                            }
                        }
                    }
                    _ => {}
                }
            } else {
                dropped += 1;
            }
        }

        if !args.looping || plan.events.is_empty() {
            break;
        }
        let first = plan.events.first().map(|event| event.tick).unwrap_or(0);
        let last = plan.events.iter().map(|event| event.tick).max().unwrap_or(0);
        tick_shift = tick_shift.saturating_add(last.saturating_sub(first).saturating_add(1));
    }

    if args.hold {
        loop {
            thread::sleep(Duration::from_millis(250));
        }
    }

    // Let the detector drain the tail before we mark the mapping dead: once
    // producer_pid goes to zero the reader discards whatever it has not read.
    thread::sleep(Duration::from_millis(300));
    let elapsed = started.elapsed().as_secs_f64();
    progress.stop.store(true, Ordering::Release);
    let _ = heartbeat.join();
    mapping.shutdown();
    drop(progress);
    drop(mapping);

    println!(
        "sim: {} event(s) in {:.2} s, dropped {}",
        sent + dropped,
        elapsed,
        dropped
    );
    0
}

fn lock_info(progress: &Progress) -> std::sync::MutexGuard<'_, HeaderState> {
    match progress.info.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn heartbeat_loop(mapping: &Mapping, progress: &Progress) {
    let mut last = Instant::now();
    while !progress.stop.load(Ordering::Acquire) {
        thread::sleep(Duration::from_millis(50));
        if progress.stop.load(Ordering::Acquire) {
            break;
        }
        if last.elapsed() < Duration::from_millis(1000) {
            continue;
        }
        last = Instant::now();
        let (map, tick_interval, max_clients) = {
            let info = lock_info(progress);
            (info.map.clone(), info.tick_interval, info.max_clients)
        };
        mapping.update_server_info(
            &map,
            progress.tick.load(Ordering::Relaxed),
            tick_interval,
            max_clients,
            progress.players.load(Ordering::Relaxed),
        );
        mapping.heartbeat();
    }
}

/// `Write()` reports a full ring as a dropped record; the writer retries a
/// full ring a bounded number of times before counting the event as dropped.
#[allow(clippy::too_many_arguments)]
fn send_with_retry(
    mapping: &Mapping,
    etype: u16,
    flags: u16,
    tick: u32,
    slot: u32,
    steamid: u64,
    payload: &[u8],
) -> bool {
    for attempt in 0..WRITE_ATTEMPTS {
        if mapping.write(etype, flags, tick, slot, steamid, payload) {
            return true;
        }
        if attempt + 1 < WRITE_ATTEMPTS {
            thread::sleep(Duration::from_millis(1));
        }
    }
    false
}
