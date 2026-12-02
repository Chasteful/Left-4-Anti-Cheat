/*
 * 生成一份"双击就能打开"的离线架构图：docs/architecture/index.html
 *   node web/scripts/build-architecture.mjs                 -> docs/architecture
 *   node web/scripts/build-architecture.mjs --out DIR        -> DIR
 *
 * 产物两个文件（拷走整个目录即可）：
 *   index.html      页面 + 内联的应用脚本
 *   mermaid.min.js  官方 UMD 包，经典 <script> 加载，file:// 下也能工作
 *
 * 之所以不用 Vite 的 ES module 产物：file:// 协议下浏览器拒绝加载模块脚本。
 */
import { build } from 'esbuild';
import { readFile, writeFile, mkdir, copyFile } from 'node:fs/promises';
import { resolve, dirname } from 'node:path';
import { fileURLToPath } from 'node:url';

const here = dirname(fileURLToPath(import.meta.url));
const webRoot = resolve(here, '..');

const args = process.argv.slice(2);
const outIdx = args.indexOf('--out');
const outDir = outIdx >= 0 && args[outIdx + 1]
  ? resolve(process.cwd(), args[outIdx + 1])
  : resolve(webRoot, '../docs/architecture');

const res = await build({
  entryPoints: [resolve(webRoot, 'diagram/main.ts')],
  bundle: true,
  format: 'iife',
  target: 'es2020',
  minify: true,
  charset: 'utf8',
  loader: { '.mmd': 'text' },
  write: false,
  logLevel: 'warning',
});
const appJs = res.outputFiles[0].text;

let html = await readFile(resolve(webRoot, 'diagram/index.html'), 'utf8');
if (!html.includes('<!--APP_SCRIPT-->')) {
  throw new Error('diagram/index.html 里缺少 <!--APP_SCRIPT--> 占位符');
}
html = html.replace('<!--APP_SCRIPT-->', () => `<script>\n${appJs}\n</script>`);
html = html.replace('<!--MERMAID_SCRIPT-->', '<script src="./mermaid.min.js"></script>');

await mkdir(outDir, { recursive: true });
await writeFile(resolve(outDir, 'index.html'), html, 'utf8');
await copyFile(resolve(webRoot, 'node_modules/mermaid/dist/mermaid.min.js'), resolve(outDir, 'mermaid.min.js'));

console.log(
  `built ${resolve(outDir, 'index.html')} (${(html.length / 1024).toFixed(0)} KB) + mermaid.min.js`,
);
