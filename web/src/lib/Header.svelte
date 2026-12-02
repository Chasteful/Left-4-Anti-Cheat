<script lang="ts">
  import type { Snippet } from 'svelte'
  import type { ServerInfo } from './api'

  let {
    info,
    online,
    alerts,
    children,
  }: { info: ServerInfo; online: boolean; alerts: number; children?: Snippet } = $props()

  const interval = $derived(info.interval > 0 ? info.interval.toFixed(4) : '-')
</script>

<header>
  <span class="dot" class:on={online}></span>
  <span><span class="k">map</span> <b>{info.map || '-'}</b></span>
  <span><span class="k">players</span> <b class="num">{info.players}/{info.max_clients}</b></span>
  <span><span class="k">tick</span> <b class="num">{info.tick}</b></span>
  <span><span class="k">interval</span> <b class="num">{interval}</b></span>
  <span><span class="k">alerts</span> <b class:hot={alerts > 0}>{alerts}</b></span>
  <span class="meta num">
    {info.written} written · {info.dropped} dropped · pid {info.producer_pid}
  </span>
  <span class="right">{@render children?.()}</span>
</header>

<style>
  header {
    display: flex;
    align-items: baseline;
    gap: 18px;
    flex-wrap: wrap;
    padding: 8px 14px;
    background: var(--bg-raised);
    border-bottom: 1px solid var(--line);
  }
  header > span {
    white-space: nowrap;
  }
  b {
    color: var(--accent);
    font-weight: 600;
  }
  b.hot {
    color: var(--bad);
  }
  .meta {
    color: var(--text-dim);
    font-size: 11px;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--bad);
    align-self: center;
  }
  .dot.on {
    background: var(--ok);
  }
  .right {
    margin-left: auto;
    white-space: nowrap;
  }
</style>
