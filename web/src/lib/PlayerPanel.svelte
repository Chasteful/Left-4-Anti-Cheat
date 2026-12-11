<script lang="ts">
  import { FALLBACK_KICK_VL, steam2, type Kick, type PlayerMeta, type SlotVl } from './api'

  let {
    players,
    vl,
    kicks,
    kickVl = 0,
  }: { players: PlayerMeta[]; vl: SlotVl[]; kicks: Kick[]; kickVl?: number } = $props()

  // Live punishment threshold from the detector (`[punish] kick_vl`); the
  // fallback only covers the gap before the first feed poll.
  const LIMIT = $derived(kickVl > 0 ? kickVl : FALLBACK_KICK_VL)

  const ROWS = $derived.by(() => {
    const score = new Map(vl.map((v) => [v.slot, v.vl]))
    const lastKick = new Map<number, Kick>()
    for (const k of kicks) lastKick.set(k.slot, k)
    return players
      .map((p) => ({
        slot: p.slot,
        name: p.name || `#${p.slot}`,
        id: p.steamid ? steam2(p.steamid) : 'banned? no steamid',
        sid: p.steamid,
        vl: score.get(p.slot) ?? 0,
        kicked: lastKick.get(p.slot),
      }))
      .sort((a, b) => a.slot - b.slot)
  })
</script>

<section>
  <h3>
    Players
    <span class="k">vl {LIMIT} = kick</span>
  </h3>
  {#if ROWS.length === 0}
    <p class="k">no players connected</p>
  {:else}
    <ul>
      {#each ROWS as r (r.slot)}
        <li class:hot={r.vl >= LIMIT}>
          <div class="row">
            <span class="slot num">#{r.slot}</span>
            <span class="name" title={r.id}>{r.name}</span>
            <span class="vl num">{r.vl}</span>
          </div>
          <div class="bar"><i style="width:{Math.min(100, (r.vl / LIMIT) * 100)}%"></i></div>
          {#if r.kicked}
            <div class="kicked">
              kicked by {r.kicked.check} at {r.kicked.vl} VL
            </div>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}

  {#if kicks.length > 0}
    <h3 class="sub">Kicks</h3>
    <ul>
      {#each kicks.slice(0, 6) as k (k.ts + k.slot)}
        <li class="kick">
          <div class="row">
            <span class="name">{k.name || `#${k.slot}`}</span>
            <span class="vl num">{k.vl} VL</span>
          </div>
          <div class="k">{k.check} - {k.reason}</div>
          {#if k.breakdown && Object.keys(k.breakdown).length > 0}
            <div class="bd">
              {#each Object.entries(k.breakdown) as [rule, v] (rule)}
                <span class="bdchip">{rule} {v}</span>
              {/each}
            </div>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}
</section>

<style>
  section {
    padding: 8px 12px;
    border-right: 1px solid var(--line);
    border-bottom: 1px solid var(--line);
  }
  h3 {
    margin: 0 0 6px;
    font-size: 11px;
    letter-spacing: 0.09em;
    text-transform: uppercase;
    color: var(--text-dim);
    font-weight: 600;
    display: flex;
    justify-content: space-between;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  li {
    padding: 4px 0;
    border-bottom: 1px dotted #1e2630;
  }
  li:last-child {
    border-bottom: 0;
  }
  .row {
    display: grid;
    grid-template-columns: 34px minmax(0, 1fr) 34px;
    gap: 8px;
    align-items: baseline;
  }
  .slot {
    color: var(--text-dim);
  }
  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .vl {
    text-align: right;
    color: var(--warn);
  }
  .hot .vl {
    color: var(--bad);
    font-weight: 700;
  }
  .bar {
    height: 3px;
    background: #1a2129;
    margin-top: 3px;
  }
  .bar i {
    display: block;
    height: 100%;
    background: var(--warn);
  }
  .hot .bar i {
    background: var(--bad);
  }
  h3.sub {
    margin-top: 10px;
  }
  .kick .row {
    grid-template-columns: minmax(0, 1fr) 46px;
  }
  .kick .name {
    color: var(--bad);
  }
  .kicked {
    color: var(--bad);
    font-size: 11px;
    margin-top: 2px;
  }
  .bd {
    display: flex;
    flex-wrap: wrap;
    gap: 3px;
    margin-top: 3px;
  }
  .bdchip {
    font-size: 10px;
    padding: 0 4px;
    border-radius: 3px;
    border: 1px solid #4a2529;
    background: #1d1416;
    color: var(--bad);
    white-space: nowrap;
  }
</style>
