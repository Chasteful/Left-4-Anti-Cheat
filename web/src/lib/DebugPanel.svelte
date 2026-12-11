<script lang="ts">
  import { onMount, onDestroy } from 'svelte'
  import { fetchDebug, type DebugFeed, type DebugPlayer } from './api'

  let { slot = 'all' }: { slot?: string | number } = $props()

  let feed = $state<DebugFeed>({ on: false, players: [] })
  let error = $state('')
  let timer: ReturnType<typeof setInterval> | null = null

  async function poll(): Promise<void> {
    try {
      feed = await fetchDebug()
      error = ''
    } catch (e) {
      error = String(e)
    }
  }

  onMount(() => {
    void poll()
    timer = setInterval(() => void poll(), 500)
  })
  onDestroy(() => {
    if (timer !== null) clearInterval(timer)
  })

  const SECTIONS = ['status', 'state', 'combat']

  /** Cards for the selected slot, target slot first. */
  let shown = $derived(
    feed.players
      .filter((p) => slot === 'all' || String(p.slot) === String(slot))
      .sort((a, b) => a.slot - b.slot),
  )

  /** Section names in display order: the fixed three, then the rules. */
  function sections(p: DebugPlayer): string[] {
    const seen: string[] = []
    for (const f of p.fields) if (!seen.includes(f.s)) seen.push(f.s)
    const fixed = SECTIONS.filter((s) => seen.includes(s))
    const rest = seen.filter((s) => !SECTIONS.includes(s))
    return [...fixed, ...rest]
  }

  function fields(p: DebugPlayer, section: string) {
    return p.fields.filter((f) => f.s === section)
  }
</script>

<div class="cards">
  {#if !feed.on}
    <div class="empty">debug 模式未开启 — 勾选顶栏的 debug 开关</div>
  {:else if error}
    <div class="empty">debug 接口不可用: {error}</div>
  {:else if shown.length === 0}
    <div class="empty">暂无玩家数据</div>
  {:else}
    {#each shown as p (p.slot)}
      <article class="card">
        <header>
          <span class="title">{p.title}</span>
          <span class="tick num">tick {p.tick}</span>
        </header>
        {#each sections(p) as s (s)}
          <div class="section">
            <div class="sname">{s}</div>
            {#each fields(p, s) as f (f.k)}
              <div class="row">
                <span class="k">{f.k}</span>
                <span class="v num">{f.v}</span>
              </div>
            {/each}
          </div>
        {/each}
      </article>
    {/each}
  {/if}
</div>

<style>
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(330px, 1fr));
    gap: 8px;
    align-content: start;
    height: 100%;
    overflow: auto;
    padding: 8px;
  }
  .empty {
    grid-column: 1 / -1;
    color: var(--text-dim);
    text-align: center;
    padding: 24px 0;
  }
  .card {
    border: 1px solid var(--line);
    background: var(--bg-raised);
    border-radius: 4px;
    padding: 6px 8px 8px;
    min-width: 0;
  }
  header {
    display: flex;
    justify-content: space-between;
    align-items: baseline;
    border-bottom: 1px solid var(--line);
    padding-bottom: 4px;
    margin-bottom: 4px;
  }
  .title {
    font-weight: 600;
    color: var(--text);
  }
  .tick {
    color: var(--text-dim);
    font-size: 11px;
  }
  .section {
    margin-top: 4px;
  }
  .sname {
    color: var(--accent);
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.06em;
    margin-bottom: 1px;
  }
  .row {
    display: grid;
    grid-template-columns: 104px 1fr;
    gap: 6px;
    font-size: 12px;
    line-height: 1.45;
  }
  .k {
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .v {
    color: var(--text);
    overflow-wrap: anywhere;
  }
</style>
