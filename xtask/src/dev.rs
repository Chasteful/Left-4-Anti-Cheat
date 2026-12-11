//! `xtask dev` -- one verb per line of the development loop.
//!
//! The point is that a script (or a person) never has to ask "did it work?":
//! every verb prints one JSON object as its last stdout line, with `ok`,
//! `changed`, the process ids it touched, the URL to look at and a list of
//! errors. Exit code is 0 only when `ok` is true.
//!
//! ```text
//! cargo run -p xtask -- dev build --rust-only
//! cargo run -p xtask -- dev deploy          # copy dist/ onto the DS, restart it
//! cargo run -p xtask -- dev feed --capture tests/replay/capture/legit.jsonl
//! cargo run -p xtask -- dev rcon "sm plugins list"
//! ```

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

use crate::{info, run_live, step, Fail, Repo, R};

const DETACHED_PROCESS: u32 = 0x0000_0008;

// ---------------------------------------------------------------------------
// report
// ---------------------------------------------------------------------------

struct Report {
    ok: bool,
    verb: String,
    changed: u64,
    pids: BTreeMap<String, Vec<u32>>,
    url: Option<String>,
    errors: Vec<String>,
    data: Vec<(String, String)>,
}

impl Report {
    fn new(verb: &str) -> Report {
        Report {
            ok: true,
            verb: verb.to_string(),
            changed: 0,
            pids: BTreeMap::new(),
            url: None,
            errors: Vec::new(),
            data: Vec::new(),
        }
    }

    fn err(&mut self, msg: impl Into<String>) {
        self.ok = false;
        self.errors.push(msg.into());
    }

    fn data_num(&mut self, key: &str, value: u64) {
        self.data.push((key.to_string(), value.to_string()));
    }

    fn data_str(&mut self, key: &str, value: &str) {
        self.data.push((key.to_string(), json_str(value)));
    }

    fn to_json(&self) -> String {
        let mut out = String::from("{");
        out.push_str(&format!("\"ok\":{},", if self.ok { "true" } else { "false" }));
        out.push_str(&format!("\"verb\":{},", json_str(&self.verb)));
        out.push_str(&format!("\"changed\":{},", self.changed));
        let pids: Vec<String> = self
            .pids
            .iter()
            .map(|(name, ids)| {
                let ids: Vec<String> = ids.iter().map(|i| i.to_string()).collect();
                format!("{}:[{}]", json_str(name), ids.join(","))
            })
            .collect();
        out.push_str(&format!("\"pids\":{{{}}},", pids.join(",")));
        out.push_str(&format!(
            "\"url\":{},",
            self.url.as_deref().map(json_str).unwrap_or_else(|| "null".into())
        ));
        let errors: Vec<String> = self.errors.iter().map(|e| json_str(e)).collect();
        out.push_str(&format!("\"errors\":[{}],", errors.join(",")));
        let data: Vec<String> = self
            .data
            .iter()
            .map(|(k, v)| format!("{}:{}", json_str(k), v))
            .collect();
        out.push_str("\"data\":{");
        out.push_str(&data.join(","));
        out.push_str("}}");
        out
    }
}

fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn emit(report: Report) -> R<()> {
    println!("{}", report.to_json());
    if report.ok {
        Ok(())
    } else {
        Err(Fail::Error(format!(
            "dev {}: {}",
            report.verb,
            report.errors.join("; ")
        )))
    }
}

// ---------------------------------------------------------------------------
// router
// ---------------------------------------------------------------------------

pub fn cmd_dev(args: &[String]) -> R<()> {
    let repo = Repo::find()?;
    let Some(verb) = args.first() else {
        return Err(Fail::Usage(
            "usage: dev build|deploy|start|run|stop|health|feed|log|rcon ...".into(),
        ));
    };
    let rest = &args[1..];
    let report = match verb.as_str() {
        "build" => dev_build(&repo, rest),
        "deploy" => dev_deploy(&repo, rest),
        "start" | "run" => dev_start(&repo, rest),
        "stop" => dev_stop(&repo),
        "health" => dev_health(&repo, rest),
        "feed" => dev_feed(&repo, rest),
        "log" => dev_log(&repo, rest),
        "rcon" => dev_rcon(&repo, rest),
        other => {
            return Err(Fail::Usage(format!(
                "unknown dev verb `{other}` (build|deploy|start|stop|health|feed|log|rcon)"
            )))
        }
    };
    emit(report)
}

// ---------------------------------------------------------------------------
// processes
// ---------------------------------------------------------------------------

/// `(process name, pid)` for the three programs this loop owns.
fn ps_list() -> Vec<(String, u32)> {
    let script = "Get-Process -Name srcds,l4ac,l4ac-sim -ErrorAction SilentlyContinue | \
                  ForEach-Object { \"$($_.ProcessName) $($_.Id)\" }";
    let Some(ps) = crate::which("powershell") else {
        return Vec::new();
    };
    let mut cmd = Command::new(ps);
    cmd.args(["-NoProfile", "-Command", script]);
    let Ok(out) = cmd.output() else {
        return Vec::new();
    };
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| {
            let (name, id) = line.trim().rsplit_once(' ')?;
            Some((name.to_ascii_lowercase(), id.parse().ok()?))
        })
        .collect()
}

fn pids_of(procs: &[(String, u32)], names: &[&str]) -> Vec<u32> {
    procs
        .iter()
        .filter(|(n, _)| names.iter().any(|want| want.eq_ignore_ascii_case(n)))
        .map(|(_, id)| *id)
        .collect()
}

/// taskkill every instance; returns what is still alive afterwards.
fn kill(names: &[&str]) -> Vec<u32> {
    for name in names {
        let _ = Command::new("taskkill")
            .args(["/IM", &format!("{name}.exe"), "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let alive = pids_of(&ps_list(), names);
        if alive.is_empty() || Instant::now() > deadline {
            return alive;
        }
        sleep(Duration::from_millis(200));
    }
}

fn spawn_detached(
    exe: &Path,
    args: &[OsString],
    cwd: &Path,
    log: &Path,
    envs: &[(&str, String)],
) -> R<u32> {
    if let Some(dir) = log.parent() {
        fs::create_dir_all(dir).map_err(|e| Fail::Error(format!("{}: {e}", dir.display())))?;
    }
    let out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)
        .map_err(|e| Fail::Error(format!("{}: {e}", log.display())))?;
    let err = out
        .try_clone()
        .map_err(|e| Fail::Error(format!("{}: {e}", log.display())))?;
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .current_dir(cwd)
        .envs(envs.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(DETACHED_PROCESS);
    }
    let child = cmd
        .spawn()
        .map_err(|e| Fail::Error(format!("cannot start {}: {e}", exe.display())))?;
    Ok(child.id())
}

// ---------------------------------------------------------------------------
// paths and config
// ---------------------------------------------------------------------------

fn server_dir(repo: &Repo) -> PathBuf {
    repo.path("server.dir", "C:/Community/l4d2-ds")
}

fn game_dir(server: &Path) -> PathBuf {
    server.join("left4dead2")
}

fn detector_port(repo: &Repo) -> u16 {
    repo.get("server.detector_port", "8090").parse().unwrap_or(8090)
}

fn shm_name(repo: &Repo) -> String {
    repo.get("dev.shm_name", "Local\\\\L4AC_Shm_dev")
}

fn detector_url(repo: &Repo) -> String {
    format!("http://127.0.0.1:{}", detector_port(repo))
}

fn dist_detector(repo: &Repo) -> PathBuf {
    repo.dist().join("l4ac/l4ac.exe")
}

// ---------------------------------------------------------------------------
// verbs
// ---------------------------------------------------------------------------

fn dev_build(repo: &Repo, args: &[String]) -> Report {
    let mut report = Report::new("build");
    let watch = [
        repo.dist().join("l4ac/l4ac.exe"),
        repo.dist().join("l4ac/addons/Left4AntiCheat/bin/l4ac_mm.dll"),
    ];
    let before: Vec<Option<u64>> = watch.iter().map(|p| mtime(p)).collect();
    let argv: Vec<String> = args.to_vec();
    match crate::cmd_build(&argv) {
        Ok(()) => {}
        Err(Fail::Usage(m)) | Err(Fail::Error(m)) | Err(Fail::Missing(m)) => report.err(m),
    }
    report.changed = watch
        .iter()
        .zip(before.iter())
        .filter(|(path, old)| mtime(path) != **old)
        .count() as u64;
    report.data_str("dist", &repo.dist().join("l4ac").display().to_string());
    report
}

fn dev_deploy(repo: &Repo, args: &[String]) -> Report {
    let mut report = Report::new("deploy");
    let mut server = server_dir(repo);
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--server" => {
                if let Some(v) = args.get(i + 1) {
                    server = PathBuf::from(v);
                    i += 1;
                }
            }
            other => report.err(format!("unknown deploy flag `{other}`")),
        }
        i += 1;
    }

    let dll = repo
        .dist()
        .join("l4ac/addons/Left4AntiCheat/bin/l4ac_mm.dll");
    let vdf = repo.dist().join("l4ac/addons/metamod/l4ac.vdf");
    let exe = dist_detector(repo);
    let configs = repo.dist().join("l4ac/configs.toml");
    for required in [&dll, &vdf, &exe] {
        if !required.is_file() {
            report.err(format!(
                "{} is missing -- run `xtask dev build` first",
                required.display()
            ));
        }
    }
    let addons = game_dir(&server).join("addons");
    if !addons.is_dir() {
        report.err(format!(
            "{} does not look like a L4D2 server (no left4dead2/addons)",
            server.display()
        ));
    }
    if !report.ok {
        return report;
    }

    let procs = ps_list();
    let was_server = !pids_of(&procs, &["srcds"]).is_empty();
    let was_detector = !pids_of(&procs, &["l4ac"]).is_empty();
    report.pids.insert("before".into(), procs.iter().map(|(_, id)| *id).collect());
    if was_server || was_detector {
        step("stopping the running stack");
        let alive = kill(&["srcds", "l4ac"]);
        if !alive.is_empty() {
            report.err(format!("still running after taskkill: {alive:?}"));
            return report;
        }
    }

    let copies: Vec<(PathBuf, PathBuf)> = vec![
        (dll, addons.join("l4ac/bin/l4ac_mm.dll")),
        (vdf, addons.join("metamod/l4ac.vdf")),
        (exe.clone(), addons.join("l4ac/l4ac.exe")),
    ];
    for (from, to) in &copies {
        match copy(from, to) {
            Ok(()) => report.changed += 1,
            Err(e) => report.err(e),
        }
    }
    let dest_config = addons.join("l4ac/configs.toml");
    if !dest_config.is_file() && configs.is_file() {
        match copy(&configs, &dest_config) {
            Ok(()) => report.changed += 1,
            Err(e) => report.err(e),
        }
    }
    if !report.ok {
        return report;
    }

    if was_server {
        step("restarting the server");
        let pid = match start_server(repo, &server) {
            Ok(pid) => pid,
            Err(Fail::Usage(m)) | Err(Fail::Error(m)) | Err(Fail::Missing(m)) => {
                report.err(m);
                return report;
            }
        };
        report.pids.insert("srcds".into(), vec![pid]);
        report.data_str("server_log", &server.join("l4ac-dev-srcds.log").display().to_string());
        match wait_process("srcds", Duration::from_secs(20)) {
            Ok(()) => info("srcds restarted"),
            Err(e) => report.err(e),
        }
    }
    if was_detector {
        let pid = match start_detector(repo) {
            Ok(pid) => pid,
            Err(Fail::Usage(m)) | Err(Fail::Error(m)) | Err(Fail::Missing(m)) => {
                report.err(m);
                return report;
            }
        };
        report.pids.insert("l4ac".into(), vec![pid]);
        report.url = Some(detector_url(repo));
        match wait_http(&detector_url(repo), Duration::from_secs(15)) {
            Ok(body) => report.data_str("health", &body),
            Err(e) => report.err(e),
        }
    }
    report.data_str("server", &server.display().to_string());
    report
}

fn dev_start(repo: &Repo, args: &[String]) -> Report {
    let mut report = Report::new("start");
    let mut want_server = true;
    let mut want_detector = true;
    for arg in args {
        match arg.as_str() {
            "--server-only" => want_detector = false,
            "--detector-only" => want_server = false,
            other => report.err(format!("unknown start flag `{other}`")),
        }
    }
    if !report.ok {
        return report;
    }
    let server = server_dir(repo);
    let procs = ps_list();

    if want_server {
        let running = pids_of(&procs, &["srcds"]);
        if running.is_empty() {
            match start_server(repo, &server) {
                Ok(pid) => {
                    report.pids.insert("srcds".into(), vec![pid]);
                    report.data_str(
                        "server_log",
                        &server.join("l4ac-dev-srcds.log").display().to_string(),
                    );
                    match wait_process("srcds", Duration::from_secs(20)) {
                        Ok(()) => info("srcds is up (map load continues in the background)"),
                        Err(e) => report.err(e),
                    }
                }
                Err(Fail::Usage(m)) | Err(Fail::Error(m)) | Err(Fail::Missing(m)) => {
                    report.err(m)
                }
            }
        } else {
            report.pids.insert("srcds".into(), running);
            info("srcds already running");
        }
    }

    if want_detector {
        let running = pids_of(&ps_list(), &["l4ac"]);
        if running.is_empty() {
            match start_detector(repo) {
                Ok(pid) => report.pids.insert("l4ac".into(), vec![pid]),
                Err(Fail::Usage(m)) | Err(Fail::Error(m)) | Err(Fail::Missing(m)) => {
                    report.err(m);
                    None
                }
            };
        } else {
            report.pids.insert("l4ac".into(), running);
        }
        report.url = Some(detector_url(repo));
        match wait_http(&detector_url(repo), Duration::from_secs(20)) {
            Ok(body) => report.data_str("health", &body),
            Err(e) => report.err(e),
        }
    }
    report
}

fn dev_stop(repo: &Repo) -> Report {
    let mut report = Report::new("stop");
    let _ = repo;
    step("stopping srcds + l4ac");
    let alive = kill(&["srcds", "l4ac"]);
    report.changed = 1;
    if !alive.is_empty() {
        report.err(format!("still running after taskkill: {alive:?}"));
    }
    report.data_str("pids_left", &format!("{alive:?}"));
    report
}

fn dev_health(repo: &Repo, args: &[String]) -> Report {
    let mut report = Report::new("health");
    let url = args
        .iter()
        .position(|a| a == "--url")
        .and_then(|i| args.get(i + 1).cloned())
        .unwrap_or_else(|| detector_url(repo));
    report.url = Some(url.clone());
    let procs = ps_list();
    let server = pids_of(&procs, &["srcds"]);
    let detector = pids_of(&procs, &["l4ac"]);
    let sim = pids_of(&procs, &["l4ac-sim"]);
    report.data_num("server_running", u64::from(!server.is_empty()));
    report.data_num("detector_running", u64::from(!detector.is_empty()));
    report.data_num("sim_running", u64::from(!sim.is_empty()));
    if !server.is_empty() {
        report.pids.insert("srcds".into(), server);
    }
    if !detector.is_empty() {
        report.pids.insert("l4ac".into(), detector);
    }
    if !sim.is_empty() {
        report.pids.insert("l4ac-sim".into(), sim);
    }
    match wait_http(&url, Duration::from_secs(5)) {
        Ok(body) => report.data_str("http", &body),
        Err(e) => report.err(e),
    }
    report
}

fn dev_feed(repo: &Repo, args: &[String]) -> Report {
    let mut report = Report::new("feed");
    let mut capture: Option<PathBuf> = None;
    let mut scenario: Option<PathBuf> = None;
    let mut shm: Option<String> = None;
    let mut passthrough: Vec<OsString> = Vec::new();
    let mut wait = false;
    let mut i = 0;
    while i < args.len() {
        let value = |i: usize| args.get(i + 1).map(|s| s.to_string());
        match args[i].as_str() {
            "--capture" => {
                capture = value(i).map(PathBuf::from);
                i += 2;
            }
            "--scenario" => {
                scenario = value(i).map(PathBuf::from);
                i += 2;
            }
            "--shm" => {
                shm = value(i);
                i += 2;
            }
            "--fast" => {
                passthrough.push("--fast".into());
                i += 1;
            }
            "--loop" => {
                passthrough.push("--loop".into());
                i += 1;
            }
            "--print" => {
                passthrough.push("--print".into());
                i += 1;
            }
            "--wait" => {
                wait = true;
                i += 1;
            }
            "--speed" => {
                if let Some(v) = value(i) {
                    passthrough.push("--speed".into());
                    passthrough.push(v.into());
                }
                i += 2;
            }
            other => {
                report.err(format!("unknown feed flag `{other}`"));
                i += 1;
            }
        }
    }
    if capture.is_none() && scenario.is_none() {
        report.err("feed needs --capture FILE or --scenario FILE");
    }
    if !report.ok {
        return report;
    }

    let input = capture.or(scenario).unwrap();
    let input = match resolve_input(repo, &input) {
        Some(p) => p,
        None => {
            report.err(format!("no such file: {}", input.display()));
            return report;
        }
    };
    if pids_of(&ps_list(), &["l4ac"]).is_empty() {
        report.err("the detector is not running -- run `xtask dev start` first");
        return report;
    }

    let exe = repo.root.join("target/release/l4ac-sim.exe");
    if !exe.is_file() {
        step("building l4ac-sim");
        let cargo = match crate::cargo_exe() {
            Some(c) => c,
            None => {
                report.err("cargo not found (https://rustup.rs)");
                return report;
            }
        };
        let out = match crate::run(
            &cargo,
            &["build", "--release", "-p", "l4ac-sim", "--quiet"],
        ) {
            Ok(o) => o,
            Err(Fail::Usage(m)) | Err(Fail::Error(m)) | Err(Fail::Missing(m)) => {
                report.err(m);
                return report;
            }
        };
        if out.code != 0 || !exe.is_file() {
            report.err(format!("cargo build -p l4ac-sim failed:\n{}", out.stderr));
            return report;
        }
    }

    let target = if input.extension().map(|e| e == "jsonl").unwrap_or(false) {
        "--capture"
    } else {
        "--scenario"
    };
    let mut sim_args: Vec<OsString> = vec![
        target.into(),
        input.as_os_str().to_os_string(),
        "--name".into(),
        shm.unwrap_or_else(|| shm_name(repo)).into(),
    ];
    sim_args.extend(passthrough);
    report.data_str("file", &input.display().to_string());

    if wait {
        step("replaying (Ctrl+C stops it)");
        match run_live(&exe, &sim_args, &repo.root) {
            Ok(()) => {}
            Err(Fail::Usage(m)) | Err(Fail::Error(m)) | Err(Fail::Missing(m)) => {
                report.err(m);
                return report;
            }
        }
        return report;
    }

    let log = repo.root.join("target/l4ac-sim.log");
    match spawn_detached(&exe, &sim_args, &repo.root, &log, &[]) {
        Ok(pid) => {
            report.changed = 1;
            report.pids.insert("l4ac-sim".into(), vec![pid]);
            report.data_str("log", &log.display().to_string());
        }
        Err(Fail::Usage(m)) | Err(Fail::Error(m)) | Err(Fail::Missing(m)) => report.err(m),
    }
    report
}

fn dev_log(repo: &Repo, args: &[String]) -> Report {
    let mut report = Report::new("log");
    let mut file = newest_log(repo);
    let mut lines = 40usize;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--file" => {
                if let Some(v) = args.get(i + 1) {
                    file = PathBuf::from(v);
                }
                i += 2;
            }
            "--lines" => {
                if let Some(v) = args.get(i + 1).and_then(|v| v.parse().ok()) {
                    lines = v;
                }
                i += 2;
            }
            other => {
                report.err(format!("unknown log flag `{other}`"));
                i += 1;
            }
        }
    }
    report.data_str("file", &file.display().to_string());
    let text = match fs::read_to_string(&file) {
        Ok(t) => t,
        Err(e) => {
            report.err(format!("{}: {e}", file.display()));
            return report;
        }
    };
    let all: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = all.len().saturating_sub(lines);
    let tail: Vec<String> = all[start..].iter().map(|l| json_str(l)).collect();
    report.data_num("total", all.len() as u64);
    report.data.push(("lines".into(), format!("[{}]", tail.join(","))));
    report
}

/// Which log `dev log` should tail without `--file`: recordings are opt-in
/// now, so prefer the newest `session*.jsonl` next to the detector and fall
/// back to the console log maintained by `l4ac-console.exe`.
fn newest_log(repo: &Repo) -> PathBuf {
    let dir = repo.dist().join("l4ac");
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    if let Ok(rd) = fs::read_dir(&dir) {
        for entry in rd.filter_map(|e| e.ok()) {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !(name.starts_with("session") && name.ends_with(".jsonl")) {
                continue;
            }
            let mtime = entry
                .metadata()
                .and_then(|m| m.modified())
                .unwrap_or(std::time::UNIX_EPOCH);
            let newer = best.as_ref().map(|(t, _)| mtime > *t).unwrap_or(true);
            if newer {
                best = Some((mtime, entry.path()));
            }
        }
    }
    best.map(|(_, p)| p)
        .unwrap_or_else(|| dir.join("l4ac-console.log"))
}

fn dev_rcon(repo: &Repo, args: &[String]) -> Report {
    let mut report = Report::new("rcon");
    let mut password = repo.get("server.rcon_password", "l4ac");
    let mut port: u16 = repo.get("server.port", "27015").parse().unwrap_or(27015);
    let mut command: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--password" => {
                if let Some(v) = args.get(i + 1) {
                    password = v.clone();
                }
                i += 2;
            }
            "--port" => {
                if let Some(v) = args.get(i + 1).and_then(|v| v.parse().ok()) {
                    port = v;
                }
                i += 2;
            }
            other => {
                command.push(other.to_string());
                i += 1;
            }
        }
    }
    if command.is_empty() {
        report.err("usage: dev rcon <command...>");
        return report;
    }
    let text = command.join(" ");
    report.data_str("command", &text);
    match rcon_exec("127.0.0.1", port, &password, &text) {
        Ok(response) => {
            report.data_str("response", &response);
            info(&response);
        }
        Err(e) => report.err(e),
    }
    report
}

// ---------------------------------------------------------------------------
// start helpers
// ---------------------------------------------------------------------------

fn start_server(repo: &Repo, server: &Path) -> R<u32> {
    let exe = server.join("srcds.exe");
    if !exe.is_file() {
        return Err(Fail::Error(format!(
            "{} not found -- set [server] dir in build.toml",
            exe.display()
        )));
    }
    let args: Vec<OsString> = vec![
        "-console".into(),
        "-game".into(),
        "left4dead2".into(),
        "-port".into(),
        repo.get("server.port", "27015").into(),
        "-usercon".into(),
        "+rcon_password".into(),
        repo.get("server.rcon_password", "l4ac").into(),
        "+map".into(),
        repo.get("server.map", "c1m1_hotel").into(),
        "+maxplayers".into(),
        repo.get("server.maxplayers", "8").into(),
    ];
    let extra = repo.get("server.extra_args", "");
    let args = args
        .into_iter()
        .chain(extra.split_whitespace().map(OsString::from))
        .collect::<Vec<_>>();
    let log = server.join("l4ac-dev-srcds.log");
    info(&format!("srcds {}", server.display()));
    spawn_detached(&exe, &args, server, &log, &[])
}

fn start_detector(repo: &Repo) -> R<u32> {
    let exe = dist_detector(repo);
    if !exe.is_file() {
        return Err(Fail::Error(format!(
            "{} is missing -- run `xtask dev build` first",
            exe.display()
        )));
    }
    let dir = repo.dist().join("l4ac");
    let port = detector_port(repo).to_string();
    let args: Vec<OsString> = vec!["--port".into(), port.into()];
    let log = dir.join("detector.log");
    let shm = shm_name(repo);
    let pid = spawn_detached(&exe, &args, &dir, &log, &[("L4AC_SHM_NAME", shm.clone())])?;
    info(&format!("detector {} (shm {shm})", detector_url(repo)));
    Ok(pid)
}

fn wait_process(name: &str, timeout: Duration) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if !pids_of(&ps_list(), &[name]).is_empty() {
            return Ok(());
        }
        sleep(Duration::from_millis(300));
    }
    Err(format!("{name} did not start within {}s", timeout.as_secs()))
}

fn wait_http(url: &str, timeout: Duration) -> Result<String, String> {
    let (host, port) = split_host(url)?;
    let deadline = Instant::now() + timeout;
    let mut last = String::new();
    while Instant::now() < deadline {
        match http_get(&host, port, "/api/health", Duration::from_millis(800)) {
            Ok((200, body)) => return Ok(body),
            Ok((code, body)) => last = format!("http {code}: {body}"),
            Err(e) => last = e,
        }
        sleep(Duration::from_millis(400));
    }
    Err(format!("no healthy response from {url}: {last}"))
}

// ---------------------------------------------------------------------------
// http
// ---------------------------------------------------------------------------

fn split_host(url: &str) -> Result<(String, u16), String> {
    let rest = url
        .strip_prefix("http://")
        .ok_or_else(|| format!("only http:// urls are supported: {url}"))?;
    let (host, port) = rest.split_once(':').unwrap_or((rest, "80"));
    Ok((host.trim_end_matches('/').to_string(), port.trim_end_matches('/').parse().unwrap_or(80)))
}

fn http_get(host: &str, port: u16, path: &str, timeout: Duration) -> Result<(u16, String), String> {
    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .map_err(|e| format!("bad address {host}:{port}: {e}"))?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("connect {addr}: {e}"))?;
    stream.set_read_timeout(Some(timeout)).ok();
    stream.set_write_timeout(Some(timeout)).ok();
    write!(
        stream,
        "GET {path} HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n"
    )
    .map_err(|e| format!("write: {e}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("read: {e}"))?;
    let text = String::from_utf8_lossy(&raw).into_owned();
    let (head, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| "malformed http response".to_string())?;
    let code: u16 = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|c| c.parse().ok())
        .ok_or_else(|| "malformed http status line".to_string())?;
    let body = if head.to_ascii_lowercase().contains("transfer-encoding: chunked") {
        dechunk(body)
    } else {
        body.to_string()
    };
    Ok((code, body.trim().to_string()))
}

fn dechunk(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    loop {
        let Some((size_line, tail)) = rest.split_once("\r\n") else {
            break;
        };
        let Ok(size) = usize::from_str_radix(size_line.split(';').next().unwrap_or("0").trim(), 16)
        else {
            break;
        };
        if size == 0 || tail.len() < size {
            break;
        }
        out.push_str(&tail[..size]);
        rest = tail[size..].trim_start_matches("\r\n");
    }
    out
}

// ---------------------------------------------------------------------------
// rcon
// ---------------------------------------------------------------------------

fn rcon_packet(id: i32, kind: i32, body: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len() + 14);
    let size = (body.len() + 10) as i32;
    out.extend_from_slice(&size.to_le_bytes());
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&kind.to_le_bytes());
    out.extend_from_slice(body.as_bytes());
    out.extend_from_slice(&[0, 0]);
    out
}

fn rcon_read(stream: &mut TcpStream) -> Result<(i32, i32, String), String> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).map_err(|e| format!("rcon read: {e}"))?;
    let size = i32::from_le_bytes(len);
    if !(10..=65536).contains(&size) {
        return Err(format!("rcon: bad packet size {size}"));
    }
    let mut buf = vec![0u8; size as usize];
    stream
        .read_exact(&mut buf)
        .map_err(|e| format!("rcon read: {e}"))?;
    let id = i32::from_le_bytes(buf[0..4].try_into().unwrap());
    let kind = i32::from_le_bytes(buf[4..8].try_into().unwrap());
    let body = String::from_utf8_lossy(&buf[8..buf.len() - 2]).into_owned();
    Ok((id, kind, body))
}

fn rcon_exec(host: &str, port: u16, password: &str, cmd: &str) -> Result<String, String> {
    let addr: SocketAddr = format!("{host}:{port}")
        .parse()
        .map_err(|e| format!("bad address: {e}"))?;
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
        .map_err(|e| format!("connect {addr}: {e} (is the server running with -usercon?)"))?;
    stream.set_read_timeout(Some(Duration::from_secs(3))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(3))).ok();

    stream
        .write_all(&rcon_packet(1, 3, password))
        .map_err(|e| format!("rcon auth: {e}"))?;
    let (id, _, _) = rcon_read(&mut stream)?;
    if id == -1 {
        return Err("rcon auth failed (wrong [server] rcon_password?)".into());
    }

    stream
        .write_all(&rcon_packet(2, 2, cmd))
        .map_err(|e| format!("rcon exec: {e}"))?;
    let mut out = String::new();
    loop {
        let (_, _, body) = rcon_read(&mut stream)?;
        if body.is_empty() {
            break;
        }
        out.push_str(&body);
        if out.len() > 1 << 20 {
            break;
        }
    }
    Ok(out.trim().to_string())
}

// ---------------------------------------------------------------------------
// small helpers
// ---------------------------------------------------------------------------

fn copy(from: &Path, to: &Path) -> Result<(), String> {
    if let Some(dir) = to.parent() {
        fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    }
    fs::copy(from, to).map_err(|e| format!("copy {} -> {}: {e}", from.display(), to.display()))?;
    Ok(())
}

fn mtime(path: &Path) -> Option<u64> {
    use std::os::windows::fs::MetadataExt;
    fs::metadata(path).ok().map(|m| m.last_write_time())
}

fn resolve_input(repo: &Repo, input: &Path) -> Option<PathBuf> {
    let candidate = if input.is_file() {
        input.to_path_buf()
    } else {
        repo.root.join(input)
    };
    candidate.canonicalize().ok().filter(|p| p.is_file())
}
