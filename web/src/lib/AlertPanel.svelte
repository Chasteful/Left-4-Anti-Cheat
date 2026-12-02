<script lang="ts">
  import type { Alert } from './api'

  let { alerts }: { alerts: Alert[] } = $props()

  const RULES: Array<{ rule: string; text: string }> = [
    { rule: 'AIM_SNAP', text: 'view jump >= 30 deg with no mouse movement' },
    { rule: 'CMD_SEQ', text: 'cmdnum / tick_count regression in the command stream' },
    { rule: 'MOVE_SPOOF', text: 'move speed beyond the 450 engine clamp' },
    { rule: 'CMD_RATE', text: 'usercmd rate above ~1.35x the tick rate' },
    { rule: 'CMD_BURST', text: 'oversized usercmd packets (>= 6 commands)' },
    { rule: 'CMD_FLOOD', text: 'client command flood' },
    { rule: 'CONN_FLOOD', text: 'connection flood from one address' },
    { rule: 'FIRE_RATE', text: 'more than 16 fire presses in one second' },
    { rule: 'TELEPORT', text: '700+ unit position jump between 5 Hz samples' },
    { rule: 'AIMLOCK', text: 'view snaps onto an enemy with no mouse input' },
  ]
</script>

<section>
  <h3>Alerts</h3>
  {#if alerts.length === 0}
    <p class="k">none</p>
  {:else}
    <ul>
      {#each alerts.slice(0, 40) as a (a.ts + a.rule + a.slot)}
        <li>
          <div class="head">
            <span class="rule">{a.rule}</span>
            <span class="k num">slot {a.slot} · score {a.score} · ts {a.ts}</span>
          </div>
          <div class="detail">{a.detail}</div>
        </li>
      {/each}
    </ul>
  {/if}

  <h3>Rules</h3>
  <dl>
    {#each RULES as r (r.rule)}
      <dt>{r.rule}</dt>
      <dd class="k">{r.text}</dd>
    {/each}
  </dl>
</section>

<style>
  section {
    padding: 8px 12px;
    overflow: auto;
    border-right: 1px solid var(--line);
  }
  h3 {
    margin: 10px 0 6px;
    font-size: 11px;
    letter-spacing: 0.09em;
    text-transform: uppercase;
    color: var(--text-dim);
    font-weight: 600;
  }
  h3:first-child {
    margin-top: 0;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  li {
    border-left: 3px solid var(--bad);
    background: #1d1416;
    padding: 5px 8px;
    margin-bottom: 6px;
  }
  .head {
    display: flex;
    gap: 10px;
    align-items: baseline;
  }
  .rule {
    color: var(--bad);
    font-weight: 700;
  }
  .detail {
    color: #c9b6b6;
    word-break: break-word;
  }
  dl {
    margin: 0;
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 2px 10px;
  }
  dt {
    color: var(--warn);
  }
  dd {
    margin: 0;
  }
</style>
