<script lang="ts">
  import { EV, SLOT_NONE, parseUserCmd, type FeedEvent } from './api'

  let {
    events,
    slot,
    until = Number.POSITIVE_INFINITY,
  }: { events: FeedEvent[]; slot: number | 'all'; until?: number } = $props()

  let canvas = $state<HTMLCanvasElement | null>(null)
  let box = $state<{ w: number; h: number }>({ w: 0, h: 0 })

  /** yaw samples per slot, oldest first, capped so the plot stays readable */
  const series = $derived.by(() => {
    const map = new Map<number, { yaw: number; pitch: number; buttons: number }[]>()
    for (const e of events) {
      if (e.seq > until) break
      if (e.type !== EV.usercmd || e.slot === SLOT_NONE) continue
      const c = parseUserCmd(e.text)
      if (!c) continue
      const list = map.get(e.slot) ?? []
      list.push({ yaw: c.yaw, pitch: c.pitch, buttons: c.buttons })
      if (list.length > 900) list.splice(0, list.length - 900)
      map.set(e.slot, list)
    }
    return map
  })

  const COLORS = ['#8fd0ff', '#9be59b', '#e8d68a', '#d3a0e0', '#ff9d9d']

  function draw(): void {
    const el = canvas
    if (!el) return
    const dpr = window.devicePixelRatio || 1
    const w = box.w
    const h = box.h
    if (w === 0 || h === 0) return
    if (el.width !== Math.round(w * dpr) || el.height !== Math.round(h * dpr)) {
      el.width = Math.round(w * dpr)
      el.height = Math.round(h * dpr)
    }
    const g = el.getContext('2d')
    if (!g) return
    g.setTransform(dpr, 0, 0, dpr, 0, 0)
    g.clearRect(0, 0, w, h)

    // grid: -180..180 deg, 45 deg steps
    const yOf = (deg: number) => h / 2 - (deg / 180) * (h / 2 - 8)
    g.lineWidth = 1
    g.strokeStyle = '#1c232b'
    g.fillStyle = '#5c6a77'
    g.font = '10px ui-monospace, monospace'
    for (let deg = -180; deg <= 180; deg += 45) {
      const y = yOf(deg)
      g.beginPath()
      g.moveTo(0, y)
      g.lineTo(w, y)
      g.stroke()
      g.fillText(`${deg}`, 3, y - 2)
    }

    const slots = slot === 'all' ? [...series.keys()] : [slot]
    let ci = 0
    for (const s of slots) {
      const data = series.get(s)
      if (!data || data.length < 2) continue
      const color = COLORS[ci++ % COLORS.length]
      const xOf = (i: number) => (i / (data.length - 1)) * (w - 2) + 1

      g.strokeStyle = color
      g.lineWidth = 1.6
      g.beginPath()
      data.forEach((p, i) => (i === 0 ? g.moveTo(xOf(i), yOf(p.yaw)) : g.lineTo(xOf(i), yOf(p.yaw))))
      g.stroke()

      // pitch as a dim secondary trace
      g.globalAlpha = 0.35
      g.strokeStyle = color
      g.lineWidth = 1
      g.beginPath()
      data.forEach((p, i) => (i === 0 ? g.moveTo(xOf(i), yOf(p.pitch)) : g.lineTo(xOf(i), yOf(p.pitch))))
      g.stroke()
      g.globalAlpha = 1
    }

    g.fillStyle = '#5c6a77'
    g.fillText('yaw (solid) / pitch (faint), newest on the right', 34, 12)
  }

  $effect(() => {
    void series
    void slot
    void until
    void box.w
    void box.h
    draw()
  })

  $effect(() => {
    const el = canvas
    if (!el) return
    const ro = new ResizeObserver((entries) => {
      const r = entries[0]?.contentRect
      if (r) box = { w: r.width, h: r.height }
    })
    ro.observe(el)
    return () => ro.disconnect()
  })
</script>

<canvas bind:this={canvas}></canvas>

<style>
  canvas {
    display: block;
    width: 100%;
    height: 100%;
    background: var(--bg-sunken);
  }
</style>
