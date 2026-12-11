<script lang="ts">
  /**
   * Replay bar: seek through the buffered event window instead of always
   * looking at the newest events. Purely client-side — the feed keeps the last
   * ~1500 events, which is roughly 45 s of play at 30 cmd/s.
   */
  let {
    first,
    last,
    cursor,
    playing,
    replay,
    speed,
    onSeek,
    onStep,
    onPlay,
    onSpeed,
    onLive,
  }: {
    first: number
    last: number
    cursor: number
    playing: boolean
    replay: boolean
    speed: number
    onSeek: (seq: number) => void
    onStep: (delta: number) => void
    onPlay: () => void
    onSpeed: (s: number) => void
    onLive: () => void
  } = $props()

  const at = $derived(Math.max(first, Math.min(last, cursor)))
</script>

<div class="bar">
  <button class="live" class:on={!replay} onclick={onLive} title="follow the newest events">
    ● live
  </button>
  <button onclick={onPlay} title="play / pause the replay">{playing ? '❚❚' : '▶'}</button>
  <button onclick={() => onStep(-1)} title="previous event">◀</button>
  <button onclick={() => onStep(1)} title="next event">▶</button>
  <input
    type="range"
    min={first}
    max={last}
    value={at}
    oninput={(e) => onSeek(Number((e.currentTarget as HTMLInputElement).value))}
  />
  <span class="pos">{at - first} / {last - first}</span>
  <label class="k">
    speed
    <select value={speed} onchange={(e) => onSpeed(Number((e.currentTarget as HTMLSelectElement).value))}>
      <option value={0.25}>0.25×</option>
      <option value={0.5}>0.5×</option>
      <option value={1}>1×</option>
      <option value={2}>2×</option>
      <option value={4}>4×</option>
    </select>
  </label>
</div>

<style>
  .bar {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 3px 10px;
    background: var(--bg-raised);
    border-bottom: 1px solid var(--line);
  }
  button {
    font: inherit;
    font-size: 11px;
    color: var(--text);
    background: #1a2028;
    border: 1px solid var(--line);
    border-radius: 3px;
    padding: 1px 7px;
    cursor: pointer;
  }
  button:hover {
    border-color: var(--accent);
  }
  button.live {
    color: var(--text-dim);
  }
  button.live.on {
    color: var(--ok);
    border-color: var(--ok);
  }
  input[type='range'] {
    flex: 1;
    accent-color: var(--accent);
    height: 14px;
  }
  .pos {
    font-size: 11px;
    color: var(--text-dim);
    min-width: 84px;
    text-align: right;
  }
</style>
