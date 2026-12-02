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
}

export const SLOT_NONE = 0xffff_ffff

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
  for (const w of cfg.weights) form.set(`w.${w.rule}`, String(w.vl))

  const res = await fetch('/api/config', {
    method: 'POST',
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
    body: form.toString(),
  })
  if (!res.ok) throw new Error(`config ${res.status}`)
  return (await res.json()) as ConfigSaveResult
}