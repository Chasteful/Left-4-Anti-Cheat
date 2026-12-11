<script lang="ts">
  import type { Alert, PlayerMeta } from './api'

  let {
    alerts,
    players = [],
    kickVl = 0,
  }: { alerts: Alert[]; players?: PlayerMeta[]; kickVl?: number } = $props()

  const byName = $derived(new Map(players.map((p) => [p.slot, p])))

  // Oldest-first so the ChatHUD reads top-down with the newest line at the
  // bottom (Minecraft chat order). The feed arrives newest-first.
  const lines = $derived.by(() => [...alerts].reverse())

  // How many times each detection fired, most active first.
  const counts = $derived.by(() => {
    const m = new Map<string, number>()
    for (const a of alerts) m.set(a.rule, (m.get(a.rule) ?? 0) + 1)
    return [...m.entries()].sort((x, y) => y[1] - x[1])
  })

  const limit = $derived(kickVl > 0 ? kickVl : 60)

  function playerName(slot: number): string {
    return byName.get(slot)?.name ?? `#${slot}`
  }

  // Minecraft-chat-ish tint per detection group.
  function cls(rule: string): string {
    if (rule.startsWith('AIM_')) return 'aim'
    if (rule === 'MOVEMENT' || rule === 'TELEPORT') return 'move'
    if (rule === 'DISCONNECT' || rule === 'CONN_FLOOD' || rule === 'CMD_FLOOD') return 'conn'
    return 'cmd'
  }

  // Stick to the newest line as alerts stream in.
  let chat = $state<HTMLDivElement>()
  $effect(() => {
    void alerts.length
    if (chat) chat.scrollTop = chat.scrollHeight
  })
</script>

<section>
  <div class="head">
    <h3>Alerts</h3>
    {#if counts.length > 0}
      <div class="counts">
        {#each counts as [rule, n] (rule)}
          <span class="chip {cls(rule)}">{rule} ×{n}</span>
        {/each}
      </div>
    {/if}
  </div>

  <div class="chat" bind:this={chat}>
    {#if lines.length === 0}
      <div class="empty">no alerts</div>
    {:else}
      {#each lines as a, i (i)}
        <div class="line {cls(a.rule)}">
          <span class="tag">[L4AC]</span>
          <span class="player">{playerName(a.slot)}</span>
          <span class="arrow">&gt;&gt;</span>
          <span class="check">{a.rule}</span>
          <span class="info">{a.detail}</span>
          <span class="vl">[{a.score}/{limit}]</span>
        </div>
      {/each}
    {/if}
  </div>
</section>

<style>
  section {
    padding: 8px 12px;
    border-right: 1px solid var(--line);
    display: flex;
    flex-direction: column;
    min-height: 0;
  }
  .head {
    display: flex;
    flex-direction: column;
    gap: 4px;
    margin-bottom: 6px;
  }
  h3 {
    margin: 0;
    font-size: 11px;
    letter-spacing: 0.09em;
    text-transform: uppercase;
    color: var(--text-dim);
    font-weight: 600;
  }
  .counts {
    display: flex;
    flex-wrap: wrap;
    gap: 3px;
  }
  .chip {
    font-size: 10px;
    padding: 1px 5px;
    border-radius: 3px;
    border: 1px solid var(--line);
    background: #12171c;
    white-space: nowrap;
  }
  .chip.aim { color: var(--bad); border-color: #4a2529; }
  .chip.move { color: var(--warn); border-color: #4a3f1e; }
  .chip.conn { color: #d3a0e0; border-color: #3c2a44; }
  .chip.cmd { color: var(--accent); border-color: #1f3647; }

  .chat {
    font-family: ui-monospace, 'Cascadia Mono', Consolas, 'Courier New', monospace;
    font-size: 11px;
    line-height: 1.5;
    overflow-y: auto;
    max-height: 320px;
    background: #0b0f13;
    border: 1px solid var(--line);
    border-radius: 3px;
    padding: 4px 6px;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  .empty {
    color: var(--text-dim);
    font-style: italic;
    padding: 8px;
    text-align: center;
  }
  .line {
    border-left: 2px solid var(--line);
    padding-left: 5px;
    word-break: break-word;
  }
  .line.aim { border-left-color: var(--bad); }
  .line.move { border-left-color: var(--warn); }
  .line.conn { border-left-color: #d3a0e0; }
  .line.cmd { border-left-color: var(--accent); }

  .tag { color: var(--accent); font-weight: 700; }
  .player { color: #e0c060; }
  .arrow { color: var(--text-dim); }
  .check { font-weight: 700; }
  .line.aim .check { color: var(--bad); }
  .line.move .check { color: var(--warn); }
  .line.conn .check { color: #d3a0e0; }
  .line.cmd .check { color: var(--accent); }
  .info { color: #aab6c2; }
  .vl { color: #c9d1d9; }
</style>
