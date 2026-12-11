import {
  EMPTY_INFO,
  fetchFeed,
  type Alert,
  type FeedEvent,
  type Kick,
  type PlayerMeta,
  type ServerInfo,
  type SlotVl,
} from './api'

const MAX_EVENTS = 1500
const POLL_MS = 400

/**
 * Live feed store.
 *
 * One polling loop for the whole app: it keeps the incremental cursor (`seq`),
 * caps the event buffer and exposes everything through Svelte 5 runes, so every
 * component that reads `live.events` re-renders on its own.
 */
class LiveStore {
  info = $state<ServerInfo>({ ...EMPTY_INFO })
  alerts = $state<Alert[]>([])
  players = $state<PlayerMeta[]>([])
  vl = $state<SlotVl[]>([])
  kicks = $state<Kick[]>([])
  events = $state<FeedEvent[]>([])
  seq = $state(0)
  online = $state(false)
  lastError = $state('')

  private timer: ReturnType<typeof setTimeout> | undefined
  private abort: AbortController | undefined
  private running = false
  private failures = 0

  start(): void {
    if (this.running) return
    this.running = true
    void this.pump()
  }

  stop(): void {
    this.running = false
    if (this.timer !== undefined) clearTimeout(this.timer)
    this.abort?.abort()
  }

  private async pump(): Promise<void> {
    if (!this.running) return
    this.abort = new AbortController()
    try {
      const feed = await fetchFeed(this.seq, 800, this.abort.signal)
      this.online = true
      this.failures = 0
      this.lastError = ''
      this.info = feed.info
      if (feed.seq !== this.seq) this.seq = feed.seq
      if (feed.alerts.length > 0 || this.alerts.length > 0) this.alerts = feed.alerts
      if (feed.players.length > 0 || this.players.length > 0) this.players = feed.players
      this.vl = feed.vl
      this.kicks = feed.kicks
      if (feed.events.length > 0) {
        const merged = this.events.concat(feed.events)
        this.events = merged.length > MAX_EVENTS ? merged.slice(merged.length - MAX_EVENTS) : merged
      }
    } catch (err) {
      this.failures += 1
      this.online = false
      this.lastError = err instanceof Error ? err.message : String(err)
    } finally {
      if (this.running) {
        const delay = this.failures > 0 ? Math.min(5000, POLL_MS * 2 ** Math.min(this.failures, 4)) : POLL_MS
        this.timer = setTimeout(() => void this.pump(), delay)
      }
    }
  }
}

export const live = new LiveStore()
