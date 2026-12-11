//! Replay-case tooling: cut a case out of a long capture and verify every case
//! against the detector.
//!
//! A *case* is a `<name>.jsonl` slice with a `<name>.case.toml` next to it that
//! records where the slice came from and what the detector must report for it.
//! `verify` is the CI gate: every case is analysed, its assertions are checked
//! and the capture index (size + sha256 of the full recordings) must be current.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use crate::{
    collect_recordings, info, is_stale, load_config, ok, run, step, warn, Fail, Repo, R,
};

/// Event types the recorder emits on every tick. Everything else (level init,
/// player connects, log lines) is sparse setup and is kept for the whole slice.
const TICK_EVENTS: &[&str] = &["USERCMD", "USERCMD_BATCH", "PLAYER_EYE", "PLAYER_HIT"];

// ---------------------------------------------------------------------------
// fixtures: generate and maintain the case set
// ---------------------------------------------------------------------------

pub fn cmd_fixture(args: &[String]) -> R<()> {
    match args.first().map(|s| s.as_str()) {
        Some("cut") => cmd_cut(&args[1..]),
        Some("index") => cmd_index(&args[1..]),
        Some(other) => Err(Fail::Usage(format!(
            "unknown fixture action `{other}` (try: cut, index)"
        ))),
        None => Err(Fail::Usage(
            "usage: fixture cut|index (see `xtask help`)".into(),
        )),
    }
}

/// One assertion of a case: `<rule glob> <op> <count>`.
#[derive(Clone)]
pub struct Expect {
    pub pattern: String,
    pub op: String,
    pub count: u64,
}

impl Expect {
    fn parse(raw: &str) -> R<Expect> {
        let text = raw.trim();
        let pos = text
            .find(['<', '>', '=', '!'])
            .ok_or_else(|| Fail::Usage(format!("bad assertion `{raw}` (want `RULE > 3`)")))?;
        let (pattern, rest) = text.split_at(pos);
        let rest = rest.trim_start();
        let (op, number) = if let Some(n) = rest.strip_prefix(">=") {
            (">=", n)
        } else if let Some(n) = rest.strip_prefix("<=") {
            ("<=", n)
        } else if let Some(n) = rest.strip_prefix("==") {
            ("==", n)
        } else if let Some(n) = rest.strip_prefix("!=") {
            ("!=", n)
        } else if let Some(n) = rest.strip_prefix('>') {
            (">", n)
        } else if let Some(n) = rest.strip_prefix('<') {
            ("<", n)
        } else if let Some(n) = rest.strip_prefix('=') {
            ("=", n)
        } else {
            return Err(Fail::Usage(format!("bad assertion `{raw}`")));
        };
        let count: u64 = number
            .trim()
            .parse()
            .map_err(|_| Fail::Usage(format!("bad count in assertion `{raw}`")))?;
        let pattern = pattern.trim();
        if pattern.is_empty() {
            return Err(Fail::Usage(format!("assertion `{raw}` has no rule")));
        }
        Ok(Expect {
            pattern: pattern.to_string(),
            op: op.to_string(),
            count,
        })
    }

    fn holds(&self, actual: u64) -> bool {
        match self.op.as_str() {
            ">" => actual > self.count,
            ">=" => actual >= self.count,
            "<" => actual < self.count,
            "<=" => actual <= self.count,
            "!=" => actual != self.count,
            _ => actual == self.count,
        }
    }
}

/// Cells of a failure without the variant wrapper, for messages.
fn fail_text(fail: Fail) -> String {
    match fail {
        Fail::Usage(m) | Fail::Error(m) | Fail::Missing(m) => m,
    }
}

fn cmd_cut(args: &[String]) -> R<()> {
    let repo = Repo::find()?;
    let mut from: Option<PathBuf> = None;
    let mut out_dir = repo.root.join("tests/replay/cases");
    let mut name: Option<String> = None;
    let mut label = String::new();
    let mut slot: Option<u32> = None;
    let mut from_t: Option<u64> = None;
    let mut to_t: Option<u64> = None;
    let mut pad: u64 = 2000;
    let mut expects: Vec<Expect> = Vec::new();

    let mut i = 0;
    while i < args.len() {
        let value = |i: usize| -> R<String> {
            args.get(i + 1)
                .cloned()
                .ok_or_else(|| Fail::Usage(format!("{} needs a value", args[i])))
        };
        match args[i].as_str() {
            "--from" => {
                from = Some(PathBuf::from(value(i)?));
                i += 2;
            }
            "--out" => {
                out_dir = PathBuf::from(value(i)?);
                i += 2;
            }
            "--name" => {
                name = Some(value(i)?);
                i += 2;
            }
            "--label" => {
                label = value(i)?;
                i += 2;
            }
            "--slot" => {
                slot = Some(
                    value(i)?
                        .parse()
                        .map_err(|_| Fail::Usage("--slot wants a number".into()))?,
                );
                i += 2;
            }
            "--from-t" => {
                from_t = Some(value(i)?.parse().map_err(|_| {
                    Fail::Usage("--from-t wants milliseconds".into())
                })?);
                i += 2;
            }
            "--to-t" => {
                to_t = Some(
                    value(i)?
                        .parse()
                        .map_err(|_| Fail::Usage("--to-t wants milliseconds".into()))?,
                );
                i += 2;
            }
            "--pad" => {
                pad = value(i)?
                    .parse()
                    .map_err(|_| Fail::Usage("--pad wants milliseconds".into()))?;
                i += 2;
            }
            "--expect" => {
                expects.push(Expect::parse(&value(i)?)?);
                i += 2;
            }
            other => {
                return Err(Fail::Usage(format!(
                    "unknown fixture cut flag `{other}`"
                )))
            }
        }
    }

    let from = from.ok_or_else(|| {
        Fail::Usage("fixture cut --from <capture.jsonl> --slot N --label cheat|legit".into())
    })?;
    let label = if label.is_empty() {
        return Err(Fail::Usage("fixture cut --label cheat|legit".into()));
    } else {
        label
    };
    let slot = slot.ok_or_else(|| Fail::Usage("fixture cut --slot N".into()))?;
    if expects.is_empty() {
        return Err(Fail::Usage(
            "fixture cut needs at least one --expect \"RULE > N\"".into(),
        ));
    }
    if !from.is_file() {
        return Err(Fail::Error(format!("no such capture: {}", from.display())));
    }

    let stem = from
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "capture".into());
    let name = name.unwrap_or_else(|| format!("{stem}_s{slot}"));
    let text = fs::read_to_string(&from)
        .map_err(|e| Fail::Error(format!("{}: {e}", from.display())))?;

    // 1. window = [first, last] tick event of this slot, widened by --pad
    let mut first: Option<u64> = None;
    let mut last: Option<u64> = None;
    for line in text.lines() {
        let Some(t) = json_u64(line, "\"t\":") else { continue };
        let Some(ty) = json_str(line, "\"type\":\"") else { continue };
        if !TICK_EVENTS.contains(&ty.as_str()) {
            continue;
        }
        // a case is about one slot; other slots may interleave but must not
        // stretch the window
        if json_u64(line, "\"slot\":") != Some(slot as u64) {
            continue;
        }
        if from_t.map(|lo| t < lo).unwrap_or(false) || to_t.map(|hi| t > hi).unwrap_or(false) {
            continue;
        }
        first = Some(first.map_or(t, |v| v.min(t)));
        last = Some(last.map_or(t, |v| v.max(t)));
    }
    let (Some(first), Some(last)) = (first, last) else {
        return Err(Fail::Error(format!(
            "slot {slot} has no tick events in {}",
            from.display()
        )));
    };
    let window_start = first.saturating_sub(pad);
    let window_end = last.saturating_add(pad);

    // 2. keep setup events up to the window end and this slot's tick events
    //    inside it; other slots' tick traffic is context we do not need and
    //    would let a case depend on unrelated players.
    let mut kept: Vec<&str> = Vec::new();
    let mut dropped = 0usize;
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        let (Some(t), Some(ty)) = (json_u64(line, "\"t\":"), json_str(line, "\"type\":\""))
        else {
            continue;
        };
        let in_window = t >= window_start && t <= window_end;
        let is_tick = TICK_EVENTS.contains(&ty.as_str());
        let same_slot = json_u64(line, "\"slot\":") == Some(slot as u64);
        if is_tick && !same_slot {
            dropped += 1;
        } else if in_window || (!is_tick && t <= window_end) {
            kept.push(line);
        } else {
            dropped += 1;
        }
    }
    if kept.is_empty() {
        return Err(Fail::Error("the window contains no events".into()));
    }

    fs::create_dir_all(&out_dir)
        .map_err(|e| Fail::Error(format!("{}: {e}", out_dir.display())))?;
    let case_path = out_dir.join(format!("{name}.jsonl"));
    let toml_path = out_dir.join(format!("{name}.case.toml"));
    let mut body = kept.join("\n");
    body.push('\n');
    fs::write(&case_path, body.as_bytes())
        .map_err(|e| Fail::Error(format!("{}: {e}", case_path.display())))?;

    step(&format!("{name}: {} events", kept.len()));
    info(&format!(
        "window  {window_start}..{window_end} ms (pad {pad}), dropped {dropped}"
    ));
    info(&format!("case    {}", case_path.display()));

    // 3. run the detector on the slice and check the assertions right away
    let exe = ensure_detector(&repo)?;
    let config = release_config(&repo);
    let counts = analyze_counts(&exe, &case_path, config.as_deref())?;
    let mut failed = 0usize;
    for expect in &expects {
        let actual = resolve(&counts, &expect.pattern);
        if expect.holds(actual) {
            ok(&format!("{} {} {} -> {actual}", expect.pattern, expect.op, expect.count));
        } else {
            failed += 1;
            warn(&format!(
                "{} {} {} -> {actual}",
                expect.pattern, expect.op, expect.count
            ));
        }
    }
    if !counts.is_empty() {
        let mut rules: Vec<String> = counts
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect();
        rules.sort();
        info(&format!("alerts  {}", rules.join(" ")));
    }

    // 4. write the case metadata next to the slice
    let session_sha = sha256_hex_lf(body.as_bytes());
    let source_sha = sha256_hex_lf(text.as_bytes());
    let mut toml = String::new();
    toml.push_str("# generated by `cargo run -p xtask -- fixture cut`\n");
    toml.push_str("[case]\n");
    toml.push_str(&format!("name = \"{name}\"\n"));
    toml.push_str(&format!("label = \"{label}\"\n"));
    toml.push_str(&format!(
        "source = \"{}\"\n",
        from.file_name().unwrap_or_default().to_string_lossy()
    ));
    toml.push_str(&format!("source_sha256 = \"{source_sha}\"\n"));
    toml.push_str(&format!("slot = {slot}\n"));
    toml.push_str(&format!("from_t = {window_start}\n"));
    toml.push_str(&format!("to_t = {window_end}\n"));
    toml.push_str(&format!("session_sha256 = \"{session_sha}\"\n"));
    let list: Vec<String> = expects
        .iter()
        .map(|e| format!("\"{}\"", format!("{} {} {}", e.pattern, e.op, e.count)))
        .collect();
    toml.push_str(&format!("expect = [{}]\n", list.join(", ")));
    fs::write(&toml_path, toml.as_bytes())
        .map_err(|e| Fail::Error(format!("{}: {e}", toml_path.display())))?;
    info(&format!("meta    {}", toml_path.display()));

    if failed > 0 {
        return Err(Fail::Error(format!(
            "{failed} assertion(s) did not hold for the fresh case -- adjust --expect"
        )));
    }
    Ok(())
}

/// `fixture index`: refresh size/sha256/line-count/map of every recording in
/// the capture index, keeping hand-written metadata (date, cheat, notes).
fn cmd_index(_args: &[String]) -> R<()> {
    let repo = Repo::find()?;
    let dir = repo.root.join("tests/replay/capture");
    let index_path = dir.join("index.toml");
    let old = if index_path.is_file() {
        load_config(&index_path)?
    } else {
        HashMap::new()
    };
    let mut files: Vec<PathBuf> = Vec::new();
    collect_recordings(&dir, &mut files);
    files.sort();

    let mut out = String::new();
    out.push_str("# Capture index: one [section] per recording.\n");
    out.push_str("# `cargo run -p xtask -- fixture index` refreshes size/sha256/lines/map.\n");
    out.push_str("# Keep date/cheat/participants/expect up to date by hand.\n");
    for file in &files {
        let stem = file
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let bytes = fs::read(file).map_err(|e| Fail::Error(format!("{}: {e}", file.display())))?;
        let text = String::from_utf8_lossy(&bytes);
        let (lines, map, t0, t1) = scan_capture(&text);
        // Only real values are carried over; placeholders would be noise.
        let old = |key: &str| -> Option<String> {
            old.get(&format!("{stem}.{key}"))
                .cloned()
                .filter(|v| !v.is_empty() && v != "--" && v != "?")
        };
        out.push_str(&format!("\n[{stem}]\n"));
        out.push_str(&format!("file = \"{}\"\n", file.file_name().unwrap().to_string_lossy()));
        if let Some(v) = old("date") {
            out.push_str(&format!("date = \"{v}\"\n"));
        }
        if let Some(v) = old("map").or((!map.is_empty()).then_some(map)) {
            out.push_str(&format!("map = \"{v}\"\n"));
        }
        if let Some(v) = old("cheat") {
            out.push_str(&format!("cheat = \"{v}\"\n"));
        }
        if let Some(v) = old("participants") {
            out.push_str(&format!("participants = \"{v}\"\n"));
        }
        if let Some(v) = old("expect") {
            out.push_str(&format!("expect = \"{v}\"\n"));
        }
        out.push_str(&format!("lines = {lines}\n"));
        out.push_str(&format!("size = {}\n", lf_bytes(&bytes).len()));
        out.push_str(&format!("sha256 = \"{}\"\n", sha256_hex_lf(&bytes)));
        out.push_str(&format!("t_start_ms = {t0}\n"));
        out.push_str(&format!("t_end_ms = {t1}\n"));
        info(&format!("{stem}: {lines} events, {t0}..{t1} ms"));
    }
    fs::write(&index_path, out.as_bytes())
        .map_err(|e| Fail::Error(format!("{}: {e}", index_path.display())))?;
    step("capture index");
    ok(&format!("{} recordings -> {}", files.len(), index_path.display()));
    Ok(())
}

// ---------------------------------------------------------------------------
// verify: the CI gate
// ---------------------------------------------------------------------------

pub fn cmd_verify(args: &[String]) -> R<()> {
    let repo = Repo::find()?;
    let dir = args
        .iter()
        .position(|a| a == "--cases")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from)
        .unwrap_or_else(|| repo.root.join("tests/replay/cases"));
    let index_ok = verify_index(&repo);

    let exe = ensure_detector(&repo)?;
    let mut cases: Vec<PathBuf> = Vec::new();
    if dir.is_dir() {
        let mut entries: Vec<PathBuf> = fs::read_dir(&dir)
            .map_err(|e| Fail::Error(format!("{}: {e}", dir.display())))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().map(|x| x == "toml").unwrap_or(false))
            .collect();
        entries.sort();
        cases = entries;
    }
    if cases.is_empty() {
        step("replay cases");
        warn(&format!("no cases under {}", dir.display()));
    }

    let mut failed = 0usize;
    let mut checks = 0usize;
    for toml_path in &cases {
        let cfg = load_config(toml_path)?;
        let get = |key: &str| cfg.get(&format!("case.{key}")).cloned().unwrap_or_default();
        let name = get("name");
        let name = if name.is_empty() {
            toml_path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        } else {
            name
        };
        let case_path = dir.join(format!("{name}.jsonl"));
        let mut case_failed = 0usize;
        if !case_path.is_file() {
            warn(&format!("{name}: missing {}", case_path.display()));
            failed += 1;
            continue;
        }
        let bytes = match fs::read(&case_path) {
            Ok(b) => b,
            Err(e) => {
                warn(&format!("{name}: {e}"));
                failed += 1;
                continue;
            }
        };
        let expected_sha = get("session_sha256");
        if !expected_sha.is_empty() && sha256_hex_lf(&bytes) != expected_sha {
            warn(&format!("{name}: slice modified since it was cut (sha256 mismatch)"));
            case_failed += 1;
        }
        let counts = match analyze_counts(&exe, &case_path, release_config(&repo).as_deref()) {
            Ok(c) => c,
            Err(e) => {
                warn(&format!("{name}: {}", fail_text(e)));
                failed += 1;
                continue;
            }
        };
        for raw in get("expect")
            .split(',')
            .map(|s| s.trim().trim_matches('"'))
            .filter(|s| !s.is_empty())
        {
            checks += 1;
            match Expect::parse(raw) {
                Ok(expect) => {
                    let actual = resolve(&counts, &expect.pattern);
                    if expect.holds(actual) {
                        info(&format!(
                            "   {name}: {} {} {} -> {actual}",
                            expect.pattern, expect.op, expect.count
                        ));
                    } else {
                        warn(&format!(
                            "   {name}: {} {} {} -> {actual}",
                            expect.pattern, expect.op, expect.count
                        ));
                        case_failed += 1;
                    }
                }
                Err(Fail::Usage(m)) => {
                    warn(&format!("   {name}: {m}"));
                    case_failed += 1;
                }
                Err(Fail::Error(m)) | Err(Fail::Missing(m)) => {
                    warn(&format!("   {name}: {m}"));
                    case_failed += 1;
                }
            }
        }
        if case_failed > 0 {
            failed += 1;
            warn(&format!("{name}: FAIL"));
        } else {
            ok(&format!("{name}: pass ({} alerts)", counts.values().sum::<u64>()));
        }
    }

    step("verify");
    let index_state = match index_ok {
        Ok(()) => "index ok".to_string(),
        Err(Fail::Usage(m)) | Err(Fail::Error(m)) | Err(Fail::Missing(m)) => {
            failed += 1;
            format!("index FAIL: {m}")
        }
    };
    info(&format!("{} case(s), {checks} assertion(s)", cases.len()));
    if failed > 0 {
        return Err(Fail::Error(format!(
            "{failed} problem(s) -- {index_state}"
        )));
    }
    ok(&index_state);
    Ok(())
}

fn verify_index(repo: &Repo) -> R<()> {
    let dir = repo.root.join("tests/replay/capture");
    let index_path = dir.join("index.toml");
    if !index_path.is_file() {
        return Err(Fail::Error(format!(
            "missing capture index {} (run `xtask fixture index`)",
            index_path.display()
        )));
    }
    let cfg = load_config(&index_path)?;
    let mut files: Vec<PathBuf> = Vec::new();
    collect_recordings(&dir, &mut files);
    files.sort();

    let mut problems: Vec<String> = Vec::new();
    for file in &files {
        let stem = file.file_stem().unwrap().to_string_lossy().into_owned();
        let entry = cfg.get(&format!("{stem}.file")).cloned();
        if entry.as_deref() != Some(file.file_name().unwrap().to_string_lossy().as_ref()) {
            problems.push(format!("{stem}: no [{}] entry in index.toml", stem));
            continue;
        }
        let bytes = fs::read(file).map_err(|e| Fail::Error(format!("{}: {e}", file.display())))?;
        let want_sha = cfg.get(&format!("{stem}.sha256")).cloned().unwrap_or_default();
        let want_size = cfg
            .get(&format!("{stem}.size"))
            .and_then(|v| v.parse::<u64>().ok());
        if sha256_hex_lf(&bytes) != want_sha {
            problems.push(format!("{stem}: sha256 stale (recording was re-recorded?)"));
        }
        if want_size != Some(lf_bytes(&bytes).len() as u64) {
            problems.push(format!("{stem}: size stale"));
        }
    }
    if !problems.is_empty() {
        return Err(Fail::Error(format!(
            "{} (run `xtask fixture index`)",
            problems.join("; ")
        )));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// detector invocation
// ---------------------------------------------------------------------------

fn ensure_detector(repo: &Repo) -> R<PathBuf> {    let exe = repo.root.join("target/release/l4ac.exe");
    let inputs = [
        repo.root.join("rust/l4ac/src"),
        repo.root.join("rust/l4ac/Cargo.toml"),
        repo.root.join("Cargo.toml"),
    ];
    if exe.is_file() && !is_stale(&exe, &inputs) {
        return Ok(exe);
    }
    step("detector");
    let cargo = crate::cargo_exe()
        .ok_or_else(|| Fail::Missing("cargo (https://rustup.rs)".into()))?;
    let out = run(
        &cargo,
        &["build", "--release", "-p", "l4ac", "--quiet"],
    )?;
    if out.code != 0 || !exe.is_file() {
        return Err(Fail::Error(format!(
            "cargo build -p l4ac failed:\n{}",
            out.stderr
        )));
    }
    ok("target/release/l4ac.exe");
    Ok(exe)
}

/// Cases must behave like a release build, so analyse with the release config
/// rather than whatever defaults the freshly built binary would invent.
fn release_config(repo: &Repo) -> Option<PathBuf> {
    let path = repo.root.join("xtask/release/configs.toml");
    path.is_file().then_some(path)
}

/// Run `l4ac.exe --analyze <case>` and count alerts per rule.
fn analyze_counts(exe: &Path, case: &Path, config: Option<&Path>) -> R<BTreeMap<String, u64>> {
    let case_arg = case.to_string_lossy().into_owned();
    let mut args: Vec<String> = vec!["--analyze".into(), case_arg];
    if let Some(config) = config {
        args.push("--config".into());
        args.push(config.to_string_lossy().into_owned());
    }
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    let out = run(exe, &refs)?;
    // `--analyze` drops a manifest.txt beside its input; that file is a temp
    // artifact for a case, not corpus content.
    if let Some(dir) = case.parent() {
        let _ = fs::remove_file(dir.join("manifest.txt"));
    }
    if out.code != 0 {
        return Err(Fail::Error(format!(
            "analyze failed ({}): {}",
            out.code, out.stderr
        )));
    }
    let mut counts: BTreeMap<String, u64> = BTreeMap::new();
    for line in out.stdout.lines() {
        // alert lines look like `  AIMBOT_SNAP slot=1 vl=...`
        if !line.starts_with("  ") {
            continue;
        }
        let mut tokens = line.split_whitespace();
        let Some(rule) = tokens.next() else { continue };
        if !rule.chars().all(|c| c.is_ascii_uppercase() || c == '_' || c.is_ascii_digit()) {
            continue;
        }
        if !tokens.any(|t| t.starts_with("slot=")) {
            continue;
        }
        *counts.entry(rule.to_string()).or_insert(0) += 1;
    }
    Ok(counts)
}

/// `total` counts every alert; anything else is a `*` glob over rule names.
fn resolve(counts: &BTreeMap<String, u64>, pattern: &str) -> u64 {
    if pattern == "total" {
        return counts.values().sum();
    }
    counts
        .iter()
        .filter(|(rule, _)| glob_match(pattern, rule))
        .map(|(_, n)| *n)
        .sum()
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    fn walk(p: &[char], t: &[char], pi: usize, ti: usize) -> bool {
        if pi == p.len() {
            return ti == t.len();
        }
        match p[pi] {
            '*' => (ti..=t.len()).any(|next| walk(p, t, pi + 1, next)),
            '?' => ti < t.len() && walk(p, t, pi + 1, ti + 1),
            c => ti < t.len() && t[ti] == c && walk(p, t, pi + 1, ti + 1),
        }
    }
    walk(&p, &t, 0, 0)
}

// ---------------------------------------------------------------------------
// capture scanning / sha256
// ---------------------------------------------------------------------------

fn scan_capture(text: &str) -> (usize, String, u64, u64) {
    let mut lines = 0usize;
    let mut map = String::new();
    let mut t0: Option<u64> = None;
    let mut t1: Option<u64> = None;
    for line in text.lines() {
        if line.trim().is_empty() {
            continue;
        }
        lines += 1;
        if let Some(t) = json_u64(line, "\"t\":") {
            t0 = Some(t0.map_or(t, |v| v.min(t)));
            t1 = Some(t1.map_or(t, |v| v.max(t)));
        }
        if map.is_empty() && json_str(line, "\"type\":\"").as_deref() == Some("LEVEL_INIT") {
            map = json_str(line, "\"text\":\"").unwrap_or_default();
        }
    }
    (lines, map, t0.unwrap_or(0), t1.unwrap_or(0))
}

fn json_u64(line: &str, marker: &str) -> Option<u64> {
    let start = line.find(marker)? + marker.len();
    let digits: String = line[start..]
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    digits.parse().ok()
}

fn json_str(line: &str, marker: &str) -> Option<String> {
    let start = line.find(marker)? + marker.len();
    let rest = &line[start..];
    let end = rest.find('"')?;
    Some(rest[..end].to_string())
}

/// The replay corpus is hashed with LF line endings so a git checkout that
/// rewrote them to CRLF (Windows, `core.autocrlf=true`) still verifies.
fn lf_bytes(bytes: &[u8]) -> Vec<u8> {
    if !bytes.contains(&b'\r') {
        return bytes.to_vec();
    }
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

fn sha256_hex_lf(bytes: &[u8]) -> String {
    sha256_hex(&lf_bytes(bytes))
}

fn sha256_hex(bytes: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = bytes.to_vec();
    let bit_len = (bytes.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let (mut a, mut b, mut c, mut d) = (h[0], h[1], h[2], h[3]);
        let (mut e, mut f, mut g, mut hh) = (h[4], h[5], h[6], h[7]);
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    let mut out = String::with_capacity(64);
    for word in h {
        out.push_str(&format!("{word:08x}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_known_vectors() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn glob() {
        assert!(glob_match("*_SNAP", "AIMBOT_SNAP"));
        assert!(glob_match("AIMBOT_*", "AIMBOT_SNAP"));
        assert!(!glob_match("AIMBOT_*", "TRIGGER_*"));
        assert!(glob_match("*", "ANYTHING"));
    }

    #[test]
    fn assertions() {
        let e = Expect::parse("AIMBOT_SNAP > 3").unwrap();
        assert!(e.holds(4) && !e.holds(3));
        let total = Expect::parse("total <= 0").unwrap();
        assert!(total.holds(0) && !total.holds(1));
        assert!(Expect::parse("BROKEN").is_err());
    }

    #[test]
    fn json_scan() {
        let line = "{\"t\":99817953,\"seq\":64,\"type\":\"USERCMD_BATCH\",\"slot\":1,\"text\":\"x\"}";
        assert_eq!(json_u64(line, "\"t\":"), Some(99817953));
        assert_eq!(json_str(line, "\"type\":\"").as_deref(), Some("USERCMD_BATCH"));
        assert_eq!(json_u64(line, "\"slot\":"), Some(1));
    }

    /// A CRLF checkout must verify against hashes cut from an LF tree.
    #[test]
    fn line_endings_are_normalised() {
        let lf = b"a\nb\n";
        let crlf = b"a\r\nb\r\n";
        assert_eq!(lf_bytes(crlf), lf.to_vec());
        assert_eq!(sha256_hex_lf(crlf), sha256_hex_lf(lf));
        assert_eq!(sha256_hex_lf(lf), sha256_hex(lf));
    }
}
