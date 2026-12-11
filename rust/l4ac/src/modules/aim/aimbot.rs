// AIMBOT - a server-confirmed hit landed on a view that the client was holding
// on the victim while the mouse delivered nothing.
//
// 800 units out while the crosshair sits 0.1-3.6 deg off it for twenty ticks
// straight, and the view walks onto the target at 1-2 deg per tick while `md`
// stays at 0. A human cannot do that: a view rotation of one degree needs tens
// of mouse counts at any sane sensitivity, so a rotation with `md` at zero is
// driven by the client, not by the hand.
//
//   * the view is on the victim (<= 4 deg) for at least six of the eight ticks
//     before the shot - the crosshair was glued, not swept through;
//   * at least three of those ticks rotated the view by >= 1 deg with `md` at
//     or below 2 counts - the client turned the view itself;
//   * the view travelled >= 4 deg over the window - a crosshair that never
//     moved was lined up by the target walking into it, which is ordinary play;
//   * the firing command is itself within 4 deg of the victim.
//
// A human hit reaches its view with mouse movement on the approach, so the rule
// stays silent for ordinary play. It is an accumulator, not a per-hit alert: one
// hit is weak evidence (a lucky crosshair placement), eight are not (headshots
// count double). Records without the geometry fields score nothing.

use std::collections::{HashMap, VecDeque};

use crate::modules::parse::{aim_error, parse_hit, parse_usercmd, Victim};
use crate::modules::{Check, Ev, World};
use crate::debug::DebugBook;
use crate::detector::{SlotState, EV_PLAYER_HIT, EV_USERCMD};

/// How far back the firing command is searched for, in ticks (~400 ms at 30 Hz).
const WINDOW_TICKS: u32 = 13;
/// Commands in the approach window (~270 ms at 30 Hz).
const APPROACH_TICKS: usize = 8;
/// Commands kept per player; the window needs far fewer, this is the ring size.
const CMD_CAP: usize = 48;
/// A headshot is aimed at the model centre, so the view is within a few degrees.
const HEAD_LOCK_DEG: f32 = 4.0;
/// Chest-to-head distance used to scale the body lock tolerance.
const BODY_HITBOX_UNITS: f32 = 30.0;
/// A point-blank body shot subtends a huge angle; cap the lock tolerance.
const MAX_LOCK_DEG: f32 = 15.0;
/// How many of the approach ticks must be on target.
const ON_TARGET_MIN: usize = 6;
/// A view rotation at or above this needs mouse input to be honest.
const SILENT_ROT_DEG: f32 = 1.0;
/// Mouse counts (per axis) at or below this cannot produce that rotation.
const NO_MOUSE: i32 = 2;
/// How many approach ticks must show a rotation without mouse input.
const SILENT_TICKS_MIN: usize = 3;
/// The view must have travelled at least this much over the window.
const VIEW_MOVED_MIN: f32 = 4.0;
const HEAD_WEIGHT: f32 = 2.0;
const BODY_WEIGHT: f32 = 1.0;
/// Accumulated weight at which the rule speaks.
const ALERT_AT: f32 = 8.0;
/// Idle decay: one point per four seconds without a hit (~120 ticks at 30 Hz).
const DECAY_TICKS: u32 = 120;
/// Classification threshold for the debug card only: a jump this large between
/// two commands, with no mouse input, is what a one-tick lock looks like. It does
/// not score (see `VIEW_MOVED_MIN` / `ON_TARGET_MIN` for that).
const SNAP_DEG_MIN: f32 = 8.0;

#[derive(Default)]
pub struct Aimbot {
    st: HashMap<u32, St>,
}

#[derive(Clone, Copy)]
struct Cmd {
    tick: u32,
    va: [f32; 3],
    md: [i32; 2],
}

#[derive(Default)]
struct St {
    /// Recent commands, oldest first: the view of each tick is what the server
    /// processed, and the mouse deltas say whether the client moved it.
    cmds: VecDeque<Cmd>,
    score: f32,
    /// Tick of the last event seen, for the idle decay.
    last_tick: u32,
    /// Hits this slot took that the rule could inspect. Only the tests read it
    /// (one blast is one point, so it must not count every pellet); it is cheap
    /// enough to keep next to the score.
    hits_seen: u32,
    /// Tick of the last scored hit: one blast (all its pellets) is one point.
    last_hit_tick: Option<u32>,
}

/// What the approach window says about one hit.
#[derive(Default)]
struct Approach {
    on_target: usize,
    silent_rot: usize,
    moved: f32,
}

impl St {
    fn push(&mut self, cmd: Cmd) {
        self.cmds.push_back(cmd);
        while self.cmds.len() > CMD_CAP {
            self.cmds.pop_front();
        }
    }

    /// The command whose view is closest to the victim, within `now - WINDOW`.
    fn best(&self, now: u32, aeye: [f32; 3], veye: [f32; 3]) -> Option<(usize, f32)> {
        let mut best: Option<(usize, f32)> = None;
        for (i, c) in self.cmds.iter().enumerate() {
            if now.saturating_sub(c.tick) > WINDOW_TICKS {
                continue;
            }
            let err = aim_error(aeye, c.va, veye);
            if best.map(|(_, b)| err < b).unwrap_or(true) {
                best = Some((i, err));
            }
        }
        best
    }

    /// Measures the `APPROACH_TICKS` commands ending at `i`: how long the view
    /// was on the victim and how much of the view motion the mouse explains.
    /// A missing command means the window cannot be proven, so `None`.
    fn approach(&self, i: usize, aeye: [f32; 3], veye: [f32; 3], tol: f32) -> Option<Approach> {
        let lo = i.checked_sub(APPROACH_TICKS - 1)?;
        let mut it = self.cmds.iter().skip(lo);
        let mut prev: Option<&Cmd> = None;
        let mut wins = 0usize;
        let mut a = Approach::default();
        for c in it.by_ref().take(APPROACH_TICKS) {
            wins += 1;
            if aim_error(aeye, c.va, veye) <= tol {
                a.on_target += 1;
            }
            if let Some(p) = prev {
                let rot = rot_between(p.va, c.va);
                a.moved += rot;
                if rot >= SILENT_ROT_DEG {
                    // The rotation happened between the two commands; the later
                    // command carries the mouse delta that produced it.
                    if c.md[0].abs() <= NO_MOUSE && c.md[1].abs() <= NO_MOUSE {
                        a.silent_rot += 1;
                    }
                }
            }
            prev = Some(c);
        }
        if wins < APPROACH_TICKS {
            return None;
        }
        Some(a)
    }
}

/// Unit direction of a view angle (Source: yaw around Z, pitch up).
fn dir(va: [f32; 3]) -> [f32; 3] {
    let p = va[0].to_radians();
    let y = va[1].to_radians();
    let cp = p.cos();
    [cp * y.cos(), cp * y.sin(), -p.sin()]
}

/// Angle between two view angles, in degrees.
fn rot_between(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (a, b) = (dir(a), dir(b));
    let d = (a[0] * b[0] + a[1] * b[1] + a[2] * b[2]).clamp(-1.0, 1.0);
    d.acos().to_degrees()
}

impl Aimbot {
    /// One event's decision: push the command, or score a hit.
    fn evaluate(&mut self, ev: &Ev<'_>, _dbg: &mut DebugBook) -> Option<String> {
        if ev.etype != EV_USERCMD && ev.etype != EV_PLAYER_HIT {
            return None;
        }
        let st = self.st.entry(ev.slot).or_default();
        // Idle decay: a player who stops shooting loses the accumulated weight
        // instead of carrying it through the rest of the map.
        if ev.tick.saturating_sub(st.last_tick) >= DECAY_TICKS {
            st.score = (st.score - 1.0).max(0.0);
        }
        st.last_tick = ev.tick;

        if ev.etype == EV_USERCMD {
            if let Some(c) = parse_usercmd(ev.text) {
                // tick_count == INT_MIN marks the level-start commands, whose
                // angles are meaningless.
                if c.t != i32::MIN && c.n != 0 {
                    st.push(Cmd {
                        tick: ev.tick,
                        va: c.va,
                        md: c.md,
                    });
                }
            }
            return None;
        }

        let hit = parse_hit(ev.text)?;
        // One shot can produce several PLAYER_HIT records: shotgun pellets each
        // damage the same victim on the same tick. Scored separately a single
        // legitimate blast would cross the threshold on its own, so only the
        // first record of a tick counts.
        if st.last_hit_tick == Some(ev.tick) {
            return None;
        }
        st.last_hit_tick = Some(ev.tick);
        // `tgt < 0` is normal for a common infected: there is no client slot to
        // name, the entity index alone identifies nothing durable, but the
        // collector still sends the victim head point as `veye`. Only missing
        // geometry (both ends zero) means the shot cannot be measured.
        if !hit.resolved() {
            return None;
        }
        let (i, best_err) = st.best(ev.tick, hit.aeye, hit.veye)?;
        // How far the view may be from the recorded victim point and still count
        // as "on the victim": the head is a fixed few degrees, a body shot points
        // at the chest while the point is the head, so it scales with distance.
        let tol = if hit.hitgroup == 1 {
            HEAD_LOCK_DEG
        } else {
            let d = [
                hit.veye[0] - hit.aeye[0],
                hit.veye[1] - hit.aeye[1],
                hit.veye[2] - hit.aeye[2],
            ];
            let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
            (BODY_HITBOX_UNITS / dist.max(1.0))
                .atan()
                .to_degrees()
                .clamp(HEAD_LOCK_DEG, MAX_LOCK_DEG)
        };
        let ap = st.approach(i, hit.aeye, hit.veye, tol)?;
        // Peak/turn geometry: how the view got onto the victim and left it again.
        let prev = i.checked_sub(1).and_then(|k| st.cmds.get(k)).copied();
        let shot = st.cmds.get(i).copied();
        let next = st.cmds.get(i + 1).copied();
        let jump_in = prev
            .zip(shot)
            .map(|(p, c)| rot_between(p.va, c.va))
            .unwrap_or(0.0);
        let jump_out = shot
            .zip(next)
            .map(|(c, n)| rot_between(c.va, n.va))
            .unwrap_or(0.0);
        let err_prev = prev
            .map(|p| aim_error(hit.aeye, p.va, hit.veye))
            .unwrap_or(0.0);
        let md_shot = shot.map(|c| c.md).unwrap_or([0, 0]);
        let silent_in = md_shot[0].abs() <= NO_MOUSE && md_shot[1].abs() <= NO_MOUSE;
        // Two shapes of the same cheat, both score:
        //   GLUED -- the view rides the victim for a stretch of ticks with no
        //            mouse input (tracking aim).
        //   SNAP  -- the view was off the victim, jumped onto it inside one
        //            command and the client reported no mouse movement for that
        //            command (Plain / one-frame lock). A human flick of the same
        //            size always carries mouse delta, so the missing input is
        //            what makes this a cheat rather than a good player.
        let glued = best_err <= tol
            && ap.on_target >= ON_TARGET_MIN
            && ap.silent_rot >= SILENT_TICKS_MIN
            && ap.moved >= VIEW_MOVED_MIN;
        let snapped = best_err <= tol && jump_in >= SNAP_DEG_MIN && silent_in && err_prev > tol;
        st.hits_seen += 1;
        if glued || snapped {
            st.score += if hit.hitgroup == 1 {
                HEAD_WEIGHT
            } else {
                BODY_WEIGHT
            };
        } else {
            st.score = (st.score - 1.0).max(0.0);
        }

        if st.score < ALERT_AT {
            return None;
        }
        // Drop back to half so the next eight hits are needed again; without
        // this a cheater would alert on every subsequent shot.
        st.score = ALERT_AT / 2.0;
        // A common infected has no client slot: `tgt` stays -1 for the whole
        // horde, so the name has to come from the victim kind.
        let on = match hit.victim {
            Victim::Common => "a common infected".to_string(),
            _ => format!("slot {}", hit.tgt),
        };
        let how = if snapped {
            format!(
                "snapped {:.1} deg onto {on} inside one command with no mouse input (from {:.1} deg off, left {:.1} deg after the shot)",
                jump_in, err_prev, jump_out
            )
        } else {
            format!(
                "held on {on} at {:.1} deg over {}/{} ticks while the view moved {:.1} deg without mouse input on {}",
                best_err, ap.on_target, APPROACH_TICKS, ap.moved, ap.silent_rot
            )
        };
        // `infected_hurt` carries no weapon id, so the collector sends "?".
        let weapon = if hit.weapon == "?" {
            String::new()
        } else {
            format!(" weapon={}", hit.weapon)
        };
        Some(format!(
            "{how}: dmg={} hitgroup={}{weapon} t={}",
            hit.dmg, hit.hitgroup, ev.tick
        ))
    }
}

impl Check for Aimbot {
    fn name(&self) -> &'static str {
        "AIMBOT"
    }

    fn observe(
        &mut self,
        ev: &Ev<'_>,
        _slot: &mut SlotState,
        _world: &World,
        _dbg: &mut DebugBook,
    ) -> Option<String> {
        self.evaluate(ev, _dbg)
    }

    fn forget(&mut self, slot: u32) {
        self.st.remove(&slot);
    }

    fn reset(&mut self) {
        for st in self.st.values_mut() {
            st.cmds.clear();
        }
    }

    fn clear(&mut self) {
        self.st.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    use crate::clock::Stamp;
    use crate::detector::SessionId;

    fn slot() -> SlotState {
        SlotState {
            session: SessionId(1),
            joined: None,
            eye: None,
            bot: false,
            score: 0,
            rule_vl: BTreeMap::new(),
            name: String::new(),
            addr: String::new(),
            steamid: 0,
        }
    }

    fn world() -> World {
        World {
            enemies: Vec::new(),
            tick_rate: 30.0,
        }
    }

    fn cmd(tick: u32, yaw: f32, mdx: i32, mdy: i32) -> String {
        format!(
            "n={} t={} va=0,{yaw},0 mv=0,0,0 b=0 i=0 w=0 sub=0 md={mdx},{mdy}",
            tick + 1,
            tick
        )
    }

    /// A body shot 800 units out: the view points at the chest, the recorded
    /// point is the head.
    const HIT: &str = "dmg=22 weapon=smg hitgroup=2 tgt=2 aeye=0,0,64 ava=0,0,0 veye=800,0,64";

    /// The same shot into a common infected: no client slot to name (`tgt=-1`),
    /// no weapon id (`weapon=?`), but the collector still sends the victim head.
    const HIT_COMMON: &str =
        "dmg=32 weapon=? hitgroup=1 tgt=-1 vk=common aeye=0,0,64 ava=0,0,0 veye=800,0,64";

    fn feed(rule: &mut Aimbot, etype: u16, tick: u32, text: &str) -> Option<String> {
        let mut st = slot();
        let mut dbg = DebugBook::new();
        let ev = Ev {
            etype,
            slot: 1,
            tick,
            now: Stamp::from_millis(tick as u64 * 33),
            text,
        };
        rule.observe(&ev, &mut st, &world(), &mut dbg)
    }

    /// Presents the eight approach commands of a glued view: the view decelerates
    /// onto yaw 0, one or two degrees per tick, with the given mouse delta.
    /// `yaws[7]` must be the firing command.
    fn approach(rule: &mut Aimbot, tick: u32, yaws: [f32; 8], md: (i32, i32)) {
        for (k, yaw) in yaws.iter().enumerate() {
            let t = tick - 7 + k as u32;
            feed(rule, EV_USERCMD, t, &cmd(t, *yaw, md.0, md.1));
        }
    }

    /// Parks the view 15 degrees off the victim for eight ticks, then writes a
    /// single command that sits on the head: the Plain one-frame lock.
    fn snap(rule: &mut Aimbot, tick: u32, shot_md: (i32, i32)) {
        for k in 0..7u32 {
            let t = tick - 8 + k;
            feed(rule, EV_USERCMD, t, &cmd(t, -15.0, 0, 0));
        }
        feed(
            rule,
            EV_USERCMD,
            tick,
            &cmd(tick, 0.0, shot_md.0, shot_md.1),
        );
    }

    #[test]
    fn glued_tracking_without_mouse_accumulates_into_an_alert() {
        let mut rule = Aimbot::default();
        let mut alerts = 0;
        // Eight body hits: 8 x 1.0 crosses the threshold once.
        for k in 0..8u32 {
            let t = 100 + k * 12;
            // The crosshair walks onto the target at 1-2 deg per tick while the
            // mouse delivers nothing: a client-side rotation.
            approach(
                &mut rule,
                t,
                [-7.0, -5.2, -3.7, -2.5, -1.6, -0.9, -0.4, 0.0],
                (0, 0),
            );
            if let Some(d) = feed(&mut rule, EV_PLAYER_HIT, t, HIT) {
                alerts += 1;
                assert!(d.contains("without mouse input"), "detail: {d}");
                assert!(d.contains("slot 2"), "detail: {d}");
            }
        }
        assert_eq!(
            alerts, 1,
            "eight glued silent body shots alert exactly once"
        );
    }

    #[test]
    fn a_common_infected_hit_scores_and_is_named_in_the_alert() {
        let mut rule = Aimbot::default();
        let mut alerts = Vec::new();
        // Head hits weigh 2.0: four of them cross the threshold once.
        for k in 0..4u32 {
            let t = 100 + k * 12;
            approach(
                &mut rule,
                t,
                [-7.0, -5.2, -3.7, -2.5, -1.6, -0.9, -0.4, 0.0],
                (0, 0),
            );
            if let Some(d) = feed(&mut rule, EV_PLAYER_HIT, t, HIT_COMMON) {
                alerts.push(d);
            }
        }
        assert_eq!(
            alerts.len(),
            1,
            "four glued silent head shots on commons alert once: {alerts:?}"
        );
        let detail = &alerts[0];
        assert_eq!(
            detail.matches("a common infected").count(),
            1,
            "the hold names the horde victim: {detail}"
        );
        assert!(!detail.contains("slot -1"), "unknown slot leaked: {detail}");
        assert!(
            !detail.contains("weapon="),
            "unknown weapon leaked: {detail}"
        );
    }

    #[test]
    fn a_mouse_driven_approach_does_not_score() {
        let mut rule = Aimbot::default();
        for k in 0..20u32 {
            let t = 100 + k * 12;
            // Same view, but the client actually moved the mouse on the way in.
            approach(
                &mut rule,
                t,
                [-7.0, -5.2, -3.7, -2.5, -1.6, -0.9, -0.4, 0.0],
                (14, 0),
            );
            assert!(feed(&mut rule, EV_PLAYER_HIT, t, HIT).is_none());
        }
    }

    #[test]
    fn a_held_crosshair_without_view_motion_does_not_score() {
        let mut rule = Aimbot::default();
        for k in 0..20u32 {
            let t = 100 + k * 12;
            // Perfectly still crosshair, no mouse input: the target walked into
            // the view, which is ordinary play.
            approach(&mut rule, t, [0.0; 8], (0, 0));
            assert!(feed(&mut rule, EV_PLAYER_HIT, t, HIT).is_none());
        }
    }

    #[test]
    fn shotgun_pellets_on_one_tick_count_as_one_shot() {
        let mut rule = Aimbot::default();
        // A single shotgun blast that hits the same common infected with eight
        // pellets arrives as eight PLAYER_HIT records on the same tick. Scored
        // one by one they would cross the alert threshold instantly; they must
        // count as the one shot they are.
        let t = 100;
        approach(
            &mut rule,
            t,
            [-7.0, -5.2, -3.7, -2.5, -1.6, -0.9, -0.4, 0.0],
            (0, 0),
        );
        let mut scored = 0;
        for _ in 0..8 {
            let d = feed(
                &mut rule,
                EV_PLAYER_HIT,
                t,
                "dmg=12 weapon=shotgun hitgroup=1 tgt=210 vk=common aeye=0,0,64 ava=0,0,0 veye=800,0,64",
            );
            if d.is_some() {
                scored += 1;
            }
        }
        assert_eq!(scored, 0, "one blast is one point, never an alert");
        assert_eq!(
            rule.st.get(&1).map(|s| s.hits_seen).unwrap_or(0),
            1,
            "only the first pellet of the tick is a scored hit"
        );
    }

    #[test]
    fn a_record_without_geometry_scores_nothing() {
        let mut rule = Aimbot::default();
        for k in 0..20u32 {
            let t = 100 + k * 12;
            approach(
                &mut rule,
                t,
                [-7.0, -5.2, -3.7, -2.5, -1.6, -0.9, -0.4, 0.0],
                (0, 0),
            );
            assert!(feed(&mut rule, EV_PLAYER_HIT, t, "dmg=22 weapon=smg hitgroup=2").is_none());
        }
    }

    #[test]
    fn a_single_frame_lock_without_mouse_input_alerts() {
        let mut rule = Aimbot::default();
        let mut alerts = 0;
        for k in 0..8u32 {
            let t = 100 + k * 12;
            snap(&mut rule, t, (0, 0));
            if let Some(d) = feed(&mut rule, EV_PLAYER_HIT, t, HIT) {
                alerts += 1;
                assert!(d.contains("snapped"), "detail: {d}");
                assert!(d.contains("no mouse input"), "detail: {d}");
            }
        }
        assert_eq!(alerts, 1, "eight single-frame locks alert exactly once");
    }

    #[test]
    fn a_flick_with_mouse_input_does_not_count_as_a_snap() {
        let mut rule = Aimbot::default();
        for k in 0..20u32 {
            let t = 100 + k * 12;
            // The client reported mouse movement on the very tick that turned:
            // the turn is the player's, not the cheat's.
            snap(&mut rule, t, (14, 0));
            assert!(
                feed(&mut rule, EV_PLAYER_HIT, t, HIT).is_none(),
                "a mouse-driven flick must not score"
            );
        }
    }
}
