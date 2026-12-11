<script lang="ts">
  import { postCmd, steam2, type PlayerMeta } from './api'

  let { players = [], onClose }: { players?: PlayerMeta[]; onClose: () => void } = $props()

  type Verb = 'notice' | 'kick' | 'kickmsg' | 'ban' | 'unban' | 'reload' | 'ping' | 'raw'

  const VERBS: { id: Verb; label: string; hint: string }[] = [
    { id: 'kick', label: 'kick · 踢出', hint: 'kick <slot> <原因>' },
    { id: 'kickmsg', label: 'kickmsg · 踢出并提示', hint: 'kickmsg <slot> <客户端可见的文字>' },
    { id: 'ban', label: 'ban · 封禁', hint: 'ban <steamid> <原因>' },
    { id: 'unban', label: 'unban · 解封', hint: 'unban <steamid>' },
    { id: 'notice', label: 'notice · 默认踢出提示', hint: 'notice <文字>' },
    { id: 'reload', label: 'reload · 重读黑名单', hint: 'reload' },
    { id: 'ping', label: 'ping · 连通性探测', hint: 'ping' },
    { id: 'raw', label: 'raw · 任意服务器命令', hint: 'raw <命令…>' },
  ]

  let verb = $state<Verb>('ping')
  let slot = $state(0)
  let steamid = $state('')
  let text = $state('')
  let sending = $state(false)
  let history = $state<{ at: string; text: string; ok: boolean; detail: string }[]>([])

  const hint = $derived(VERBS.find((v) => v.id === verb)?.hint ?? '')
  const needsSlot = $derived(verb === 'kick' || verb === 'kickmsg')
  const needsText = $derived(verb === 'notice' || verb === 'kickmsg' || verb === 'kick' || verb === 'ban' || verb === 'raw')

  const command = $derived.by(() => {
    const sid = steamid.trim()
    switch (verb) {
      case 'notice':
        return `notice ${text.trim()}`
      case 'kick':
        return `kick ${slot}${text.trim() ? ` ${text.trim()}` : ''}`
      case 'kickmsg':
        return `kickmsg ${slot} ${text.trim()}`
      case 'ban':
        return `ban ${sid}${text.trim() ? ` ${text.trim()}` : ''}`
      case 'unban':
        return `unban ${sid}`
      case 'reload':
        return 'reload'
      case 'ping':
        return 'ping'
      case 'raw':
        return `raw ${text.trim()}`
    }
  })

  const valid = $derived.by(() => {
    if (verb === 'raw') return text.trim().length > 0
    if (needsSlot && !(slot >= 0 && slot <= 63)) return false
    if ((verb === 'ban' || verb === 'unban') && !steamid.trim()) return false
    if ((verb === 'notice' || verb === 'kickmsg') && !text.trim()) return false
    return command.trim().length > 0
  })

  async function send(): Promise<void> {
    if (!valid || sending) return
    const line = command.trim()
    sending = true
    const at = new Date().toLocaleTimeString('zh-CN', { hour12: false })
    try {
      const res = await postCmd(line)
      const detail = !res.ok
        ? res.error ?? '发送失败'
        : res.pending === 0
          ? '扩展已取走命令'
          : `扩展未取走（队列剩余 ${res.pending} 字节，扩展可能未加载）`
      history = [{ at, text: line, ok: res.ok, detail }, ...history].slice(0, 30)
    } catch (e) {
      history = [{ at, text: line, ok: false, detail: (e as Error).message }, ...history].slice(0, 30)
    } finally {
      sending = false
    }
  }

  function pick(id: number): void {
    steamid = String(id)
  }

  function clear(): void {
    history = []
  }
</script>

<div class="scrim">
  <button class="backdrop" aria-label="close" onclick={onClose}></button>
  <div class="panel" role="dialog" aria-modal="true" aria-label="console commands" tabindex="-1">
    <header>
      <b>命令通道</b>
      <span class="dim small">共享内存队列 → l4ac_mm 扩展，无需 RCON</span>
      <button class="x" onclick={onClose}>关闭</button>
    </header>

    <div class="body">
      <label class="field">
        <span class="k">命令</span>
        <select bind:value={verb}>
          {#each VERBS as v (v.id)}
            <option value={v.id}>{v.label}</option>
          {/each}
        </select>
      </label>

      {#if needsSlot}
        <label class="field">
          <span class="k">玩家槽位 (0–63)</span>
          <input class="num" type="number" min="0" max="63" bind:value={slot} />
        </label>
      {/if}

      {#if verb === 'ban' || verb === 'unban'}
        <label class="field">
          <span class="k">SteamID（64 位或 STEAM_1:y:z）</span>
          <input type="text" placeholder="76561198000000000" bind:value={steamid} />
        </label>
        {#if players.length > 0}
          <div class="picks">
            {#each players as p (p.slot)}
              <button class="pick" onclick={() => pick(p.steamid)} title={`${p.name} ${steam2(p.steamid)}`}>
                #{p.slot} {p.name || '(未命名)'}
              </button>
            {/each}
          </div>
        {/if}
      {/if}

      {#if needsText}
        <label class="field">
          <span class="k">{verb === 'notice' ? '提示文字' : verb === 'raw' ? '服务器命令' : '原因 / 提示'}</span>
          <textarea rows={verb === 'raw' ? 4 : 2} bind:value={text} placeholder={hint}></textarea>
        </label>
      {/if}

      <div class="preview">
        <span class="k">命令行</span>
        <code>{command || '—'}</code>
      </div>
    </div>

    <section class="log">
      <div class="loghead">
        <span class="k">发送记录</span>
        {#if history.length > 0}
          <button class="mini" onclick={clear}>清空</button>
        {/if}
      </div>
      {#if history.length === 0}
        <p class="dim small">尚未发送命令</p>
      {:else}
        <ul>
          {#each history as h, i (i)}
            <li class:bad={!h.ok}>
              <span class="at num">{h.at}</span>
              <code>{h.text}</code>
              <span class="detail">{h.detail}</span>
            </li>
          {/each}
        </ul>
      {/if}
    </section>

    <footer>
      <span class="dim small">踢出/封禁由扩展执行；服务器控制台可看到 command 日志</span>
      <button class="send" onclick={send} disabled={!valid || sending}>
        {sending ? '发送中…' : '发送命令'}
      </button>
    </footer>
  </div>
</div>

<style>
  .scrim {
    position: fixed;
    inset: 0;
    background: rgba(6, 8, 11, 0.72);
    display: flex;
    align-items: center;
    justify-content: center;
    z-index: 60;
  }
  .backdrop {
    position: absolute;
    inset: 0;
    background: transparent;
    border: 0;
    padding: 0;
    cursor: default;
  }
  .panel {
    position: relative;
    width: min(640px, 94vw);
    max-height: 88vh;
    display: flex;
    flex-direction: column;
    background: var(--bg-raised, #161b21);
    border: 1px solid var(--line, #242c35);
    box-shadow: 0 18px 48px rgba(0, 0, 0, 0.5);
    border-radius: 6px;
  }
  header {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 10px 14px;
    border-bottom: 1px solid var(--line, #242c35);
  }
  header b {
    color: var(--accent, #8fd0ff);
    letter-spacing: 0.08em;
    font-size: 12px;
  }
  .x {
    margin-left: auto;
  }
  .body {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 14px;
    overflow-y: auto;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .field input[type='text'] {
    width: 100%;
  }
  textarea {
    width: 100%;
    resize: vertical;
    font: inherit;
    background: var(--bg-sunken, #0b0e11);
    color: var(--text, #d7dde3);
    border: 1px solid var(--line, #242c35);
    border-radius: 4px;
    padding: 5px 7px;
  }
  .picks {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
  }
  .pick {
    font-size: 11px;
    padding: 1px 6px;
  }
  .preview {
    display: flex;
    flex-direction: column;
    gap: 3px;
    border: 1px solid var(--line-soft, #1b222a);
    background: var(--bg-sunken, #0b0e11);
    border-radius: 4px;
    padding: 6px 8px;
  }
  .preview code {
    color: var(--accent, #8fd0ff);
    font-size: 12px;
    word-break: break-all;
  }
  .log {
    border-top: 1px solid var(--line, #242c35);
    padding: 8px 14px;
    overflow-y: auto;
    min-height: 60px;
  }
  .loghead {
    display: flex;
    align-items: center;
    gap: 8px;
    margin-bottom: 4px;
  }
  .mini {
    font-size: 11px;
    padding: 0 6px;
  }
  .log ul {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .log li {
    display: grid;
    grid-template-columns: 68px minmax(0, 1fr);
    gap: 2px 8px;
    font-size: 11px;
    color: var(--ok, #9be59b);
  }
  .log li.bad {
    color: var(--bad, #ff8f8f);
  }
  .log code {
    font-size: 11px;
    color: inherit;
    word-break: break-all;
  }
  .detail,
  .at {
    color: var(--text-dim, #7f8c99);
  }
  .detail {
    grid-column: 2;
  }
  .k {
    color: var(--text-dim, #7f8c99);
    font-size: 11px;
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  .dim {
    color: var(--text-dim, #7f8c99);
  }
  .small {
    font-size: 11px;
  }
  footer {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 14px;
    border-top: 1px solid var(--line, #242c35);
  }
  .send {
    margin-left: auto;
    border-color: var(--accent, #8fd0ff);
    color: var(--accent, #8fd0ff);
    padding: 3px 12px;
  }
  .send:disabled {
    opacity: 0.45;
    border-color: var(--line, #242c35);
    color: var(--text-dim, #7f8c99);
  }
</style>
