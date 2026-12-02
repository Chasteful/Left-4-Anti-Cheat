<script lang="ts">
  import { EVENT_NAMES, SLOT_NONE, type FeedEvent, type PlayerMeta } from './api'

  let {
    events,
    slot,
    players = [],
    limit = 300,
    showBatch = false,
    showEye = false,
    until = Number.POSITIVE_INFINITY,
  }: {
    events: FeedEvent[]
    slot: number | 'all'
    players?: PlayerMeta[]
    limit?: number
    showBatch?: boolean
    showEye?: boolean
    until?: number
  } = $props()

  const byName = $derived(new Map(players.map((p) => [p.slot, p])))

  const rows = $derived.by(() => {
    const inWindow = until === Number.POSITIVE_INFINITY ? events : events.filter((e) => e.seq <= until)
    const bySlot = slot === 'all' ? inWindow : inWindow.filter((e) => e.slot === slot)
    let filtered = showBatch ? bySlot : bySlot.filter((e) => e.type !== 8)
    if (!showEye) filtered = filtered.filter((e) => e.type !== 11)
    return filtered.slice(Math.max(0, filtered.length - limit)).reverse()
  })

  function cls(type: number): string {
    switch (type) {
      case 9:
        return 'usercmd'
      case 8:
        return 'batch'
      case 2:
        return 'cmd'
      case 5:
      case 6:
        return 'conn'
      case 3:
      case 4:
        return 'life'
      default:
        return ''
    }
  }
</script>

<div class="wrap">
  <table>
    <thead>
      <tr>
        <th>type</th>
        <th>player</th>
        <th>tick</th>
        <th>payload</th>
      </tr>
    </thead>
    <tbody>
      {#if rows.length === 0}
        <tr>
          <td class="empty" colspan="4">no events in this window</td>
        </tr>
      {/if}
      {#each rows as e (e.seq)}
        <tr>
          <td class="type {cls(e.type)}">{EVENT_NAMES[e.type] ?? `T${e.type}`}</td>
          <td class="player" title={byName.get(e.slot)?.steamid ? String(byName.get(e.slot)!.steamid) : undefined}>
            {#if e.slot === SLOT_NONE}
              -
            {:else if byName.get(e.slot)?.name}
              {byName.get(e.slot)!.name}
            {:else}
              #{e.slot}
            {/if}
          </td>
          <td class="num">{e.tick}</td>
          <td class="payload">{e.text}</td>
        </tr>
      {/each}
    </tbody>
  </table>
</div>

<style>
  .wrap {
    overflow: auto;
    height: 100%;
  }
  .empty {
    color: var(--text-dim);
    text-align: center;
    padding: 14px;
    font-style: italic;
  }
  table {
    border-collapse: collapse;
    width: 100%;
  }
  th,
  td {
    text-align: left;
    padding: 1px 8px;
    white-space: nowrap;
  }
  th {
    position: sticky;
    top: 0;
    background: var(--bg-raised);
    color: var(--text-dim);
    font-weight: 600;
    border-bottom: 1px solid var(--line);
    z-index: 1;
  }
  tbody tr:nth-child(even) {
    background: #12171c;
  }
  .type {
    color: var(--text-dim);
  }
  .type.usercmd {
    color: var(--ok);
  }
  .type.batch {
    color: #6f8f6f;
  }
  .type.cmd {
    color: var(--warn);
  }
  .type.conn {
    color: #d3a0e0;
  }
  .type.life {
    color: var(--accent);
  }
  .payload {
    color: #aab6c2;
  }
  .player {
    color: var(--accent);
    max-width: 220px;
    overflow: hidden;
    text-overflow: ellipsis;
  }
</style>
