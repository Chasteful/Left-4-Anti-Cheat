<script lang="ts">
  import { onMount } from 'svelte'
  import { EV, EVENT_NAMES, SLOT_NONE } from './lib/api'
  import AlertPanel from './lib/AlertPanel.svelte'
  import ConfigPanel from './lib/ConfigPanel.svelte'
  import BanPanel from './lib/BanPanel.svelte'
  import PlayerPanel from './lib/PlayerPanel.svelte'
  import EventTable from './lib/EventTable.svelte'
  import Header from './lib/Header.svelte'
  import Timeline from './lib/Timeline.svelte'
  import YawPlot from './lib/YawPlot.svelte'
  import { live } from './lib/live.svelte'

  let slot = $state<number | 'all'>('all')
  let showBatch = $state(false)
  let showEye = $state(false)
  let showConfig = $state(false)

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
    if (new URLSearchParams(location.search).has('config')) showConfig = true

    const at = new URLSearchParams(location.search).get('at')
    if (at && Number.isFinite(Number(at))) {
      replay = true
      playing = false
      cursor = Number(at)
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
  <label class="k">
    <input type="checkbox" bind:checked={showBatch} />
    batch
    <input type="checkbox" bind:checked={showEye} />
    eye
  </label>
  <button class="cfg" onclick={() => (showConfig = true)}>config</button>
</Header>

{#if showConfig}
  <ConfigPanel onClose={() => (showConfig = false)} />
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
    <AlertPanel alerts={live.alerts} />
  </div>
  <section class="right">
    {#if current}
      <div class="now num">
        replay tick {current.tick} · seq {current.seq} · {EVENT_NAMES[current.type] ?? `T${current.type}`}
      </div>
    {/if}
    <div class="plot"><YawPlot events={live.events} {slot} {until} /></div>
    <div class="table">
      <EventTable events={live.events} {slot} players={live.players} {showBatch} {showEye} {until} />
    </div>
  </section>
</main>

<style>
  .cfg {
    padding: 1px 8px;
    font-size: 11px;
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
