<script lang="ts">
  import { onDestroy } from 'svelte'
  import { EV, EVENT_NAMES, SLOT_NONE, type FeedEvent, type PlayerMeta } from './api'

  let {
    events,
    slot,
    players = [],
    limit = 300,
    until = Number.POSITIVE_INFINITY,
  }: {
    events: FeedEvent[]
    slot: string | number
    players?: PlayerMeta[]
    limit?: number
    until?: number
  } = $props()

  const FILTERS = [
    { value: 'all', label: '全部' },
    { value: 'usercmd', label: '用户指令' },
    { value: 'player', label: '玩家' },
    { value: 'conn', label: '连接' },
    { value: 'other', label: '其他' },
  ] as const

  const TYPE_LABEL: Record<number, string> = {
    [EV.heartbeat]: '心跳',
    [EV.clientCommand]: '控制台命令',
    [EV.levelInit]: '关卡初始化',
    [EV.serverActivate]: '服务器激活',
    [EV.playerConnect]: '玩家连接',
    [EV.playerDisconnect]: '玩家断开',
    [EV.log]: '日志',
    [EV.usercmdBatch]: '指令批次',
    [EV.usercmd]: '用户指令',
    [EV.playerInfo]: '玩家信息',
    [EV.playerEye]: '视角',
    [EV.playerHit]: '命中',
  }

  // ------------------------------------------------------------- ui state ----
  let query = $state('')
  let typeFilter = $state('all')
  let paused = $state(false)
  /** 暂停时冻结的事件数组；继续时丢弃。 */
  let frozen = $state<FeedEvent[] | null>(null)
  /** 暂停瞬间的 seq 截断值，避免回放继续推进时冻结窗口仍在变化。 */
  let frozenUntil = $state(Number.POSITIVE_INFINITY)
  /** 清空：隐藏 seq <= clearedSeq 的事件（不影响 App 的缓冲）。 */
  let clearedSeq = $state(0)
  let atTop = $state(true)
  let bodyEl = $state<HTMLDivElement | null>(null)
  let copyState = $state<'idle' | 'ok' | 'fail'>('idle')
  let exportState = $state<'idle' | 'ok'>('idle')
  let copyTimer: ReturnType<typeof setTimeout> | undefined
  let exportTimer: ReturnType<typeof setTimeout> | undefined

  const byName = $derived(new Map(players.map((p) => [p.slot, p])))

  // --------------------------------------------------------------- derive ----
  const view = $derived.by(() => {
    const src = paused ? (frozen ?? []) : events
    const allSlots = String(slot) === 'all'
    const slotKey = String(slot)
    const q = query.trim().toLowerCase()
    const cutoff = paused ? frozenUntil : until
    const hasCutoff = Number.isFinite(cutoff)
    const hidden = clearedSeq

    const filtered: FeedEvent[] = []
    let base = 0
    let maxSeq = 0

    for (const e of src) {
      // 窗口 / 槽位 / 清空水位：这些决定“共 N 条”的底数
      if (hasCutoff && e.seq > cutoff) continue
      if (!allSlots && String(e.slot) !== slotKey) continue
      if (e.seq <= hidden) continue
      base += 1
      if (e.seq > maxSeq) maxSeq = e.seq

      // 类型 / 搜索：这些决定“显示 M 条”
      if (typeFilter !== 'all' && categoryOf(e.type) !== typeFilter) continue
      if (q && !matches(e, q)) continue
      filtered.push(e)
    }

    const total = filtered.length
    const cap = Number.isFinite(limit) && limit > 0 ? Math.floor(limit) : 300
    // 升序里取末尾 cap 条再反转，得到“最新在顶部”的一页
    const rows = total > cap ? filtered.slice(total - cap).reverse() : filtered.slice().reverse()

    return { rows, total, base, maxSeq, filtered }
  })

  const filterLabel = $derived(FILTERS.find((f) => f.value === typeFilter)?.label ?? '全部')

  // -------------------------------------------------------------- helpers ----
  function typeName(type: number): string {
    return EVENT_NAMES[type] ?? `T${type}`
  }

  /** 筛选下拉的五个大类。 */
  function categoryOf(type: number): string {
    switch (type) {
      case EV.usercmd:
        return 'usercmd'
      case EV.playerConnect:
      case EV.playerDisconnect:
        return 'conn'
      case EV.playerInfo:
      case EV.playerEye:
      case EV.playerHit:
        return 'player'
      default:
        return 'other'
    }
  }

  /** 类型圆点 / 文字的颜色分组。 */
  function kindOf(type: number): string {
    switch (type) {
      case EV.usercmd:
        return 'usercmd'
      case EV.clientCommand:
        return 'cmd'
      case EV.playerConnect:
      case EV.playerDisconnect:
        return 'conn'
      case EV.levelInit:
      case EV.serverActivate:
        return 'life'
      case EV.usercmdBatch:
        return 'batch'
      case EV.playerEye:
        return 'eye'
      case EV.playerInfo:
      case EV.playerHit:
        return 'player'
      default:
        return 'other'
    }
  }

  /**
   * ts 是生产者侧的 GetTickCount64（毫秒，系统已运行多久），不是 epoch。
   * 用第一条事件的到达时刻反推开机墙钟，把「时间」列显示成操作员对得上的
   * HH:MM:SS；拿不到样本时退回运行时长格式。
   */
  let bootOffset = $state(0)

  $effect(() => {
    if (bootOffset !== 0) return
    const last = events[events.length - 1]
    if (!last || !Number.isFinite(last.ts) || last.ts <= 0) return
    bootOffset = Date.now() - last.ts
  })

  function clockOf(ts: number): string {
    if (!Number.isFinite(ts) || ts <= 0) return '--:--:--'
    const p = (n: number) => String(n).padStart(2, '0')
    if (bootOffset > 0) {
      const d = new Date(ts + bootOffset)
      return `${p(d.getHours())}:${p(d.getMinutes())}:${p(d.getSeconds())}`
    }
    const total = Math.floor(ts / 1000)
    return `${p(Math.floor(total / 3600))}:${p(Math.floor((total % 3600) / 60))}:${p(total % 60)}`
  }

  function playerLabel(e: FeedEvent): string {
    if (e.slot === SLOT_NONE) return '—'
    return byName.get(e.slot)?.name ?? `#${e.slot}`
  }

  function playerTitle(e: FeedEvent): string {
    if (e.slot === SLOT_NONE) return '无槽位'
    const p = byName.get(e.slot)
    return p ? `#${e.slot} · ${p.name} · ${p.steamid}` : `#${e.slot}（玩家信息未就绪）`
  }

  function matches(e: FeedEvent, q: string): boolean {
    if (e.text.toLowerCase().includes(q)) return true
    if (typeName(e.type).toLowerCase().includes(q)) return true
    const zh = TYPE_LABEL[e.type]
    if (zh && zh.includes(q)) return true
    const cat = FILTERS.find((f) => f.value === categoryOf(e.type))
    if (cat && cat.label.includes(q)) return true
    if (String(e.slot).includes(q) || `#${e.slot}`.includes(q)) return true
    const p = byName.get(e.slot)
    if (p?.name && p.name.toLowerCase().includes(q)) return true
    if (p && String(p.steamid).includes(q)) return true
    return false
  }

  // ------------------------------------------------------------ behaviour ----
  function toTop(): void {
    atTop = true
    if (bodyEl) bodyEl.scrollTop = 0
  }

  function onScroll(): void {
    const el = bodyEl
    if (!el) return
    atTop = el.scrollTop <= 6
  }

  // 新事件到达时如果用户仍在顶部，就保持钉在最新一行。
  $effect(() => {
    const el = bodyEl
    void view.rows
    if (el && !paused && atTop) el.scrollTop = 0
  })

  function togglePause(): void {
    if (paused) {
      paused = false
      frozen = null
      frozenUntil = Number.POSITIVE_INFINITY
      toTop()
    } else {
      frozen = events.slice()
      frozenUntil = until
      paused = true
    }
  }

  function clearAll(): void {
    if (view.maxSeq > clearedSeq) clearedSeq = view.maxSeq
    toTop()
  }

  function jsonl(): string {
    const lines: string[] = []
    for (const e of view.filtered) {
      const p = byName.get(e.slot)
      lines.push(
        JSON.stringify({
          seq: e.seq,
          type: e.type,
          type_name: typeName(e.type),
          slot: e.slot,
          player: p?.name ?? '',
          tick: e.tick,
          ts: e.ts,
          text: e.text,
        }),
      )
    }
    return lines.length > 0 ? `${lines.join('\n')}\n` : ''
  }

  function withTimeout(p: Promise<boolean>, ms: number): Promise<boolean> {
    return Promise.race([
      p.catch(() => false),
      new Promise<boolean>((resolve) => setTimeout(() => resolve(false), ms)),
    ])
  }

  async function writeClipboard(text: string): Promise<boolean> {
    // WebView2 可能暴露 navigator.clipboard 却拒绝权限，而异步权限失败后
    // 浏览器手势已经过期，execCommand 也救不回来。所以先走同步的
    // textarea + execCommand（保留用户手势），失败再试异步 API。
    try {
      const ta = document.createElement('textarea')
      ta.value = text
      ta.setAttribute('readonly', '')
      ta.style.position = 'fixed'
      ta.style.top = '-1000px'
      ta.style.left = '-1000px'
      ta.style.opacity = '0'
      document.body.appendChild(ta)
      try {
        ta.focus()
        ta.select()
        if (document.execCommand('copy')) return true
      } finally {
        ta.remove()
      }
    } catch {
      // fall through
    }
    try {
      if (navigator.clipboard?.writeText) {
        return await withTimeout(
          navigator.clipboard.writeText(text).then(() => true),
          800,
        )
      }
    } catch {
      // fall through
    }
    return false
  }

  async function copyAll(): Promise<void> {
    const text = jsonl()
    if (!text) return
    const ok = await writeClipboard(text)
    copyState = ok ? 'ok' : 'fail'
    if (copyTimer !== undefined) clearTimeout(copyTimer)
    copyTimer = setTimeout(() => (copyState = 'idle'), 1600)
  }

  function exportName(): string {
    const d = new Date()
    const p = (n: number) => String(n).padStart(2, '0')
    return `l4ac-log-${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}-${p(d.getHours())}${p(d.getMinutes())}${p(d.getSeconds())}.jsonl`
  }

  function exportAll(): void {
    const text = jsonl()
    if (!text) return
    const blob = new Blob([text], { type: 'application/x-ndjson;charset=utf-8' })
    const url = URL.createObjectURL(blob)
    const a = document.createElement('a')
    a.href = url
    a.download = exportName()
    document.body.appendChild(a)
    a.click()
    a.remove()
    setTimeout(() => URL.revokeObjectURL(url), 2000)
    exportState = 'ok'
    if (exportTimer !== undefined) clearTimeout(exportTimer)
    exportTimer = setTimeout(() => (exportState = 'idle'), 1600)
  }

  onDestroy(() => {
    if (copyTimer !== undefined) clearTimeout(copyTimer)
    if (exportTimer !== undefined) clearTimeout(exportTimer)
  })
</script>

<div class="wrap">
  <section class="log" aria-label="运行日志">
    <header class="head">
      <h2 class="title">运行日志</h2>
      <div class="tools">
        <input
          class="search"
          type="text"
          bind:value={query}
          oninput={toTop}
          onkeydown={(e) => {
            if (e.key === 'Escape') {
              query = ''
              e.currentTarget.blur()
            }
          }}
          placeholder="搜索类型 / 玩家 / 内容"
          aria-label="搜索事件"
          spellcheck="false"
          title="按类型名、玩家名、槽位或载荷文本过滤（不区分大小写）"
        />
        <select
          bind:value={typeFilter}
          onchange={toTop}
          aria-label="按事件类型筛选"
          title="按事件类型筛选"
        >
          {#each FILTERS as f (f.value)}
            <option value={f.value}>{f.label}</option>
          {/each}
        </select>
        <button
          class="ghost"
          class:active={paused}
          onclick={togglePause}
          aria-pressed={paused}
          title={paused ? '继续实时更新（当前已暂停）' : '暂停实时更新，冻结当前快照'}
        >
          {paused ? '继续' : '暂停'}
        </button>
        <button
          class="ghost fb"
          class:bad={copyState === 'fail'}
          onclick={copyAll}
          disabled={view.total === 0}
          title="复制当前筛选的事件（JSONL，新事件在最后）"
        >
          {copyState === 'ok' ? '已复制' : copyState === 'fail' ? '复制失败' : '复制'}
        </button>
        <button
          class="ghost fb"
          onclick={exportAll}
          disabled={view.total === 0}
          title="导出当前筛选的事件为 .jsonl 文件"
        >
          {exportState === 'ok' ? '已导出' : '导出'}
        </button>
        <button
          class="ghost"
          onclick={clearAll}
          disabled={view.base === 0}
          title="隐藏当前所有事件，只保留之后的新事件"
        >
          清空
        </button>
        <span class="sr-only" aria-live="polite">
          {copyState === 'ok'
            ? '已复制到剪贴板'
            : copyState === 'fail'
              ? '复制失败'
              : exportState === 'ok'
                ? '已导出 JSONL'
                : ''}
        </span>
      </div>
    </header>

    <!-- 可滚动日志区域：显式可聚焦，键盘用户可用方向键 / PageUp / PageDown 浏览。 -->
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <div
      class="body"
      bind:this={bodyEl}
      onscroll={onScroll}
      role="region"
      aria-label="事件列表"
      tabindex="0"
    >
      <table class="grid">
        <caption class="sr-only">运行日志事件，最新事件在最上面</caption>
        <colgroup>
          <col style="width: 92px" />
          <col style="width: 150px" />
          <col style="width: 140px" />
          <col style="width: 76px" />
          <col />
        </colgroup>
        <thead>
          <tr>
            <th scope="col">时间</th>
            <th scope="col">类型</th>
            <th scope="col">玩家</th>
            <th scope="col" class="ta-r">Tick</th>
            <th scope="col">载荷</th>
          </tr>
        </thead>
        <tbody>
          {#each view.rows as e (e.seq)}
            <tr title={e.text}>
              <td class="time num" title={`ts=${e.ts} ms（系统运行时间）`}>{clockOf(e.ts)}</td>
              <td class="type" title={`${TYPE_LABEL[e.type] ?? typeName(e.type)} · ${typeName(e.type)}`}>
                <span class="dot {kindOf(e.type)}" aria-hidden="true"></span>
                <span class="tname {kindOf(e.type)}">{typeName(e.type)}</span>
              </td>
              <td class="player" class:none={e.slot === SLOT_NONE} title={playerTitle(e)}>
                {playerLabel(e)}
              </td>
              <td class="tick num">{e.tick}</td>
              <td class="text" title={e.text}>{e.text}</td>
            </tr>
          {/each}
        </tbody>
      </table>
      {#if view.rows.length === 0}
        <div class="empty">{view.base === 0 ? '等待事件…' : '没有匹配的事件'}</div>
      {/if}
    </div>

    <footer class="foot">
      <span class="counts">
        共 <b class="num">{view.total}</b> 条 · 显示 <b class="num">{view.rows.length}</b> 条
      </span>
      <span class="right">
        {#if paused}
          <span class="badge paused"><span class="dot"></span>已暂停</span>
        {:else if typeFilter !== 'all'}
          <span class="hint">筛选 · {filterLabel}</span>
        {:else}
          <span class="badge live"><span class="dot"></span>实时</span>
        {/if}
      </span>
    </footer>
  </section>
</div>

<style>
  .wrap {
    height: 100%;
    min-height: 0;
    display: flex;
    padding: 6px 8px 8px;
  }

  /* 深色玻璃控制台卡片：细边框 + 极淡的顶部高光/渐变。 */
  .log {
    flex: 1;
    min-width: 0;
    min-height: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
    border: 1px solid var(--line, #2a3138);
    border-radius: 10px;
    background:
      radial-gradient(120% 70% at 50% -25%, rgba(120, 170, 220, 0.05), transparent 62%),
      linear-gradient(180deg, #111820 0%, #0e141a 55%, #0c1116 100%);
    box-shadow:
      inset 0 1px 0 rgba(255, 255, 255, 0.035),
      0 8px 22px rgba(0, 0, 0, 0.28);
  }

  .head {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px 10px;
    padding: 7px 10px 7px 12px;
    border-bottom: 1px solid rgba(42, 49, 56, 0.9);
    background: linear-gradient(180deg, rgba(255, 255, 255, 0.016), transparent);
  }

  .title {
    margin: 0;
    font-size: 15px;
    font-weight: 600;
    line-height: 24px;
    letter-spacing: 0.01em;
    color: #e6edf3;
    white-space: nowrap;
  }

  .tools {
    margin-left: auto;
    display: flex;
    align-items: center;
    justify-content: flex-end;
    flex-wrap: wrap;
    gap: 6px;
    min-width: 0;
    max-width: 100%;
  }

  .tools button,
  .tools select,
  .search {
    font: inherit;
    font-size: 12px;
    height: 24px;
    line-height: 22px;
    color: #aeb9c4;
    background: transparent;
    border: 1px solid var(--line, #2a3138);
    border-radius: 2px;
    padding: 0 8px;
    outline: none;
  }

  .tools button {
    min-width: 40px;
    cursor: pointer;
    transition:
      color 0.12s ease,
      border-color 0.12s ease,
      background 0.12s ease;
  }

  .tools button.fb {
    min-width: 64px;
  }

  .tools button:hover:not(:disabled) {
    color: #e6edf3;
    border-color: #46525e;
    background: #17202a;
  }

  .tools button:active:not(:disabled) {
    background: #1c2732;
  }

  .tools button:disabled {
    opacity: 0.38;
    cursor: default;
  }

  .tools button.active {
    color: var(--warn, #e8d68a);
    border-color: #5b4d24;
    background: rgba(232, 214, 138, 0.08);
  }

  .tools button.bad {
    color: var(--bad, #ff8f8f);
    border-color: #5a2a2a;
  }

  .tools select {
    padding: 0 4px 0 7px;
    cursor: pointer;
  }

  .search {
    width: 170px;
    min-width: 120px;
    color: #c9d1d9;
    background: #0b1015;
    padding: 0 8px;
  }

  .search::placeholder {
    color: #5d6a77;
  }

  .search:focus {
    border-color: var(--accent, #8fd0ff);
    box-shadow: 0 0 0 2px rgba(143, 208, 255, 0.12);
  }

  .tools button:focus-visible,
  .tools select:focus-visible {
    border-color: var(--accent, #8fd0ff);
  }

  .body {
    position: relative;
    flex: 1;
    min-height: 0;
    overflow: auto;
    overscroll-behavior: contain;
    scrollbar-width: thin;
    scrollbar-color: #2a3138 transparent;
  }

  .body::-webkit-scrollbar {
    width: 8px;
    height: 8px;
  }

  .body::-webkit-scrollbar-track {
    background: transparent;
  }

  .body::-webkit-scrollbar-thumb {
    background: #2a3138;
    border: 2px solid transparent;
    border-radius: 8px;
    background-clip: content-box;
  }

  .body::-webkit-scrollbar-thumb:hover {
    background-color: #3c4650;
  }

  .grid {
    width: 100%;
    border-collapse: separate;
    border-spacing: 0;
    table-layout: fixed;
    font-family: ui-monospace, 'Cascadia Mono', Consolas, monospace;
    font-size: 12px;
  }

  .grid thead th {
    position: sticky;
    top: 0;
    z-index: 2;
    height: 26px;
    padding: 0 8px;
    text-align: left;
    white-space: nowrap;
    font-size: 12px;
    font-weight: 600;
    letter-spacing: 0.05em;
    text-transform: uppercase;
    color: #8b98a5;
    background: #121a21;
    border-bottom: 1px solid #242d36;
    box-shadow: 0 1px 0 rgba(0, 0, 0, 0.22);
  }

  .grid tbody tr {
    height: 26px;
  }

  .grid tbody tr:nth-child(even) {
    background: rgba(130, 160, 190, 0.028);
  }

  .grid tbody tr:hover {
    background: rgba(120, 170, 220, 0.07);
  }

  .grid tbody td {
    height: 26px;
    padding: 0 8px;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    border-bottom: 1px solid rgba(36, 44, 53, 0.35);
  }

  .ta-r {
    text-align: right !important;
  }

  .time {
    color: #64717e;
    font-variant-numeric: tabular-nums;
  }

  .tick {
    color: #64717e;
    text-align: right;
    font-variant-numeric: tabular-nums;
  }

  .type {
    color: #8b98a5;
  }

  .dot {
    display: inline-block;
    width: 6px;
    height: 6px;
    margin-right: 6px;
    border-radius: 50%;
    vertical-align: 1px;
    background: #6f7c89;
  }

  .tname {
    color: #8b98a5;
  }

  .dot.usercmd {
    background: var(--ok, #9be59b);
    box-shadow: 0 0 5px rgba(155, 229, 155, 0.55);
  }

  .tname.usercmd {
    color: var(--ok, #9be59b);
  }

  .dot.cmd {
    background: var(--warn, #e8d68a);
    box-shadow: 0 0 5px rgba(232, 214, 138, 0.45);
  }

  .tname.cmd {
    color: var(--warn, #e8d68a);
  }

  .dot.conn {
    background: #79b8ff;
    box-shadow: 0 0 5px rgba(121, 184, 255, 0.5);
  }

  .tname.conn {
    color: #79b8ff;
  }

  .dot.life {
    background: #c792ea;
    box-shadow: 0 0 5px rgba(199, 146, 234, 0.45);
  }

  .tname.life {
    color: #c792ea;
  }

  .dot.batch,
  .dot.eye,
  .dot.other {
    background: #6f7c89;
  }

  .tname.batch,
  .tname.eye,
  .tname.other {
    color: #8b98a5;
  }

  .dot.player {
    background: #9db4c8;
  }

  .tname.player {
    color: #9db4c8;
  }

  .player {
    color: #9fc0d8;
  }

  .player.none {
    color: #56636f;
  }

  .text {
    color: #c9d1d9;
  }

  .empty {
    display: flex;
    align-items: center;
    justify-content: center;
    height: calc(100% - 27px);
    min-height: 90px;
    color: #5f6d7a;
    font-size: 12px;
    letter-spacing: 0.04em;
    user-select: none;
  }

  .foot {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 5px 12px;
    border-top: 1px solid rgba(42, 49, 56, 0.9);
    background: rgba(10, 14, 18, 0.55);
    color: #6f7c89;
    font-size: 11px;
    white-space: nowrap;
    font-variant-numeric: tabular-nums;
  }

  .counts b {
    color: #aebbc7;
    font-weight: 600;
  }

  .right {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }

  .hint {
    color: #6f7c89;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .badge {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 1px 7px;
    border: 1px solid #2a3138;
    border-radius: 999px;
    background: #0c1218;
    color: #8b98a5;
    font-size: 10px;
    line-height: 15px;
  }

  .badge .dot {
    width: 5px;
    height: 5px;
    margin: 0;
    box-shadow: none;
  }

  .badge.live .dot {
    background: var(--ok, #9be59b);
    box-shadow: 0 0 6px rgba(155, 229, 155, 0.7);
    animation: pulse 2.4s ease-in-out infinite;
  }

  .badge.paused {
    color: var(--warn, #e8d68a);
    border-color: #4a3f1e;
  }

  .badge.paused .dot {
    background: var(--warn, #e8d68a);
  }

  @keyframes pulse {
    0%,
    100% {
      opacity: 1;
    }
    50% {
      opacity: 0.35;
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .badge.live .dot {
      animation: none;
    }
  }

  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    padding: 0;
    margin: -1px;
    overflow: hidden;
    clip: rect(0, 0, 0, 0);
    white-space: nowrap;
    border: 0;
  }
</style>
