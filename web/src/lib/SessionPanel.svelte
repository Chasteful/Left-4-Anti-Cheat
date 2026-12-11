<script lang="ts">
  import { onMount } from 'svelte'
  import {
    fetchRecord,
    postRecord,
    postAnalyze,
    type AnalyzeResult,
    type RecordStatus,
  } from './api'

  let { onClose }: { onClose: () => void } = $props()

  let rec = $state<RecordStatus | null>(null)
  let busy = $state(false)
  let err = $state('')
  let path = $state('')

  let file = $state<File | null>(null)
  let analyzing = $state(false)
  let report = $state<AnalyzeResult | null>(null)

  async function refresh(): Promise<void> {
    try {
      rec = await fetchRecord()
      err = ''
    } catch (e) {
      err = `无法读取录制状态：${(e as Error).message}`
    }
  }

  async function toggle(): Promise<void> {
    if (!rec || busy) return
    busy = true
    err = ''
    try {
      rec = await postRecord(rec.recording ? 'stop' : 'start', rec.recording ? undefined : path.trim() || undefined)
      if (!rec.recording) path = ''
    } catch (e) {
      err = (e as Error).message
    } finally {
      busy = false
    }
  }

  async function analyze(): Promise<void> {
    if (!file || analyzing) return
    analyzing = true
    report = null
    try {
      report = await postAnalyze(file)
    } catch (e) {
      report = { ok: false, error: (e as Error).message }
    } finally {
      analyzing = false
    }
  }

  function pickFile(e: Event): void {
    file = (e.target as HTMLInputElement).files?.[0] ?? null
    report = null
  }

  onMount(() => {
    refresh()
    const id = setInterval(refresh, 2000)
    return () => clearInterval(id)
  })

  const shownAlerts = $derived(report?.alerts?.slice(0, 100) ?? [])
  const ruleCounts = $derived(Object.entries(report?.rules ?? {}).sort((a, b) => b[1] - a[1]))
</script>

<div class="scrim">
  <button class="backdrop" aria-label="close" onclick={onClose}></button>
  <div class="panel" role="dialog" aria-modal="true" aria-label="recording and analysis" tabindex="-1">
    <header>
      <b>会话录制</b>
      <button class="x" onclick={onClose}>关闭</button>
    </header>

    <div class="body">
      <section class="card">
        <div class="cardhead">
          <span class="dot" class:on={rec?.recording}></span>
          <b>{rec?.recording ? '录制中' : '未录制'}</b>
          {#if rec?.recording}
            <span class="dim small num">{rec.events} 个事件</span>
          {/if}
          <button class="mini" onclick={refresh} title="刷新状态">刷新</button>
        </div>
        {#if rec?.file}
          <div class="path num" title={rec.file}>{rec.file}</div>
        {/if}
        <div class="row">
          {#if !rec?.recording}
            <label class="grow">
              <span class="k">输出路径（留空 = 时间戳文件名）</span>
              <input type="text" placeholder="session-YYYYMMDD-HHMMSS.jsonl" bind:value={path} />
            </label>
          {/if}
          <button class="rec" class:on={rec?.recording} onclick={toggle} disabled={busy || !rec}>
            {busy ? '处理中…' : rec?.recording ? '停止录制' : '开始录制'}
          </button>
        </div>
        {#if err}
          <p class="bad">{err}</p>
        {/if}
      </section>

      <section class="card">
        <div class="cardhead">
          <b>分析录制</b>
          <span class="dim small">用当前规则权重离线回放一个 .jsonl 文件</span>
        </div>
        <div class="row">
          <label class="grow">
            <span class="k">录制文件</span>
            <input type="file" accept=".jsonl,.json,application/jsonl,text/plain" onchange={pickFile} />
          </label>
          <button onclick={analyze} disabled={!file || analyzing}>
            {analyzing ? '分析中…' : '开始分析'}
          </button>
        </div>

        {#if report}
          {#if !report.ok}
            <p class="bad">{report.error ?? '分析失败'}</p>
          {:else}
            <div class="stats num">
              <span><span class="k">事件</span> <b>{report.events ?? 0}</b></span>
              <span><span class="k">损坏</span> <b class:bad={!!report.damaged}>{report.damaged ?? 0}</b></span>
              <span><span class="k">告警</span> <b class:bad={(report.alerts?.length ?? 0) > 0}>{report.alerts?.length ?? 0}</b></span>
              <span><span class="k">文件</span> {report.name ?? ''}</span>
            </div>
            {#if ruleCounts.length > 0}
              <div class="chips">
                {#each ruleCounts as [rule, n] (rule)}
                  <span class="chip"><b>{n}</b> {rule}</span>
                {/each}
              </div>
            {/if}
            {#if shownAlerts.length > 0}
              <div class="alerts">
                <div class="thead">
                  <span>位置</span><span>规则</span><span>槽位</span><span>分数</span><span>详情</span>
                </div>
                {#each shownAlerts as a, i (i)}
                  <div class="alert">
                    <span class="num dim">{a.offset}</span>
                    <span class="accent">{a.rule}</span>
                    <span class="num">{a.slot}</span>
                    <span class="num">{a.score}</span>
                    <span class="detail" title={a.detail}>{a.detail}</span>
                  </div>
                {/each}
              </div>
              {#if (report.alerts?.length ?? 0) > shownAlerts.length}
                <p class="dim small">仅显示前 {shownAlerts.length} 条告警</p>
              {/if}
            {:else}
              <p class="ok small">没有告警：这段录制在当前阈值下是干净的</p>
            {/if}
          {/if}
        {/if}
      </section>
    </div>

    <footer>
      <span class="dim small">录制内容为事件 JSONL，与旧版 session.jsonl 格式一致</span>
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
    width: min(760px, 94vw);
    max-height: 88vh;
    display: flex;
    flex-direction: column;
    background: var(--bg-raised, #161b21);
    border: 1px solid var(--line, #242c35);
    border-radius: 6px;
    box-shadow: 0 18px 48px rgba(0, 0, 0, 0.5);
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
    gap: 12px;
    padding: 12px 14px;
    overflow-y: auto;
  }
  .card {
    border: 1px solid var(--line-soft, #1b222a);
    background: var(--bg-sunken, #0b0e11);
    border-radius: 5px;
    padding: 10px 12px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .cardhead {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .cardhead b {
    font-size: 12px;
    letter-spacing: 0.04em;
  }
  .cardhead .mini {
    margin-left: auto;
    font-size: 11px;
    padding: 0 6px;
  }
  .dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--text-dim, #7f8c99);
  }
  .dot.on {
    background: var(--bad, #ff8f8f);
    box-shadow: 0 0 6px rgba(255, 143, 143, 0.7);
  }
  .path {
    font-size: 11px;
    color: var(--text-dim, #7f8c99);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .row {
    display: flex;
    align-items: flex-end;
    gap: 10px;
  }
  .grow {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 3px;
  }
  .grow input[type='text'] {
    width: 100%;
  }
  .rec {
    border-color: var(--ok, #9be59b);
    color: var(--ok, #9be59b);
    white-space: nowrap;
  }
  .rec.on {
    border-color: var(--bad, #ff8f8f);
    color: var(--bad, #ff8f8f);
  }
  .stats {
    display: flex;
    flex-wrap: wrap;
    gap: 4px 16px;
    font-size: 11px;
  }
  .stats b {
    color: var(--accent, #8fd0ff);
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 5px;
  }
  .chip {
    font-size: 11px;
    border: 1px solid var(--line, #242c35);
    border-radius: 10px;
    padding: 0 7px;
    color: var(--text-dim, #7f8c99);
  }
  .chip b {
    color: var(--warn, #e8d68a);
  }
  .alerts {
    max-height: 200px;
    overflow-y: auto;
    border-top: 1px solid var(--line-soft, #1b222a);
    padding-top: 4px;
  }
  .thead,
  .alert {
    display: grid;
    grid-template-columns: 56px 150px 48px 48px minmax(0, 1fr);
    gap: 8px;
    font-size: 11px;
    padding: 1px 0;
  }
  .thead {
    color: var(--text-dim, #7f8c99);
    text-transform: uppercase;
    letter-spacing: 0.06em;
    position: sticky;
    top: 0;
    background: var(--bg-sunken, #0b0e11);
  }
  .detail {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .accent {
    color: var(--accent, #8fd0ff);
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
  .bad {
    color: var(--bad, #ff8f8f);
    margin: 0;
    font-size: 11px;
  }
  .ok {
    color: var(--ok, #9be59b);
    margin: 0;
  }
  footer {
    display: flex;
    align-items: center;
    padding: 8px 14px;
    border-top: 1px solid var(--line, #242c35);
  }
</style>
