/** Wire types for the L4AC detection API (`GET /api/feed`). */

export interface ServerInfo {
  map: string
  tick: number
  players: number
  max_clients: number
  interval: number
  written: number
  dropped: number
  events_seen: number
  producer_pid: number
  /** Live `[punish] kick_vl`: reaches the bundle on every feed poll. */
  kick_vl: number
}

export interface Alert {
  ts: number
  rule: string
  slot: number
  score: number
  detail: string
  /** Per-rule VL snapshot when this alert fired (rule -> vl). */
  breakdown: Record<string, number>
}

export interface FeedEvent {
  seq: number
  type: number
  slot: number
  tick: number
  ts: number
  text: string
}

export interface PlayerMeta {
  slot: number
  name: string
  steamid: number
}

/** Live violation level per slot, mirrored from the detector. */
export interface SlotVl {
  slot: number
  vl: number
}

/** One punishment: who was removed, by which check, at which VL. */
export interface Kick {
  ts: number
  slot: number
  name: string
  steamid: number
  vl: number
  check: string
  reason: string
  /** Every rule's stacked VL at the moment of the kick (rule -> vl). */
  breakdown: Record<string, number>
}

/** A permanent blacklist entry (`GET /api/bans`). */
export interface Ban {
  steamid: string
  steamid64: number
  reason: string
}

export interface Feed {
  seq: number
  info: ServerInfo
  alerts: Alert[]
  players: PlayerMeta[]
  vl: SlotVl[]
  kicks: Kick[]
  events: FeedEvent[]
}

export const EMPTY_INFO: ServerInfo = {
  map: '',
  tick: 0,
  players: 0,
  max_clients: 0,
  interval: 0,
  written: 0,
  dropped: 0,
  events_seen: 0,
  producer_pid: 0,
  kick_vl: 0,
}

export const EV = {
  heartbeat: 1,
  clientCommand: 2,
  levelInit: 3,
  serverActivate: 4,
  playerConnect: 5,
  playerDisconnect: 6,
  log: 7,
  usercmdBatch: 8,
  usercmd: 9,
  playerInfo: 10,
  playerEye: 11,
  playerHit: 12,
} as const

export const EVENT_NAMES: Record<number, string> = {
  [EV.heartbeat]: 'HEARTBEAT',
  [EV.clientCommand]: 'CLIENT_COMMAND',
  [EV.levelInit]: 'LEVEL_INIT',
  [EV.serverActivate]: 'SERVER_ACTIVATE',
  [EV.playerConnect]: 'PLAYER_CONNECT',
  [EV.playerDisconnect]: 'PLAYER_DISCONNECT',
  [EV.log]: 'LOG',
  [EV.usercmdBatch]: 'USERCMD_BATCH',
  [EV.usercmd]: 'USERCMD',
  [EV.playerInfo]: 'PLAYER_INFO',
  [EV.playerEye]: 'PLAYER_EYE',
  [EV.playerHit]: 'PLAYER_HIT',
}

export const SLOT_NONE = 0xffff_ffff

/** One row of a debug card: `s` is the section (`state`, `combat`, a rule name). */
export interface DebugField {
  s: string
  k: string
  v: string
}

/** One player's debug card, composed by the detector's DebugBook. */
export interface DebugPlayer {
  slot: number
  title: string
  tick: number
  fields: DebugField[]
}

export interface DebugFeed {
  /** false means debug mode is off; the cards are then always empty */
  on: boolean
  players: DebugPlayer[]
}

/**
 * Only used before the first feed poll lands: the live limit comes from
 * `feed.info.kick_vl`, so editing `[punish] kick_vl` shows up within one poll.
 */
export const FALLBACK_KICK_VL = 60

/** "n=1 t=2 va=0,0,0 ..." -> Map */
export function parseKv(text: string): Map<string, string> {
  const out = new Map<string, string>()
  for (const part of text.split(' ')) {
    const i = part.indexOf('=')
    if (i > 0) out.set(part.slice(0, i), part.slice(i + 1))
  }
  return out
}

export interface UserCmd {
  n: number
  t: number
  pitch: number
  yaw: number
  roll: number
  fwd: number
  side: number
  up: number
  buttons: number
  mdx: number
  mdy: number
}

/** Parses a USERCMD payload; returns null for other event payloads. */
export function parseUserCmd(text: string): UserCmd | null {
  const kv = parseKv(text)
  const va = kv.get('va')
  if (!va) return null
  const [pitch = 0, yaw = 0, roll = 0] = va.split(',').map(Number)
  const [fwd = 0, side = 0, up = 0] = (kv.get('mv') ?? '0,0,0').split(',').map(Number)
  const [mdx = 0, mdy = 0] = (kv.get('md') ?? '0,0').split(',').map(Number)
  return {
    n: Number(kv.get('n') ?? 0),
    t: Number(kv.get('t') ?? 0),
    pitch,
    yaw,
    roll,
    fwd,
    side,
    up,
    buttons: Number(kv.get('b') ?? 0),
    mdx,
    mdy,
  }
}

export async function fetchFeed(since: number, limit = 600, signal?: AbortSignal): Promise<Feed> {
  const res = await fetch(`/api/feed?since=${since}&limit=${limit}`, { signal })
  if (!res.ok) throw new Error(`feed ${res.status}`)
  return (await res.json()) as Feed
}

/** Polls the per-player debug cards (`GET /api/debug`). */
export async function fetchDebug(signal?: AbortSignal): Promise<DebugFeed> {
  const r = await fetch('/api/debug', { signal })
  if (!r.ok) throw new Error(`GET /api/debug -> ${r.status}`)
  return r.json()
}

export async function fetchBans(signal?: AbortSignal): Promise<Ban[]> {
  const res = await fetch('/api/bans', { signal })
  if (!res.ok) throw new Error(`bans ${res.status}`)
  const body = (await res.json()) as { bans: Ban[] }
  return body.bans
}

export async function postBan(steamid: string, reason: string): Promise<void> {
  const res = await fetch('/api/ban', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ steamid, reason }),
  })
  if (!res.ok) throw new Error(`ban ${res.status}`)
}

export async function postUnban(steamid: string): Promise<void> {
  const res = await fetch('/api/unban', {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({ steamid }),
  })
  if (!res.ok) throw new Error(`unban ${res.status}`)
}

/** 76561198000000000 -> STEAM_1:y:z (display only). */
export function steam2(id: number): string {
  if (!id || id < 76561197960265728) return id ? String(id) : ''
  const y = id & 1
  const z = Math.floor((id - 76561197960265728) / 2)
  return `STEAM_1:${y}:${z}`
}
// ---------------------------------------------------------------- config ----
// The detector exposes its whole punishment table over one endpoint so the
// operator can retune thresholds without a restart: a POST applies to the
// running detector immediately and rewrites configs.toml.

export interface CheckWeight {
  rule: string
  vl: number
}

export interface DetConfig {
  kick_vl: number
  notice: string
  notice_reason: boolean
  ban_on_kick: boolean
  /** Stream per-decision traces into the event feed (diagnostics only). */
  debug: boolean
  path: string
  weights: CheckWeight[]
}

export async function fetchConfig(signal?: AbortSignal): Promise<DetConfig> {
  const res = await fetch('/api/config', { signal })
  if (!res.ok) throw new Error(`config ${res.status}`)
  return (await res.json()) as DetConfig
}

export interface ConfigSaveResult {
  ok: boolean
  error?: string
  kick_vl?: number
  weights?: number
  saved?: string
}

/** Form-encoded because the detector parses it by hand (no serde). */
export async function saveConfig(cfg: DetConfig): Promise<ConfigSaveResult> {
  const form = new URLSearchParams()
  form.set('kick_vl', String(cfg.kick_vl))
  form.set('notice', cfg.notice)
  form.set('notice_reason', cfg.notice_reason ? '1' : '0')
  form.set('ban_on_kick', cfg.ban_on_kick ? '1' : '0')
  form.set('debug', cfg.debug ? '1' : '0')
  for (const w of cfg.weights) form.set(`w.${w.rule}`, String(w.vl))

  const res = await fetch('/api/config', {
    method: 'POST',
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
    body: form.toString(),
  })
  if (!res.ok) throw new Error(`config ${res.status}`)
  return (await res.json()) as ConfigSaveResult
}

// ------------------------------------------------------------- recording ----
// JSONL recording is opt-in from the console (the CLI default stays off). The
// `session.jsonl` next to the exe that older builds wrote unconditionally is
// gone; START writes to a timestamped file unless a path is given.

export interface RecordStatus {
  recording: boolean
  file: string | null
  events: number
}

export async function fetchRecord(signal?: AbortSignal): Promise<RecordStatus> {
  const res = await fetch('/api/record', { signal })
  if (!res.ok) throw new Error(`record ${res.status}`)
  return (await res.json()) as RecordStatus
}

/** `action=start|stop`; `path` may be absolute or relative to the exe. */
export async function postRecord(action: 'start' | 'stop', path?: string): Promise<RecordStatus> {
  const form = new URLSearchParams()
  form.set('action', action)
  if (path) form.set('path', path)
  const res = await fetch('/api/record', {
    method: 'POST',
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
    body: form.toString(),
  })
  if (!res.ok) {
    let detail = ''
    try {
      detail = ((await res.json()) as { error?: string }).error ?? ''
    } catch {
      detail = `HTTP ${res.status}`
    }
    throw new Error(detail || `record ${res.status}`)
  }
  return (await res.json()) as RecordStatus
}

// ------------------------------------------------------------ commands ------
// Reverse channel into the extension (notice/kick/kickmsg/ban/unban/reload/
// ping/raw). The detector pushes the line into the shared-memory ring; the
// extension picks it up on its next poll.

export interface CmdResult {
  ok: boolean
  pending?: number
  error?: string
}

export async function postCmd(text: string, waitMs = 1500): Promise<CmdResult> {
  const form = new URLSearchParams()
  form.set('text', text)
  form.set('wait_ms', String(waitMs))
  const res = await fetch('/api/cmd', {
    method: 'POST',
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
    body: form.toString(),
  })
  return (await res.json().catch(() => ({ ok: false, error: `HTTP ${res.status}` }))) as CmdResult
}

// ------------------------------------------------------------- analysis -----

export interface AnalyzeAlert {
  offset: number
  rule: string
  slot: number
  score: number
  detail: string
}

export interface AnalyzeResult {
  ok: boolean
  name?: string
  events?: number
  damaged?: number
  alerts?: AnalyzeAlert[]
  rules?: Record<string, number>
  error?: string
}

/** Replays an uploaded JSONL recording through the live rule weights. */
export async function postAnalyze(file: File): Promise<AnalyzeResult> {
  const res = await fetch(`/api/analyze?name=${encodeURIComponent(file.name)}`, {
    method: 'POST',
    headers: { 'content-type': 'application/octet-stream' },
    body: file,
  })
  return (await res.json().catch(() => ({ ok: false, error: `HTTP ${res.status}` }))) as AnalyzeResult
}