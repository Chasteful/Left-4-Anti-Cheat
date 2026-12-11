<script lang="ts">
  import { onMount } from 'svelte'
  import { EV, EVENT_NAMES, SLOT_NONE, fetchConfig, fetchRecord, saveConfig } from './lib/api'
  import AlertPanel from './lib/AlertPanel.svelte'
  import ConfigPanel from './lib/ConfigPanel.svelte'
  import BanPanel from './lib/BanPanel.svelte'
  import CmdPanel from './lib/CmdPanel.svelte'
  import PlayerPanel from './lib/PlayerPanel.svelte'
  import DebugPanel from './lib/DebugPanel.svelte'
  import EventTable from './lib/EventTable.svelte'
  import SessionPanel from './lib/SessionPanel.svelte'
  import Header from './lib/Header.svelte'
  import Timeline from './lib/Timeline.svelte'
  import YawPlot from './lib/YawPlot.svelte'
  import { live } from './lib/live.svelte'

  let slot = $state<number | 'all'>('all')
  let showDebug = $state(false)
  let showConfig = $state(false)
  let showCmd = $state(false)
  let showSession = $state(false)
  let recording = $state(false)

  /** Flip the detector's debug feed. Persisted in configs.toml, so it survives a
   *  restart; the reader picks it up on its next poll (generation bump). */
  async function setDebug(on: boolean): Promise<void> {
    showDebug = on
    try {
      const cfg = await fetchConfig()
      if (cfg.debug === on) return
      cfg.debug = on
      const res = await saveConfig(cfg)
      if (!res.ok) {
        showDebug = !on
        console.warn('debug toggle rejected:', res.error)
      }
    } catch (e) {
      showDebug = !on
      console.warn('debug toggle failed:', e)
    }
  }

  // ---- replay state -------------------------------------------------------
  // `replay` false = follow the newest events; true = freeze on `cursor`.
  let replay = $state(false)
  let playing = $state(false)
  let cursor = $state(0)
  let speed = $state(1)

  const firstSeq = $derived(live.events[0]?.seq ?? 0)
  const lastSeq = $derived(live.events[live.events.length - 1]?.seq ?? 0)
  /** how many events the table/plot may show in the current mode */
  const until = $derived(replay ? cursor : Number.POSITIVE_INFINITY)

  // live mode: the cursor always tracks the newest event
  $effect(() => {
    if (!replay) cursor = lastSeq
  })

  // the buffer only holds a window: keep the cursor inside it
  $effect(() => {
    if (!replay || lastSeq === 0) return
    if (cursor < firstSeq) cursor = firstSeq
    else if (cursor > lastSeq) cursor = lastSeq
  })

  // playback timer: one event per ~33 ms at 1x (usercmds arrive ~30/s)
  $effect(() => {
    if (!replay || !playing) return
    const step = () => {
      const next = live.events.find((e) => e.seq > cursor)
      if (!next) {
        playing = false
        return
      }
      cursor = next.seq
    }
    const id = setInterval(step, 33 / speed)
    return () => clearInterval(id)
  })

  function seek(seq: number): void {
    replay = true
    cursor = seq
  }

  function step(delta: number): void {
    replay = true
    const i = live.events.findIndex((e) => e.seq === cursor)
    const next = i < 0 ? 0 : Math.max(0, Math.min(live.events.length - 1, i + delta))
    cursor = live.events[next]?.seq ?? cursor
  }

  function toLive(): void {
    replay = false
    playing = false
    cursor = lastSeq
  }

  const slots = $derived.by(() => {
    const set = new Set<number>()
    for (const e of live.events) {
      if (e.type === EV.usercmd && e.slot !== SLOT_NONE) set.add(e.slot)
    }
    return [...set].sort((a, b) => a - b)
  })

  const current = $derived(replay ? ([...live.events].reverse().find((e) => e.seq <= cursor) ?? null) : null)

  // deep link: /?at=<seq> opens straight into replay mode at that event
  onMount(() => {
    // ?config=1 opens the tuning dialog directly (handy for screenshots and for
    // bookmarking the settings page)
    const params = new URLSearchParams(location.search)
    if (params.has('config')) showConfig = true
    if (params.has('cmd')) showCmd = true
    if (params.has('session')) showSession = true

    // The feed does not carry the switch itself; the config endpoint is the
    // source of truth for the current detector state.
    fetchConfig()
      .then((c) => (showDebug = c.debug))
      .catch(() => {})

    // deep link: /?at=<seq> opens straight into replay mode at that event
    const at = params.get('at')
    if (at && Number.isFinite(Number(at))) {
      replay = true
      playing = false
      cursor = Number(at)
    }

    // Recording is a console-controlled opt-in: show a dot in the header so the
    // operator can see at a glance that session data is being written to disk.
    let stop = false
    const tick = () => {
      fetchRecord()
        .then((r) => {
          if (!stop) recording = r.recording
        })
        .catch(() => {})
    }
    tick()
    const timer = setInterval(tick, 5000)

    return () => {
      stop = true
      clearInterval(timer)
    }
  })

  $effect(() => {
    live.start()
    return () => live.stop()
  })
</script>

<Header info={live.info} online={live.online} alerts={live.alerts.length}>
  <label class="k">
    slot
    <select bind:value={slot}>
      <option value="all">all slots</option>
      {#each slots as s (s)}
        <option value={s}>{s}</option>
      {/each}
    </select>
  </label>
  <label class="k" title="show per-player debug cards (positions, angles, shot counts, rule reasoning) instead of the event feed">
    <input type="checkbox" bind:checked={showDebug} onchange={() => setDebug(showDebug)} />
    debug
  </label>
  <button class="cfg" onclick={() => (showCmd = true)} title="向服务器扩展发送命令：踢出 / 封禁 / 解封 / reload / raw">命令</button>
  <button class="cfg" class:rec={recording} onclick={() => (showSession = true)} title="会话录制与分析">
    会话{#if recording}<span class="recdot"></span>{/if}
  </button>
  <button class="cfg" onclick={() => (showConfig = true)}>config</button>
</Header>

{#if showConfig}
  <ConfigPanel onClose={() => (showConfig = false)} />
{/if}

{#if showCmd}
  <CmdPanel players={live.players} onClose={() => (showCmd = false)} />
{/if}

{#if showSession}
  <SessionPanel onClose={() => (showSession = false)} />
{/if}

{#if !live.online}
  <div class="banner">detector unreachable{live.lastError ? `: ${live.lastError}` : ''} — retrying…</div>
{/if}

<Timeline
  first={firstSeq}
  last={lastSeq}
  {cursor}
  {playing}
  {replay}
  {speed}
  onSeek={seek}
  onStep={step}
  onPlay={() => {
    replay = true
    playing = !playing
  }}
  onSpeed={(s) => (speed = s)}
  onLive={toLive}
/>

<main>
  <div class="left">
    <PlayerPanel players={live.players} vl={live.vl} kicks={live.kicks} kickVl={live.info.kick_vl} />
    <BanPanel />
    <AlertPanel alerts={live.alerts} players={live.players} kickVl={live.info.kick_vl} />
  </div>
  <section class="right" class:debug={showDebug}>
    <div class="now num">
      {#if current}
        replay tick {current.tick} · seq {current.seq} · {EVENT_NAMES[current.type] ?? `T${current.type}`}
      {/if}
    </div>
    <div class="plot"><YawPlot events={live.events} {slot} {until} /></div>
    <div class="table">
      {#if showDebug}
        <DebugPanel {slot} />
      {:else}
        <EventTable events={live.events} {slot} players={live.players} {until} />
      {/if}
    </div>
  </section>
</main>

<style>
  .cfg {
    padding: 1px 8px;
    font-size: 11px;
  }
  .cfg.rec {
    border-color: var(--bad);
    color: var(--bad);
  }
  .recdot {
    display: inline-block;
    width: 5px;
    height: 5px;
    margin-left: 5px;
    border-radius: 50%;
    background: var(--bad);
    vertical-align: middle;
    box-shadow: 0 0 5px rgba(255, 143, 143, 0.8);
  }
  main {
    display: grid;
    grid-template-columns: 372px minmax(0, 1fr);
    height: calc(100vh - 37px - 26px);
  }
  .left {
    overflow-y: auto;
    overflow-x: hidden;
    border-right: 1px solid var(--line);
    min-width: 0;
  }
  .right {
    display: grid;
    grid-template-rows: auto 240px minmax(0, 1fr);
    min-width: 0;
  }
  /* Debug cards need vertical room: give them the space the event table had
     and shrink the yaw plot instead of squeezing both into a strip. */
  .right.debug {
    grid-template-rows: auto 140px minmax(0, 1fr);
  }
  .now {
    font-size: 11px;
    color: var(--accent);
    padding: 1px 10px;
    background: #12181f;
    border-bottom: 1px solid var(--line);
  }
  .plot {
    border-bottom: 1px solid var(--line);
    min-height: 0;
  }
  .table {
    min-height: 0;
  }
  .banner {
    background: #2a1618;
    color: var(--bad);
    padding: 3px 14px;
    border-bottom: 1px solid var(--line);
  }
</style>
