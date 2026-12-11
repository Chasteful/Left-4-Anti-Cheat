//! Line-oriented scenario files.
//!
//! ```text
//! map = c1m1_hotel
//! maxclients = 8
//! tick_interval = 0.0333
//! player = 1 | 76561198000000001 | testp | bot=0 addr=127.0.0.1:27005
//! event = 0.5 USERCMD slot=1 text=n=1 t=15 va=0.0,0.0,90.0 mv=450,0,0 b=1 i=0 w=0 sub=0 md=0,0
//! ```
//!
//! The parser turns a scenario into the exact record list a real producer
//! would have written: `LEVEL_INIT` + `SERVER_ACTIVATE` at tick 0, then the
//! `player = ...` lines as `PLAYER_CONNECT`/`PLAYER_INFO`, then the events
//! sorted stably by time with a monotone tick derived from `time * 30 / 1000`.

use l4ac::replay::event_type;

pub const SLOT_NONE: u32 = 0xFFFF_FFFF;
pub const SLOT_SERVER: u32 = 0xFFFF_FFFE;

pub const EV_LEVEL_INIT: u16 = 3;
pub const EV_SERVER_ACTIVATE: u16 = 4;
pub const EV_PLAYER_CONNECT: u16 = 5;
pub const EV_PLAYER_INFO: u16 = 10;

pub const DEFAULT_MAP: &str = "l4ac_sim_map";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SimEvent {
    /// Milliseconds since the start of the session, used for pacing.
    pub t_ms: u64,
    pub etype: u16,
    pub slot: u32,
    pub tick: u32,
    pub steamid: u64,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Player {
    pub slot: u32,
    pub steamid: u64,
    pub name: String,
    pub bot: bool,
    pub addr: String,
}

#[derive(Debug, Clone)]
pub struct Scenario {
    pub map: String,
    pub max_clients: u32,
    pub tick_interval: f32,
    pub players: Vec<Player>,
    /// Every record to write, in emission order.
    pub events: Vec<SimEvent>,
}

struct RawEvent {
    t_ms: u64,
    etype: u16,
    slot: u32,
    text: String,
}

pub fn parse_scenario(source: &str) -> Result<Scenario, String> {
    let mut map: Option<String> = None;
    let mut max_clients: u32 = 0;
    let mut tick_interval: f32 = 1.0 / 30.0;
    let mut players: Vec<Player> = Vec::new();
    let mut raw: Vec<RawEvent> = Vec::new();

    for (index, line) in source.lines().enumerate() {
        let lineno = index + 1;
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            return Err(format!("line {lineno}: expected `key = value`, got `{line}`"));
        };
        match key.trim().to_ascii_lowercase().as_str() {
            "map" => {
                let value = value.trim();
                if value.is_empty() {
                    return Err(format!("line {lineno}: map must not be empty"));
                }
                map = Some(value.to_string());
            }
            "maxclients" => {
                max_clients = parse_number(value, lineno)?;
            }
            "tick_interval" => {
                let parsed: f32 = value
                    .trim()
                    .parse()
                    .map_err(|_| format!("line {lineno}: bad tick_interval `{}`", value.trim()))?;
                if !parsed.is_finite() || parsed <= 0.0 {
                    return Err(format!("line {lineno}: tick_interval must be > 0"));
                }
                tick_interval = parsed;
            }
            "player" => players.push(parse_player(value, lineno)?),
            "event" => raw.push(parse_event(value, lineno)?),
            other => {
                return Err(format!("line {lineno}: unknown directive `{other}`"));
            }
        }
    }

    ensure_unique_slots(&players)?;
    let map = map.unwrap_or_else(|| DEFAULT_MAP.to_string());

    // Stable sort: scenario events are emitted in file order unless a later
    // line has an earlier timestamp, exactly as documented.
    raw.sort_by_key(|event| event.t_ms);

    let mut events = Vec::with_capacity(raw.len() + 2 + players.len() * 2);
    events.push(SimEvent {
        t_ms: 0,
        etype: EV_LEVEL_INIT,
        slot: SLOT_SERVER,
        tick: 0,
        steamid: 0,
        text: map.clone(),
    });
    events.push(SimEvent {
        t_ms: 0,
        etype: EV_SERVER_ACTIVATE,
        slot: SLOT_SERVER,
        tick: 0,
        steamid: 0,
        text: format!("edicts={} maxclients={max_clients}", max_clients + 1),
    });
    for player in &players {
        events.push(SimEvent {
            t_ms: 0,
            etype: EV_PLAYER_CONNECT,
            slot: player.slot,
            tick: 0,
            steamid: 0,
            text: format!("name={} addr={}", player.name, player.addr),
        });
        events.push(SimEvent {
            t_ms: 0,
            etype: EV_PLAYER_INFO,
            slot: player.slot,
            tick: 0,
            // `sid=` is the 64-bit SteamID, exactly like the extension's
            // `name=%s sid=%llu bot=%d` payload; the consumer's state table
            // keys sessions on it.
            steamid: player.steamid,
            text: format!(
                "name={} sid={} bot={}",
                player.name,
                player.steamid,
                u8::from(player.bot)
            ),
        });
    }

    let mut last_tick = 0u32;
    for event in raw {
        // `t as u32 * 30 / 1000`, done in u64 so a long uptime cannot
        // overflow, then clamped to stay non-decreasing.
        let computed = ((event.t_ms as u128) * 30 / 1000) as u32;
        let tick = computed.max(last_tick);
        last_tick = tick;
        let steamid = players
            .iter()
            .find(|player| player.slot == event.slot)
            .map(|player| player.steamid)
            .unwrap_or(0);
        events.push(SimEvent {
            t_ms: event.t_ms,
            etype: event.etype,
            slot: event.slot,
            tick,
            steamid,
            text: event.text,
        });
    }

    Ok(Scenario {
        map,
        max_clients,
        tick_interval,
        players,
        events,
    })
}

fn ensure_unique_slots(players: &[Player]) -> Result<(), String> {
    for (index, player) in players.iter().enumerate() {
        if players[..index]
            .iter()
            .any(|other| other.slot == player.slot)
        {
            return Err(format!("player slot {} is declared twice", player.slot));
        }
    }
    Ok(())
}

fn parse_number<T: std::str::FromStr>(value: &str, lineno: usize) -> Result<T, String> {
    value
        .trim()
        .parse()
        .map_err(|_| format!("line {lineno}: bad number `{}`", value.trim()))
}

fn parse_player(value: &str, lineno: usize) -> Result<Player, String> {
    let parts: Vec<&str> = value.split('|').collect();
    if parts.len() < 3 {
        return Err(format!(
            "line {lineno}: player needs `slot | steamid | name` (got `{}`)",
            value.trim()
        ));
    }
    let slot: u32 = parse_number(parts[0], lineno)?;
    if slot == SLOT_NONE || slot == SLOT_SERVER {
        return Err(format!("line {lineno}: player slot {slot:#x} is reserved"));
    }
    let steamid: u64 = parse_number(parts[1], lineno)?;
    let name = parts[2].trim();
    if name.is_empty() {
        return Err(format!("line {lineno}: player name must not be empty"));
    }
    let mut player = Player {
        slot,
        steamid,
        name: name.to_string(),
        bot: false,
        addr: "127.0.0.1:27005".to_string(),
    };
    for extra in &parts[3..] {
        for token in extra.split_whitespace() {
            let Some((key, value)) = token.split_once('=') else {
                return Err(format!(
                    "line {lineno}: bad player option `{token}` (want key=value)"
                ));
            };
            match key.to_ascii_lowercase().as_str() {
                "bot" => {
                    player.bot = matches!(value, "1" | "true" | "TRUE" | "True");
                }
                "addr" => {
                    player.addr = value.to_string();
                }
                other => {
                    return Err(format!("line {lineno}: unknown player option `{other}`"));
                }
            }
        }
    }
    Ok(player)
}

fn parse_event(value: &str, lineno: usize) -> Result<RawEvent, String> {
    let (time_token, rest) = split_word(value).ok_or_else(|| {
        format!("line {lineno}: event needs `<seconds> <TYPE> [slot=...] [text=...]`")
    })?;
    let seconds: f64 = time_token
        .parse()
        .map_err(|_| format!("line {lineno}: bad event time `{time_token}`"))?;
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(format!("line {lineno}: bad event time `{time_token}`"));
    }
    let t_ms = (seconds * 1000.0).round() as u64;

    let (type_token, rest) = split_word(rest)
        .ok_or_else(|| format!("line {lineno}: event `{time_token}` has no type"))?;
    let upper = type_token.to_ascii_uppercase();
    let etype = event_type(&upper)
        .ok_or_else(|| format!("line {lineno}: unknown event type `{type_token}`"))?;

    let mut slot = SLOT_NONE;
    let mut rest = rest.trim_start();
    if let Some(after) = rest.strip_prefix("slot=") {
        let (slot_token, tail) = split_word(after)
            .ok_or_else(|| format!("line {lineno}: `slot=` needs a value"))?;
        slot = match slot_token.to_ascii_lowercase().as_str() {
            "none" => SLOT_NONE,
            "server" => SLOT_SERVER,
            _ => slot_token
                .parse()
                .map_err(|_| format!("line {lineno}: bad slot `{slot_token}`"))?,
        };
        rest = tail;
    }

    // `text=` consumes the rest of the line verbatim (only the line's
    // trailing whitespace was trimmed above), so payload text may contain
    // spaces and `=` signs.
    let text = match rest.find("text=") {
        Some(position) => rest[position + "text=".len()..].to_string(),
        None => String::new(),
    };

    Ok(RawEvent {
        t_ms,
        etype,
        slot,
        text,
    })
}

fn split_word(input: &str) -> Option<(&str, &str)> {
    let input = input.trim_start();
    if input.is_empty() {
        return None;
    }
    match input.find(char::is_whitespace) {
        Some(index) => Some((&input[..index], input[index..].trim_start())),
        None => Some((input, "")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCENARIO: &str = r#"
# header
map = c1m1_hotel
maxclients = 8
tick_interval = 0.0333

player = 1 | 76561198000000001 | testp | bot=0
player = 2 | 76561198000000002 | botty | bot=1 addr=10.0.0.2:27005

event = 0.5 USERCMD slot=1 text=n=1 t=15 va=0.0,0.0,90.0 mv=450,0,0 b=1 i=0 w=0 sub=0 md=0,0
event = 0.6 PLAYER_EYE slot=1 text=eye=100.0,200.0,64.0 va=0.0,0.0,90.0 bot=0 dead=0
event = 1.0 PLAYER_HIT slot=1 text=dmg=27 weapon=rifle hitgroup=2 tgt=2 vk=player aeye=1.0,2.0,3.0 ava=0.0,0.0,90.0 veye=4.0,5.0,6.0
"#;

    #[test]
    fn parses_a_scenario_with_payload_text_spaces() {
        let scenario = parse_scenario(SCENARIO).unwrap();
        assert_eq!(scenario.map, "c1m1_hotel");
        assert_eq!(scenario.max_clients, 8);
        assert!((scenario.tick_interval - 0.0333).abs() < 1e-6);
        assert_eq!(scenario.players.len(), 2);
        assert_eq!(scenario.players[0].name, "testp");
        assert!(!scenario.players[0].bot);
        assert!(scenario.players[1].bot);
        assert_eq!(scenario.players[1].addr, "10.0.0.2:27005");

        // LEVEL_INIT, SERVER_ACTIVATE, 2 players x (CONNECT + INFO), 3 events.
        assert_eq!(scenario.events.len(), 2 + 4 + 3);
        assert_eq!(scenario.events[0].etype, EV_LEVEL_INIT);
        assert_eq!(scenario.events[0].text, "c1m1_hotel");
        assert_eq!(scenario.events[0].slot, SLOT_SERVER);
        assert_eq!(scenario.events[1].etype, EV_SERVER_ACTIVATE);
        assert_eq!(scenario.events[1].text, "edicts=9 maxclients=8");

        let connect = &scenario.events[2];
        assert_eq!(connect.etype, EV_PLAYER_CONNECT);
        assert_eq!(connect.text, "name=testp addr=127.0.0.1:27005");
        let info = &scenario.events[3];
        assert_eq!(info.etype, EV_PLAYER_INFO);
        assert_eq!(info.text, "name=testp sid=76561198000000001 bot=0");
        assert_eq!(info.steamid, 76561198000000001);
        assert_eq!(scenario.events[5].text, "name=botty sid=76561198000000002 bot=1");
        assert_eq!(scenario.events[5].steamid, 76561198000000002);

        let hit = scenario.events.last().unwrap();
        assert_eq!(hit.etype, 12);
        assert_eq!(hit.slot, 1);
        assert_eq!(hit.steamid, 76561198000000001);
        assert_eq!(hit.tick, 30);
        assert_eq!(
            hit.text,
            "dmg=27 weapon=rifle hitgroup=2 tgt=2 vk=player aeye=1.0,2.0,3.0 ava=0.0,0.0,90.0 veye=4.0,5.0,6.0"
        );

        let text = &scenario.events[2 + 4].text;
        assert!(text.starts_with("n=1 t=15 va=0.0,0.0,90.0 mv=450,0,0 "));
        assert!(text.ends_with("sub=0 md=0,0"));
        assert_eq!(scenario.events[2 + 4].tick, 15);
    }

    #[test]
    fn sorts_unordered_times_stably_and_keeps_ticks_monotone() {
        let scenario = parse_scenario(
            "event = 2.0 PLAYER_EYE slot=none text=second\n\
             event = 0.5 USERCMD slot=server text=first\n\
             event = 0.5 PLAYER_EYE slot=3 text=tie-1\n\
             event = 0.5 PLAYER_EYE slot=4 text=tie-2\n",
        )
        .unwrap();
        let texts: Vec<&str> = scenario.events[2..].iter().map(|e| e.text.as_str()).collect();
        assert_eq!(texts, ["first", "tie-1", "tie-2", "second"]);
        let ticks: Vec<u32> = scenario.events[2..].iter().map(|e| e.tick).collect();
        assert!(ticks.windows(2).all(|w| w[0] <= w[1]));
        assert_eq!(scenario.events[2].slot, SLOT_SERVER);
        assert_eq!(scenario.events[3].slot, 3);
        assert_eq!(scenario.events[5].slot, SLOT_NONE);
    }

    #[test]
    fn type_names_are_case_insensitive_and_unknown_types_fail() {
        let scenario =
            parse_scenario("event = 0 usercmd slot=1 text=n=1\nevent = 0 player_hit slot=2\n")
                .unwrap();
        assert_eq!(scenario.events[2].etype, 9);
        assert_eq!(scenario.events[3].etype, 12);

        let error = parse_scenario("event = 0 NOT_A_TYPE\n").unwrap_err();
        assert!(error.contains("line 1"), "{error}");
        assert!(error.contains("NOT_A_TYPE"), "{error}");
    }

    #[test]
    fn missing_map_defaults_and_absent_text_is_empty() {
        let scenario = parse_scenario("event = 0 LEVEL_INIT slot=server\n").unwrap();
        assert_eq!(scenario.map, DEFAULT_MAP);
        assert_eq!(scenario.max_clients, 0);
        assert_eq!(scenario.events[0].text, "l4ac_sim_map");
        assert_eq!(scenario.events[1].text, "edicts=1 maxclients=0");
        assert_eq!(scenario.events[2].slot, SLOT_SERVER);
        assert_eq!(scenario.events[2].text, "");
    }

    #[test]
    fn rejects_malformed_lines_with_line_numbers() {
        assert!(parse_scenario("map c1m1\n").unwrap_err().contains("line 1"));
        assert!(parse_scenario("bogus = 1\n").unwrap_err().contains("line 1"));
        assert!(parse_scenario("player = 1 | notanumber | x\n")
            .unwrap_err()
            .contains("line 1"));
        assert!(parse_scenario("event = -1 USERCMD\n")
            .unwrap_err()
            .contains("line 1"));
        assert!(parse_scenario("player = 1 | 2 | a\nplayer = 1 | 3 | b\n")
            .unwrap_err()
            .contains("twice"));
    }

    #[test]
    fn event_type_coverage() {
        let expected = [
            ("HEARTBEAT", 1),
            ("CLIENT_COMMAND", 2),
            ("LEVEL_INIT", 3),
            ("SERVER_ACTIVATE", 4),
            ("PLAYER_CONNECT", 5),
            ("PLAYER_DISCONNECT", 6),
            ("LOG", 7),
            ("USERCMD_BATCH", 8),
            ("USERCMD", 9),
            ("PLAYER_INFO", 10),
            ("PLAYER_EYE", 11),
            ("PLAYER_HIT", 12),
        ];
        for (name, id) in expected {
            assert_eq!(event_type(name), Some(id), "{name}");
        }
        assert_eq!(event_type("NOPE"), None);
        assert_eq!(event_type("heartbeat"), None, "trait is case-sensitive; sim upper-cases");
    }
}
