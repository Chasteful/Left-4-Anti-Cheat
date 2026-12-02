/*
 * L4AC 架构图。
 * 构建产物是单文件 index.html（经典 <script>，file:// 双击即可打开），
 * 由 web/scripts/build-architecture.mjs 生成，不需要在浏览器里跑任何模块请求。
 *
 * 图的顺序、标题、注释都在下面 GRAPHS 里改；图的内容在 diagram/graphs/*.mmd。
 */
import topo from './graphs/topo.mmd';
import proto from './graphs/proto.mmd';
import pipeline from './graphs/pipeline.mmd';
import blind from './graphs/blind.mmd';

declare const mermaid: any;

interface Graph {
  id: string;
  src: string;
  title: string;
  tag: string;
  notes: string[];
}

const GRAPHS: Graph[] = [
  {
    id: 'topo',
    src: topo,
    title: '① 整体拓扑',
    tag: '三个进程、两种语言、零网络',
    notes: [
      '<b>一句话：</b>游戏进程只负责“如实转述”（采集原始数据），Rust 进程负责“判断”（该不该踢），两者只靠本机共享内存说话。',
      '<b>为什么不用 RCON：</b>这台机器的专用服务器 UDP 栈不回应（A2S 查询与真实连接都超时），本机共享内存永远可用，不要端口、密码、网络协议。',
    ],
  },
  {
    id: 'proto',
    src: proto,
    title: '② 两条共享内存通道',
    tag: '单生产者 / 单消费者环形队列',
    notes: [
      '<b>发布顺序：</b>生产者先把记录体写完，再 <code>MemoryBarrier()</code>，最后才推进 <code>write_pos</code>——读取者永远看不到写了一半的记录。',
      '<b>心跳：</b>生产者每帧写 <code>producer_heartbeat</code>，消费者每 500 ms 写 <code>consumer_heartbeat</code>，两侧都用对方的旧心跳判断对方是否还活着。',
      '<b>为什么从尾巴开始读：</b>扩展的生命周期比检测进程长，重启检测器时环里还堆着旧记录；若从头读，会被当成十几倍的指令洪泛，立刻误踢一个人。',
    ],
  },
  {
    id: 'pipe',
    src: pipeline,
    title: '③ 检测流水线',
    tag: '一个事件进来，12 条规则同时看',
    notes: [
      '<b>真话：</b>代码里 <code>DEFAULT_WEIGHTS</code> 的规则权重全是 <b>1</b>，所以“60 分”其实等于“累计命中 60 次”。README 里 30 分 / 20 分那张表已经过期。',
      '<b>三个防误报开关：</b>① 出生保护 5 s（每人进服首次 PLAYER_INFO 起算，后续重发不续期）；② 检测器启动后前 1.5 s 不判定；③ 开局 <code>tick_count=INT_MIN</code>、<code>n=0</code> 的哨兵指令直接丢弃。',
    ],
  },
  {
    id: 'fail',
    src: blind,
    title: '④ 盲区与它暴露的弱点',
    tag: '按被攻击的面排序',
    notes: [
      '<b>结论：</b>对“服务端可见的行为”很强（指令洪泛、序列伪造、角度跳变、速度、瞬移），对“纯客户端信息泄露”完全无能为力，因为服务器根本看不到。',
      '<b>md 是客户端自己填的：</b>所以任何依赖“没有鼠标输入”的规则都能被有心人伪造（作弊程序只需同时写一个假的 mousedy）。',
    ],
  },
];

function escapeHtml(s: string): string {
  return s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
}

async function main(): Promise<void> {
  const root = document.getElementById('graphs');
  if (!root) return;

  if (typeof mermaid === 'undefined') {
    root.innerHTML = '<pre class="err">mermaid.min.js 没加载成功：确认 index.html 旁边还有这个文件。</pre>';
    return;
  }

  mermaid.initialize({
    startOnLoad: false,
    theme: 'dark',
    securityLevel: 'loose',
    themeVariables: {
      background: '#14161c',
      primaryColor: '#233046',
      primaryTextColor: '#e7ecf5',
      primaryBorderColor: '#5b7bb5',
      lineColor: '#7d8aa6',
      secondaryColor: '#2a2340',
      tertiaryColor: '#1b2436',
      fontFamily: 'Segoe UI, Microsoft YaHei, sans-serif',
      fontSize: '15px',
    },
    flowchart: { htmlLabels: false, curve: 'basis', nodeSpacing: 34, rankSpacing: 46, useMaxWidth: true },
  });

  for (const g of GRAPHS) {
    const head = document.createElement('h2');
    head.id = g.id;
    head.innerHTML = `${g.title}<span class="tag">${g.tag}</span>`;
    root.appendChild(head);

    const card = document.createElement('div');
    card.className = 'card diagram';
    const host = document.createElement('div');
    host.className = 'host';
    card.appendChild(host);
    root.appendChild(card);

    if (!g.src) {
      host.textContent = `missing graph source for ${g.id}`;
      continue;
    }
    try {
      const { svg } = await mermaid.render(`g_${g.id}`, g.src.trim());
      host.innerHTML = svg;
    } catch (err) {
      host.innerHTML = `<pre class="err">mermaid error: ${escapeHtml(String(err))}</pre>`;
    }

    const notes = document.createElement('div');
    notes.className = 'notes';
    notes.innerHTML = g.notes.map((n) => `<p class="note">${n}</p>`).join('');
    root.appendChild(notes);
  }

  document.body.dataset.ready = '1';
}

void main();
