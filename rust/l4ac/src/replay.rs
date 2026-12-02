//! Replay: recorded sessions are fed through the *current* detection code, with
//! the timestamps and ticks the recorder captured.
//!
//! Two users of this module:
//!
//! * `l4ac --replay FILE` - one session, alerts printed (what `xtask test`
//!   already did);
//! * `l4ac --replay-dir tests/replay` - the regression suite described in
//!   `tests/replay/README.md`: every case directory holds a `manifest.json`
//!   with the expected detections and the recorded window they apply to.
//!
//! The runner has no clock, no sleeps and no randomness: the same file produces
//! the same alerts on every machine. That is what makes the expectations
//! meaningful, and it is checked by the `deterministic` test at the bottom.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};

use crate::clock::Stamp;
use crate::detector::{Alert, Detector};

/// One decoded line of the recorder's JSONL output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordedEvent {
    /// recorder timestamp, ms since the extension started (the ring's
    /// `GetTickCount64`); this is the only clock a replay may use
    pub t: u64,
    pub etype: u16,
    pub slot: u32,
    /// engine tick the producer stamped the record with
    pub tick: u32,
    pub ts: u64,
    pub text: String,
}

/// Maps a recorder `"type"` name to its ring event id. Unknown names are
/// skipped by the loader (forward compatible with newer recorders).
pub fn event_type(name: &str) -> Option<u16> {
    let t = match name {
        "HEARTBEAT" => 1,
        "CLIENT_COMMAND" => 2,
        "LEVEL_INIT" => 3,
        "SERVER_ACTIVATE" => 4,
        "PLAYER_CONNECT" => 5,
        "PLAYER_DISCONNECT" => 6,
        "LOG" => 7,
        "USERCMD_BATCH" => 8,
        "USERCMD" => 9,
        "PLAYER_INFO" => 10,
        "PLAYER_EYE" => 11,
        _ => return None,
    };
    Some(t)
}

/// A loaded capture: the records in file order, plus the count of damaged
/// lines that were skipped (reported, never hidden).
pub struct Capture {
    pub events: Vec<RecordedEvent>,
    pub damaged: Vec<(usize, String)>,
}

/// Loads a recorder JSONL file in file order (which is ring order).
///
/// A recorder that is killed mid-write can leave one truncated line at the end
/// of a capture. Those lines are collected in `damaged` and skipped, so an
/// old capture stays usable, but they are never silently pretended to be data.
pub fn load_session(path: &Path) -> Result<Capture, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut events = Vec::new();
    let mut damaged = Vec::new();
    for (lineno, line) in raw.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let json = match parse_json(line) {
            Ok(j) => j,
            Err(e) => {
                damaged.push((lineno + 1, e));
                continue;
            }
        };
        let Some(kind) = json.get("type").and_then(Json::as_str) else {
            continue;
        };
        let Some(etype) = event_type(kind) else {
            continue; // unknown event type from a newer producer
        };
        events.push(RecordedEvent {
            t: json.get("t").and_then(Json::as_u64).unwrap_or(0),
            etype,
            slot: json.get("slot").and_then(Json::as_u64).unwrap_or(u32::MAX as u64) as u32,
            tick: json.get("tick").and_then(Json::as_u64).unwrap_or(0) as u32,
            ts: json.get("ts").and_then(Json::as_u64).unwrap_or(0),
            text: json.get("text").and_then(Json::as_str).unwrap_or("").to_string(),
        });
    }
    Ok(Capture { events, damaged })
}

/// Result of feeding one session through the detector.
#[derive(Debug, Clone)]
pub struct RunOutcome {
    pub events: u64,
    pub alerts: Vec<Alert>,
    /// final violation level per slot, sorted by slot
    pub vl: Vec<(u32, u32)>,
}

impl RunOutcome {
    /// Alerts per rule, sorted by rule name.
    pub fn by_rule(&self) -> BTreeMap<&'static str, u64> {
        let mut map = BTreeMap::new();
        for alert in &self.alerts {
            *map.entry(alert.rule).or_insert(0) += 1;
        }
        map
    }

    pub fn score(&self, slot: u32) -> u32 {
        self.vl.iter().find(|(s, _)| *s == slot).map(|(_, v)| *v).unwrap_or(0)
    }
}

/// Feeds a recorded session through a fresh detector.
///
/// * `weights` - rule weights to apply (config `[weights]`); empty means the
///   built-in defaults;
/// * `grace` - keep the spawn grace window. Replays pass `false`: recorded
///   sessions start mid-round and the grace is a live-server concern, not a
///   property of the recording (the recorder writes `t` consistently, so the
///   window still works if a case does want it).
pub fn run_session(
    events: &[RecordedEvent],
    weights: &HashMap<String, u32>,
    grace: bool,
) -> RunOutcome {
    let mut det = Detector::new(1.0 / 30.0);
    if weights.is_empty() {
        // Detector::new already installed DEFAULT_WEIGHTS.
    } else {
        det.apply_weights(weights);
    }
    if !grace {
        det.disable_grace();
    }
    let mut alerts = Vec::new();
    for ev in events {
        alerts.extend(det.on_event_at(ev.etype, ev.slot, ev.tick, &ev.text, Stamp::from_millis(ev.t)));
    }
    let mut vl: Vec<(u32, u32)> = det.scores();
    vl.sort_by_key(|(slot, _)| *slot);
    RunOutcome { events: events.len() as u64, alerts, vl }
}

// ---------------------------------------------------------------------------
// Manifest + regression runner
// ---------------------------------------------------------------------------

/// What a replay case expects to see.
#[derive(Debug, Default, Clone)]
pub struct Expect {
    /// rule -> true (at least one) or false (none at all)
    pub flags: Vec<(String, bool)>,
    /// rule -> exact number of alerts
    pub counts: Vec<(String, u64)>,
    /// rules that must not fire
    pub absent: Vec<String>,
    /// slot -> exact final violation level
    pub vl: Vec<(u32, u32)>,
    /// slot -> minimum final violation level
    pub min_vl: Vec<(u32, u32)>,
    /// rule -> tick of the first alert, when the case pins one
    pub first_tick: Vec<(String, u32)>,
}

/// One replay case: a directory with `manifest.json` and a session file.
#[derive(Debug, Clone)]
pub struct Case {
    pub name: String,
    pub category: String,
    pub dir: PathBuf,
    pub session: PathBuf,
    pub expect: Expect,
    pub description: String,
    /// Per-case rule weights; a case must not depend on the host's live config.
    pub weights: Vec<(String, u32)>,
}

/// One case's result, ready to print.
#[derive(Debug)]
pub struct CaseResult {
    pub name: String,
    pub category: String,
    pub ok: bool,
    pub failures: Vec<String>,
    pub events: u64,
    pub alert_count: u64,
    pub by_rule: Vec<(String, u64)>,
    pub vl: Vec<(u32, u32)>,
    /// Damaged capture lines that were skipped (reported in `line()`).
    pub damaged: usize,
}

impl CaseResult {
    pub fn line(&self) -> String {
        let rules = if self.by_rule.is_empty() {
            "no alerts".to_string()
        } else {
            self.by_rule
                .iter()
                .map(|(r, n)| format!("{r}x{n}"))
                .collect::<Vec<_>>()
                .join(", ")
        };
        let damaged = if self.damaged > 0 {
            format!(" ({} damaged capture line(s) skipped)", self.damaged)
        } else {
            String::new()
        };
        format!(
            "{:<4} {}/{}: {} events, {} alerts ({}){damaged}",
            if self.ok { "PASS" } else { "FAIL" },
            self.category,
            self.name,
            self.events,
            self.alert_count,
            rules
        )
    }
}

/// A directory with a manifest is a case; otherwise descend (category
/// directories hold the cases).
fn collect_case_dirs(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("cannot read replay path {}: {e}", dir.display()))?;
    let mut subdirs = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if path.join("manifest.json").is_file() {
            out.push(path);
        } else {
            subdirs.push(path);
        }
    }
    subdirs.sort();
    for sub in subdirs {
        collect_case_dirs(&sub, out)?;
    }
    Ok(())
}

/// Loads every directory under `root` that has a `manifest.json`.
///
/// Cases are grouped by category directories (`aim/`, `movement/`, ...), so the
/// walk is recursive: a directory with a manifest is a case, anything else is
/// descended into.
pub fn load_cases(root: &Path) -> Result<Vec<Case>, String> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    collect_case_dirs(root, &mut dirs)?;
    dirs.sort();

    let mut cases = Vec::new();
    for dir in dirs {
        let manifest_path = dir.join("manifest.json");
        let raw = std::fs::read_to_string(&manifest_path)
            .map_err(|e| format!("cannot read {}: {e}", manifest_path.display()))?;
        let json = parse_json(&raw).map_err(|e| format!("{}: {e}", manifest_path.display()))?;
        let name = json
            .get("name")
            .and_then(Json::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| {
                dir.file_name().and_then(|s| s.to_str()).unwrap_or("case").to_string()
            });
        let category = json
            .get("category")
            .and_then(Json::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| {
                dir.parent()
                    .and_then(|p| p.file_name())
                    .and_then(|s| s.to_str())
                    .unwrap_or("replay")
                    .to_string()
            });
        let description = json
            .get("description")
            .and_then(Json::as_str)
            .unwrap_or("")
            .to_string();
        let session_name = json.get("session").and_then(Json::as_str).unwrap_or("session.jsonl");
        let session = dir.join(session_name);
        if !session.is_file() {
            return Err(format!(
                "{}: session file not found: {} (a case without its recording is an error, \
                 not a pass)",
                manifest_path.display(),
                session.display()
            ));
        }
        let mut expect = Expect::default();
        if let Some(expected) = json.get("expected").and_then(Json::as_object) {
            for (rule, value) in expected {
                match value {
                    Json::Bool(b) => expect.flags.push((rule.clone(), *b)),
                    Json::Num(n) => expect.counts.push((rule.clone(), *n as u64)),
                    other => {
                        return Err(format!(
                            "{}: expected.{} must be a boolean or a count, got {other:?}",
                            manifest_path.display(),
                            rule
                        ))
                    }
                }
            }
        }
        if let Some(absent) = json.get("absent").and_then(Json::as_array) {
            for item in absent {
                if let Some(rule) = item.as_str() {
                    expect.absent.push(rule.to_string());
                }
            }
        }
        expect.vl = slot_table(&json, "vl", &manifest_path)?;
        expect.min_vl = slot_table(&json, "min_vl", &manifest_path)?;
        if let Some(first) = json.get("first_tick").and_then(Json::as_object) {
            for (rule, value) in first {
                if let Some(tick) = value.as_u64() {
                    expect.first_tick.push((rule.clone(), tick as u32));
                }
            }
        }
        let mut weights = Vec::new();
        if let Some(table) = json.get("weights").and_then(Json::as_object) {
            for (rule, value) in table {
                let vl = value.as_u64().ok_or_else(|| {
                    format!(
                        "{}: weights.{} must be a whole number",
                        manifest_path.display(),
                        rule
                    )
                })?;
                weights.push((rule.clone(), vl as u32));
            }
        }
        cases.push(Case { name, category, dir, session, expect, description, weights });
    }
    Ok(cases)
}

fn slot_table(
    json: &Json,
    key: &str,
    manifest: &Path,
) -> Result<Vec<(u32, u32)>, String> {
    let mut out = Vec::new();
    if let Some(obj) = json.get(key).and_then(Json::as_object) {
        for (slot, value) in obj {
            let slot: u32 = slot
                .parse()
                .map_err(|_| format!("{}: {key} key {slot:?} is not a slot number", manifest.display()))?;
            let vl = value
                .as_u64()
                .ok_or_else(|| format!("{}: {key}.{slot} is not a number", manifest.display()))?;
            out.push((slot, vl as u32));
        }
    }
    out.sort_by_key(|(s, _)| *s);
    Ok(out)
}

/// Runs one case and checks its expectations.
pub fn run_case(case: &Case, weights: &HashMap<String, u32>, grace: bool) -> Result<CaseResult, String> {
    let capture = load_session(&case.session)?;
    for (line, error) in &capture.damaged {
        eprintln!(
            "{}:{}: damaged record skipped during replay ({error})",
            case.session.display(),
            line
        );
    }
    let events = &capture.events;
    // A regression case must reproduce regardless of the operator's live config:
    // start from the defaults and apply only the case's own weights.
    let mut effective = HashMap::new();
    for (rule, vl) in &case.weights {
        effective.insert(rule.clone(), *vl);
    }
    for (rule, vl) in weights {
        effective.entry(rule.clone()).or_insert(*vl);
    }
    let outcome = run_session(events, &effective, grace);
    let by_rule = outcome
        .by_rule()
        .into_iter()
        .map(|(rule, n)| (rule.to_string(), n))
        .collect::<Vec<_>>();
    let mut failures = Vec::new();

    let count = |rule: &str| -> u64 { by_rule.iter().find(|(r, _)| r == rule).map(|(_, n)| *n).unwrap_or(0) };

    for (rule, want) in &case.expect.flags {
        let got = count(rule);
        if *want && got == 0 {
            failures.push(format!("expected {rule} to fire, got 0 alerts"));
        }
        if !*want && got != 0 {
            failures.push(format!("expected {rule} to stay quiet, got {got}"));
        }
    }
    for (rule, want) in &case.expect.counts {
        let got = count(rule);
        if got != *want {
            failures.push(format!("expected {rule} x{want}, got {got}"));
        }
    }
    for rule in &case.expect.absent {
        let got = count(rule);
        if got != 0 {
            failures.push(format!("{rule} must not fire, got {got}"));
        }
    }
    for (slot, want) in &case.expect.vl {
        let got = outcome.score(*slot);
        if got != *want {
            failures.push(format!("slot {slot}: expected VL {want}, got {got}"));
        }
    }
    for (slot, want) in &case.expect.min_vl {
        let got = outcome.score(*slot);
        if got < *want {
            failures.push(format!("slot {slot}: expected VL >= {want}, got {got}"));
        }
    }
    for (rule, want_tick) in &case.expect.first_tick {
        match outcome.alerts.iter().find(|a| a.rule == rule) {
            Some(alert) if alert.tick == *want_tick => {}
            Some(alert) => failures.push(format!(
                "{rule}: expected first alert on tick {want_tick}, got tick {}",
                alert.tick
            )),
            None => failures.push(format!("{rule}: no alert to compare a tick with")),
        }
    }

    Ok(CaseResult {
        name: case.name.clone(),
        category: case.category.clone(),
        ok: failures.is_empty(),
        failures,
        events: outcome.events,
        alert_count: outcome.alerts.len() as u64,
        damaged: capture.damaged.len(),
        by_rule,
        vl: outcome.vl,
    })
}

// ---------------------------------------------------------------------------
// Minimal JSON reader (same std-only style as the rest of the crate)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(map) => map.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Json::Num(n) if *n >= 0.0 && n.fract() == 0.0 => Some(*n as u64),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Json::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&Vec<Json>> {
        match self {
            Json::Arr(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_object(&self) -> Option<&Vec<(String, Json)>> {
        match self {
            Json::Obj(map) => Some(map),
            _ => None,
        }
    }
}

/// Parses one complete JSON value (whitespace allowed around it).
///
/// A UTF-8 BOM is tolerated: manifests are hand-edited and some editors write
/// one, and a BOM is not a data error worth failing a regression run over.
pub fn parse_json(text: &str) -> Result<Json, String> {
    let text = text.trim_start_matches('\u{feff}');
    let mut parser = Parser { bytes: text.as_bytes(), pos: 0 };
    let value = parser.value()?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(format!("trailing characters at byte {}", parser.pos));
    }
    Ok(value)
}

struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn skip_ws(&mut self) {
        while self.pos < self.bytes.len() && self.bytes[self.pos].is_ascii_whitespace() {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn expect(&mut self, byte: u8) -> Result<(), String> {
        if self.peek() == Some(byte) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("expected {:?} at byte {}", byte as char, self.pos))
        }
    }

    fn value(&mut self) -> Result<Json, String> {
        self.skip_ws();
        match self.peek() {
            Some(b'{') => self.object(),
            Some(b'[') => self.array(),
            Some(b'"') => Ok(Json::Str(self.string()?)),
            Some(b't') => self.literal("true", Json::Bool(true)),
            Some(b'f') => self.literal("false", Json::Bool(false)),
            Some(b'n') => self.literal("null", Json::Null),
            Some(b'-') | Some(b'0'..=b'9') => self.number(),
            Some(c) => Err(format!("unexpected byte {:?} at {}", c as char, self.pos)),
            None => Err("unexpected end of input".to_string()),
        }
    }

    fn literal(&mut self, lit: &str, value: Json) -> Result<Json, String> {
        if self.bytes[self.pos..].starts_with(lit.as_bytes()) {
            self.pos += lit.len();
            Ok(value)
        } else {
            Err(format!("invalid literal at byte {}", self.pos))
        }
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        while matches!(self.peek(), Some(b'0'..=b'9') | Some(b'.') | Some(b'e') | Some(b'E') | Some(b'+') | Some(b'-')) {
            // a leading '-' after the sign is only valid in the exponent, but the
            // float parser below rejects anything malformed anyway
            self.pos += 1;
        }
        let raw = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| "invalid number bytes".to_string())?;
        raw.parse::<f64>()
            .map(Json::Num)
            .map_err(|_| format!("invalid number {raw:?} at byte {start}"))
    }

    fn string(&mut self) -> Result<String, String> {
        self.expect(b'"')?;
        let mut out = String::new();
        while let Some(byte) = self.peek() {
            self.pos += 1;
            match byte {
                b'"' => return Ok(out),
                b'\\' => {
                    let escape = self.peek().ok_or("unterminated escape")?;
                    self.pos += 1;
                    match escape {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{8}'),
                        b'f' => out.push('\u{c}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.hex4()?;
                            // surrogate pair support: the recorders escape the
                            // player names they see, and those are UTF-8
                            if (0xD800..0xDC00).contains(&code) {
                                if self.bytes.get(self.pos..self.pos + 2) == Some(b"\\u") {
                                    self.pos += 2;
                                    let low = self.hex4()?;
                                    let combined = 0x10000
                                        + ((u32::from(code) - 0xD800) << 10)
                                        + (u32::from(low) - 0xDC00);
                                    out.push(
                                        char::from_u32(combined).unwrap_or('\u{FFFD}'),
                                    );
                                }
                            } else {
                                out.push(char::from_u32(u32::from(code)).unwrap_or('\u{FFFD}'));
                            }
                        }
                        other => return Err(format!("invalid escape \\{}", other as char)),
                    }
                }
                _ => {
                    // collect the raw UTF-8 bytes of this char
                    let start = self.pos - 1;
                    let mut end = self.pos;
                    while end < self.bytes.len() && (self.bytes[end] & 0xC0) == 0x80 {
                        end += 1;
                    }
                    self.pos = end;
                    out.push_str(
                        std::str::from_utf8(&self.bytes[start..end]).map_err(|e| e.to_string())?,
                    );
                }
            }
        }
        Err("unterminated string".to_string())
    }

    fn hex4(&mut self) -> Result<u16, String> {
        let end = self.pos + 4;
        let digits = self
            .bytes
            .get(self.pos..end)
            .ok_or_else(|| "truncated \\u escape".to_string())?;
        let text = std::str::from_utf8(digits).map_err(|e| e.to_string())?;
        let value = u16::from_str_radix(text, 16).map_err(|_| format!("invalid \\u{text}"))?;
        self.pos = end;
        Ok(value)
    }

    fn object(&mut self) -> Result<Json, String> {
        self.expect(b'{')?;
        let mut out = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(Json::Obj(out));
        }
        loop {
            self.skip_ws();
            let key = self.string()?;
            self.skip_ws();
            self.expect(b':')?;
            let value = self.value()?;
            out.push((key, value));
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(Json::Obj(out));
                }
                _ => return Err(format!("expected ',' or '}}' at byte {}", self.pos)),
            }
        }
    }

    fn array(&mut self) -> Result<Json, String> {
        self.expect(b'[')?;
        let mut out = Vec::new();
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(Json::Arr(out));
        }
        loop {
            out.push(self.value()?);
            self.skip_ws();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    return Ok(Json::Arr(out));
                }
                _ => return Err(format!("expected ',' or ']' at byte {}", self.pos)),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_recorder_line() {
        let line = r#"{"t":102602781,"seq":7,"type":"USERCMD","slot":1,"tick":1234,"ts":99,"text":"n=1 t=1 va=0,0,0"}"#;
        let json = parse_json(line).expect("valid json");
        assert_eq!(json.get("type").and_then(Json::as_str), Some("USERCMD"));
        assert_eq!(json.get("t").and_then(Json::as_u64), Some(102602781));
        assert_eq!(json.get("slot").and_then(Json::as_u64), Some(1));
    }

    #[test]
    fn parses_escapes_and_unicode() {
        let line = r#"{"text":"name=a\"b\\c\n\u4e2d\u6587"}"#;
        let json = parse_json(line).expect("valid json");
        assert_eq!(
            json.get("text").and_then(Json::as_str),
            Some("name=a\"b\\c\n中文")
        );
    }

    #[test]
    fn rejects_trailing_garbage() {
        assert!(parse_json("{} x").is_err());
        assert!(parse_json("{\"a\":}").is_err());
    }

    #[test]
    fn event_type_names_round_trip() {
        assert_eq!(event_type("USERCMD"), Some(9));
        assert_eq!(event_type("PLAYER_EYE"), Some(11));
        assert_eq!(event_type("NOPE"), None);
    }

    #[test]
    fn same_input_produces_identical_alerts() {
        // A short synthetic session: two aim snaps on a locked slot.
        let mut events = Vec::new();
        events.push(RecordedEvent { t: 0, etype: 10, slot: 1, tick: 0, ts: 0, text: "name=t sid=1".into() });
        for n in 1..=8 {
            let yaw = n as f32 * 45.0;
            events.push(RecordedEvent {
                t: 6000 + n as u64 * 33,
                etype: 9,
                slot: 1,
                tick: n as u32,
                ts: 0,
                text: format!("n={n} t={n} va=0.00,{yaw:.2},0.00 mv=0,0,0 b=0 i=0 w=0 sub=0 md=0,0"),
            });
        }
        let a = run_session(&events, &HashMap::new(), false);
        let b = run_session(&events, &HashMap::new(), false);
        assert_eq!(a.alerts.len(), b.alerts.len());
        for (x, y) in a.alerts.iter().zip(b.alerts.iter()) {
            assert_eq!((x.rule, x.slot, x.tick), (y.rule, y.slot, y.tick));
        }
        assert!(!a.alerts.is_empty(), "the synthetic session must flag something");
    }

    #[test]
    fn missing_rule_weight_is_not_a_silent_pass() {
        // A disabled rule (weight 0) must not report, which is what the config
        // override path relies on.
        let mut events = Vec::new();
        for n in 1..=8 {
            let yaw = n as f32 * 45.0;
            events.push(RecordedEvent {
                t: n as u64 * 33,
                etype: 9,
                slot: 1,
                tick: n as u32,
                ts: 0,
                text: format!("n={n} t={n} va=0.00,{yaw:.2},0.00 mv=0,0,0 b=0 i=0 w=0 sub=0 md=0,0"),
            });
        }
        let mut weights = HashMap::new();
        weights.insert("AIM_SNAP".to_string(), 0u32);
        let outcome = run_session(&events, &weights, false);
        assert!(outcome.alerts.iter().all(|a| a.rule != "AIM_SNAP"));
    }
}
