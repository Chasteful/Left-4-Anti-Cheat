<script lang="ts">
  import { onMount } from 'svelte'
  import { fetchBans, postBan, postUnban, steam2, type Ban } from './api'

  let bans = $state<Ban[]>([])
  let sid = $state('')
  let reason = $state('Aim Snap')
  let msg = $state('')
  let busy = $state(false)

  async function refresh(): Promise<void> {
    try {
      bans = await fetchBans()
    } catch (err) {
      msg = `load failed: ${err instanceof Error ? err.message : String(err)}`
    }
  }

  async function add(): Promise<void> {
    const id = sid.trim()
    if (!id) return
    busy = true
    msg = ''
    try {
      await postBan(id, reason.trim() || 'manual')
      sid = ''
      await refresh()
      msg = 'banned'
    } catch (err) {
      msg = `ban failed: ${err instanceof Error ? err.message : String(err)}`
    } finally {
      busy = false
    }
  }

  async function drop(id: string): Promise<void> {
    busy = true
    msg = ''
    try {
      await postUnban(id)
      await refresh()
      msg = 'unbanned'
    } catch (err) {
      msg = `unban failed: ${err instanceof Error ? err.message : String(err)}`
    } finally {
      busy = false
    }
  }

  onMount(() => {
    void refresh()
    const id = setInterval(() => void refresh(), 5000)
    return () => clearInterval(id)
  })
</script>

<section>
  <h3>Blacklist <span class="k">{bans.length}</span></h3>
  <form
    onsubmit={(e) => {
      e.preventDefault()
      void add()
    }}
  >
    <input bind:value={sid} placeholder="STEAM_1:0:123 or 7656…" spellcheck="false" />
    <input bind:value={reason} class="reason" placeholder="reason" spellcheck="false" />
    <button disabled={busy}>ban</button>
  </form>
  {#if msg}<p class="k">{msg}</p>{/if}
  {#if bans.length === 0}
    <p class="k">empty</p>
  {:else}
    <ul>
      {#each bans as b (b.steamid64)}
        <li>
          <div class="row">
            <span class="sid num" title={String(b.steamid64)}>{b.steamid || steam2(b.steamid64)}</span>
            <button class="x" onclick={() => void drop(b.steamid)} disabled={busy}>unban</button>
          </div>
          <div class="k">{b.reason}</div>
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
  form {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 70px 44px;
    gap: 4px;
    margin-bottom: 4px;
  }
  input {
    background: #0c1116;
    border: 1px solid var(--line);
    color: var(--text);
    font: inherit;
    font-size: 11px;
    padding: 2px 5px;
    min-width: 0;
  }
  input:focus {
    outline: 1px solid var(--accent);
  }
  button {
    background: #16202a;
    border: 1px solid var(--line);
    color: var(--accent);
    font: inherit;
    font-size: 11px;
    padding: 2px 6px;
    cursor: pointer;
  }
  button:hover:not(:disabled) {
    background: #1d2a36;
  }
  button:disabled {
    opacity: 0.5;
    cursor: default;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  li {
    padding: 3px 0;
    border-bottom: 1px dotted #1e2630;
  }
  li:last-child {
    border-bottom: 0;
  }
  .row {
    display: flex;
    justify-content: space-between;
    gap: 6px;
    align-items: baseline;
  }
  .sid {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .x {
    color: var(--bad);
  }
</style>
