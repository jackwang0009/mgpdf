/**
 * 识别面板按版面列（方案 6.2 第 3 步、《交互设计》5.6）：画一页“扫描件”（一段折行的话、一张有合并格的表格、
 * 一个红色圆章），做成 PDF 打开，等后台自动识别完。查跨行的词，页面上标出来的正是那几个字；「复制表格」给
 * 制表符分开的文字，「复制本页文字」按版面一段一行；点印章在页面上标出它；「提取…」打开印章库和提取印章
 * 对话框，框在章上、颜色选红，存进印章库后回到库里。浅灰（dark-4）、深灰（dark-1）两档界面各截图，存到
 * tests/out/e2e/ocr-layout-*.png。
 *
 * 标了【版面】的断言要识别库分析得出版面（段落、表格、印章）、给得出每个字的位置才过得了；做好以前每行一段、
 * `chars` 是空的，跨行的词查不到。要先有本机的 OCR 模型（`models/fetch-models.ps1`）。
 * 剪贴板换成页面里的假的，不碰系统剪贴板。
 */
import assert from 'node:assert/strict';
import { mkdirSync, mkdtempSync, readdirSync, rmdirSync, unlinkSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import {
  canvasIdle,
  cleanUp,
  connect,
  fakeClipboard,
  isRunning,
  launchApp,
  pageRectOnScreen,
  pageToScreen,
  parkMouse,
  repo,
  requestWindowClose,
  samplePdf,
  tilesSettled,
  viewPageAt,
  waitFor,
} from './harness.mjs';

const appBin = resolve(
  process.env.MAGPDF_DESKTOP_BIN ?? join(repo, 'target/release/magpdf-desktop.exe'),
);
const shots = join(repo, 'tests/out/e2e');
mkdirSync(shots, { recursive: true });
const work = mkdtempSync(join(tmpdir(), 'magpdf-ocr-layout-e2e-'));

/** 画的那一页：A4，200 dpi。下面的尺寸、位置都是这张图上的像素。 */
const IMAGE = { width: 1654, height: 2339 };
/** 页面大小（pt） */
const PAGE = { width: 595.28, height: 841.89 };
/** 图上一个像素是多少 pt */
const PT = PAGE.width / IMAGE.width;

/** 一段话，折成两行：“重量”一头一尾分在两行上。 */
const PARAGRAPH = [
  { text: '本单所列货物由托运人自行装箱并加封，应当如实填写品名、件数和重', x: 260, y: 360 },
  { text: '量；申报不实造成的损失和费用，由托运人承担。', x: 180, y: 424 },
];
/** 表格：第一行、合计那两格是合并的。 */
const TABLE = {
  x: 180,
  y: 520,
  widths: [200, 560, 220, 340],
  rowHeight: 90,
  rows: [
    [['货物明细', 4]],
    [['序号'], ['品名'], ['件数'], ['重量']],
    [['01'], ['机器配件'], ['12'], ['340KG']],
    [['02'], ['深沟球轴承'], ['18'], ['215KG']],
    [['合计', 2], ['30'], ['555KG']],
  ],
};
/** 「复制表格」照格子摆开应当是这样：合并的格子只在左上角有字 */
const TABLE_CELLS = [
  ['货物明细', '', '', ''],
  ['序号', '品名', '件数', '重量'],
  ['01', '机器配件', '12', '340KG'],
  ['02', '深沟球轴承', '18', '215KG'],
  ['合计', '', '30', '555KG'],
];
const STAMP = { x: 1250, y: 1350, r: 190 };

/** 在页面里画出那一页，返回 JPEG（base64）和查的那几个字在图上的框。 */
function drawScan({ image, paragraph, table, stamp }) {
  const canvas = document.createElement('canvas');
  canvas.width = image.width;
  canvas.height = image.height;
  const ctx = canvas.getContext('2d');
  ctx.fillStyle = '#ffffff';
  ctx.fillRect(0, 0, image.width, image.height);
  ctx.fillStyle = '#111111';
  ctx.textAlign = 'center';
  ctx.font = 'bold 64px SimHei';
  ctx.fillText('货物托运单', image.width / 2, 220);

  ctx.textAlign = 'left';
  ctx.font = '40px SimSun';
  for (const line of paragraph) ctx.fillText(line.text, line.x, line.y);
  // 第 `at` 个字在图上的框（横着的宋体，字高按字号算）
  const charBox = (line, at) => {
    const left = line.x + ctx.measureText(line.text.slice(0, at)).width;
    const width = ctx.measureText(line.text[at]).width;
    return { x: left, y: line.y - 35, width, height: 40 };
  };
  const wrapped = {
    last: charBox(paragraph[0], paragraph[0].text.length - 1),
    first: charBox(paragraph[1], 0),
  };

  ctx.strokeStyle = '#111111';
  ctx.lineWidth = 3;
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  let header = null;
  table.rows.forEach((row, r) => {
    const top = table.y + r * table.rowHeight;
    let left = table.x;
    let column = 0;
    for (const [text, span = 1] of row) {
      const width = table.widths.slice(column, column + span).reduce((a, b) => a + b, 0);
      ctx.strokeRect(left, top, width, table.rowHeight);
      ctx.fillText(text, left + width / 2, top + table.rowHeight / 2);
      if (text === '重量') {
        const half = ctx.measureText(text).width / 2;
        header = {
          x: left + width / 2 - half,
          y: top + table.rowHeight / 2 - 20,
          width: half * 2,
          height: 40,
        };
      }
      left += width;
      column += span;
    }
  });

  ctx.textAlign = 'left';
  ctx.textBaseline = 'alphabetic';
  ctx.fillText('承运人签章：', 760, stamp.y);

  // 红色圆章：外圈、五角星、沿上半圈的单位名、下面横排的章名
  ctx.save();
  ctx.strokeStyle = '#d02a2a';
  ctx.fillStyle = '#d02a2a';
  ctx.lineWidth = 12;
  ctx.beginPath();
  ctx.arc(stamp.x, stamp.y, stamp.r, 0, Math.PI * 2);
  ctx.stroke();
  ctx.beginPath();
  for (let i = 0; i < 10; i++) {
    const radius = i % 2 === 0 ? 55 : 22;
    const angle = -Math.PI / 2 + (i * Math.PI) / 5;
    const x = stamp.x + radius * Math.cos(angle);
    const y = stamp.y + radius * Math.sin(angle);
    if (i === 0) ctx.moveTo(x, y);
    else ctx.lineTo(x, y);
  }
  ctx.fill();
  ctx.textAlign = 'center';
  ctx.textBaseline = 'middle';
  ctx.font = 'bold 44px SimSun';
  const name = '上海迈格物流有限公司';
  [...name].forEach((char, i) => {
    const angle = ((150 + ((i + 0.5) * 240) / name.length) * Math.PI) / 180;
    ctx.save();
    ctx.translate(
      stamp.x + (stamp.r - 40) * Math.cos(angle),
      stamp.y + (stamp.r - 40) * Math.sin(angle),
    );
    ctx.rotate(angle + Math.PI / 2);
    ctx.fillText(char, 0, 0);
    ctx.restore();
  });
  ctx.font = 'bold 34px SimSun';
  ctx.fillText('业务专用章', stamp.x, stamp.y + 110);
  ctx.restore();

  return {
    jpeg: canvas.toDataURL('image/jpeg', 0.95).split(',')[1],
    boxes: { ...wrapped, header },
  };
}

/** 一页只有一张整页 JPEG 的 PDF，就像扫描仪出来的：没有文字。 */
function scanPdf(jpeg) {
  const chunks = [];
  const offsets = [];
  let length = 0;
  const push = (data) => {
    const bytes = typeof data === 'string' ? Buffer.from(data, 'latin1') : data;
    chunks.push(bytes);
    length += bytes.length;
  };
  const object = (id, body, stream) => {
    offsets[id] = length;
    push(`${id} 0 obj\n${body}\n`);
    if (stream) {
      push('stream\n');
      push(stream);
      push('\nendstream\n');
    }
    push('endobj\n');
  };
  const content = Buffer.from(`q ${PAGE.width} 0 0 ${PAGE.height} 0 0 cm /Im0 Do Q`, 'latin1');
  push('%PDF-1.7\n%\xe2\xe3\xcf\xd3\n');
  object(1, '<< /Type /Catalog /Pages 2 0 R >>');
  object(2, '<< /Type /Pages /Kids [3 0 R] /Count 1 >>');
  object(
    3,
    `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 ${PAGE.width} ${PAGE.height}] ` +
      '/Resources << /XObject << /Im0 4 0 R >> >> /Contents 5 0 R >>',
  );
  object(
    4,
    `<< /Type /XObject /Subtype /Image /Width ${IMAGE.width} /Height ${IMAGE.height} ` +
      `/ColorSpace /DeviceRGB /BitsPerComponent 8 /Filter /DCTDecode /Length ${jpeg.length} >>`,
    jpeg,
  );
  object(5, `<< /Length ${content.length} >>`, content);
  const xref = length;
  push(`xref\n0 ${offsets.length}\n0000000000 65535 f \n`);
  for (let id = 1; id < offsets.length; id++) {
    push(`${String(offsets[id]).padStart(10, '0')} 00000 n \n`);
  }
  push(`trailer\n<< /Size ${offsets.length} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`);
  return Buffer.concat(chunks);
}

/** 假剪贴板里的纯文字。 */
function clipboardText(page) {
  return page.evaluate(async () => {
    const [item] = await navigator.clipboard.read();
    return item ? (await item.getType('text/plain')).text() : '';
  });
}

/** 去掉空白：认出来的字之间有没有空格不算差别。 */
const squeezed = (text) => text.replace(/\s/g, '');
/** 两行接起来的地方（分号认成别的标点也算） */
const JOINED = /重量.?申报/;

/** 图上的框换成窗口里的矩形（CSS 像素），四边各放宽 `margin` 个图像像素。 */
async function onScreen(page, box, margin = 0) {
  const a = await pageToScreen(page, (box.x - margin) * PT, (box.y - margin) * PT);
  const b = await pageToScreen(
    page,
    (box.x + box.width + margin) * PT,
    (box.y + box.height + margin) * PT,
  );
  return { x: a.x, y: a.y, width: b.x - a.x, height: b.y - a.y };
}

/**
 * 两张整窗口截图在页面范围 `area` 里变了的像素：落在每个 `targets` 框里的占那个框面积的几成（`covered`），
 * 落在所有 `allowed` 框外面的有几个（`outside`）。
 */
function changes(page, before, after, area, targets, allowed) {
  return page.evaluate(
    async ({ before, after, area, targets, allowed }) => {
      const pixels = async (base64) => {
        const bytes = Uint8Array.from(atob(base64), (c) => c.charCodeAt(0));
        const bitmap = await createImageBitmap(new Blob([bytes], { type: 'image/png' }));
        const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
        const context = canvas.getContext('2d');
        context.drawImage(bitmap, 0, 0);
        return context.getImageData(0, 0, bitmap.width, bitmap.height);
      };
      const [a, b] = [await pixels(before), await pixels(after)];
      const inside = (r, x, y) => x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height;
      const hits = targets.map(() => 0);
      let outside = 0;
      for (let y = Math.ceil(area.y); y < area.y + area.height - 1; y++) {
        for (let x = Math.ceil(area.x); x < area.x + area.width - 1; x++) {
          const i = (y * a.width + x) * 4;
          const changed = [0, 1, 2].some((k) => Math.abs(a.data[i + k] - b.data[i + k]) > 20);
          if (!changed) continue;
          targets.forEach((r, k) => {
            if (inside(r, x + 0.5, y + 0.5)) hits[k]++;
          });
          if (!allowed.some((r) => inside(r, x + 0.5, y + 0.5))) outside++;
        }
      }
      return { covered: targets.map((r, k) => hits[k] / (r.width * r.height)), outside };
    },
    {
      before: before.toString('base64'),
      after: after.toString('base64'),
      area,
      targets,
      allowed,
    },
  );
}

function highlightOf(page) {
  return page.evaluate(() => {
    const state = window.__magpdf.store.getState();
    return state.documents[state.activeDocumentId].ocrHighlight ?? null;
  });
}

/** 换一档界面灰度，等画布画完。 */
async function useTheme(page, theme) {
  await page.evaluate((name) => window.__magpdf.store.getState().previewTheme(name), theme);
  await canvasIdle(page);
}

// ---------- 画扫描页 ----------

const blank = join(work, '空白.pdf');
writeFileSync(blank, samplePdf());
const painter = await launchApp(appBin, [blank]);
let drawn;
let painterBrowser;
try {
  const connection = await connect(painter.port);
  painterBrowser = connection.browser;
  await tilesSettled(connection.page, 1);
  drawn = await connection.page.evaluate(drawScan, {
    image: IMAGE,
    paragraph: PARAGRAPH,
    table: TABLE,
    stamp: STAMP,
  });
  requestWindowClose(painter.app.pid);
  await waitFor('测试窗口退出', () => !isRunning(painter.app.pid), 10_000);
} finally {
  await painterBrowser?.close().catch(() => undefined);
  if (isRunning(painter.app.pid)) painter.app.kill();
  await cleanUp(painter.scratch);
}
const scan = join(work, '托运单扫描件.pdf');
writeFileSync(scan, scanPdf(Buffer.from(drawn.jpeg, 'base64')));
const { boxes } = drawn;

// ---------- 识别面板 ----------

const { app, port, scratch } = await launchApp(appBin, [scan]);
let browser;
try {
  const connection = await connect(port);
  browser = connection.browser;
  const { page } = connection;
  page.setDefaultTimeout(15_000);
  await tilesSettled(page, 1);
  await fakeClipboard(page);

  const result = await waitFor(
    '自动识别完',
    () =>
      page.evaluate(() => {
        const state = window.__magpdf.store.getState();
        const ocr = state.documents[state.activeDocumentId]?.ocr?.[0];
        return ocr && ocr.status !== 'running' ? ocr : null;
      }),
    90_000,
    100,
  );
  assert.equal(result.status, 'done', JSON.stringify(result));
  console.log(
    `识别：${result.lines.length} 行，${result.blocks.length} 块，${result.stamps.length} 个印章，` +
      `${result.elapsedMs} ms`,
  );
  console.log(result.lines.map((line) => line.text).join(' | '));

  await viewPageAt(page, 0.8, { x: 297, y: 325 });
  await page.keyboard.press('Control+F');
  const panel = page.locator('.mg-ocr-panel');
  const find = panel.locator('.mg-ocr-find input');
  await waitFor(
    '查找框拿到焦点',
    () => find.evaluate((el) => el === document.activeElement),
    5_000,
  );
  // 每一行恰好列一次
  assert.equal(await panel.locator('.mg-ocr-line').count(), result.lines.length);

  // 【版面】段落、表格、印章
  const table = result.blocks.find((block) => block.kind === 'table');
  assert.ok(table, '【版面】要认出表格');
  assert.deepEqual([table.rows, table.columns], [5, 4], '【版面】表格 5 行 4 列');
  assert.ok(
    result.blocks.some((block) => block.kind === 'paragraph' && JOINED.test(squeezed(block.text))),
    '【版面】两行接成一段',
  );
  assert.deepEqual(
    result.stamps.map((stamp) => [stamp.shape, stamp.ink]),
    [['round', 'red']],
    '【版面】认出红色圆章',
  );

  // 【版面】查跨行的词：两处（段里跨行的一处、表头一处），页面上标出来的正是那几个字
  await parkMouse(page);
  const before = await page.screenshot({ scale: 'css' });
  await page.keyboard.type('重量');
  await canvasIdle(page);
  await waitFor(
    '查找数到两处',
    async () => (await panel.locator('.mg-ocr-find-count').textContent()) === '1/2',
    5_000,
  );
  const after = await page.screenshot({ scale: 'css' });
  const area = await pageRectOnScreen(page);
  const glyphs = [boxes.last, boxes.first, boxes.header];
  const targets = await Promise.all(glyphs.map((box) => onScreen(page, box)));
  const allowed = await Promise.all(glyphs.map((box) => onScreen(page, box, 24)));
  const marked = await changes(page, before, after, area, targets, allowed);
  console.log(
    `标出来的：三个字框各盖住 ${marked.covered.map((c) => c.toFixed(2)).join('、')}，` +
      `框外变了 ${marked.outside} 像素`,
  );
  for (const covered of marked.covered) assert.ok(covered > 0.5, '【版面】要标在那几个字上');
  assert.ok(marked.outside < 40, '【版面】别的字不标');
  assert.equal(await panel.locator('.mg-ocr-line.mg-on').count(), 2, '【版面】跨行的一处在两行上');
  await page.screenshot({ path: join(shots, 'ocr-layout-find.png') });
  await page.keyboard.press('Enter');
  assert.equal(await panel.locator('.mg-ocr-find-count').textContent(), '2/2');
  assert.match(await panel.locator('.mg-ocr-line.mg-on .mg-ocr-line-label').textContent(), /重量/);
  await page.keyboard.press('Escape');
  assert.equal(await highlightOf(page), null, 'Esc 清空查找框，高亮也去掉');

  // 复制本页文字：按面板里的先后，每一行恰好一次
  await panel.getByRole('button', { name: '复制本页文字', exact: true }).click();
  await waitFor(
    '状态栏说复制了本页',
    () =>
      page.evaluate(
        () => window.__magpdf.store.getState().statusMessage?.text === '已复制本页文字',
      ),
    5_000,
  );
  const whole = await clipboardText(page);
  const listed = await panel.locator('.mg-ocr-line-label').allTextContents();
  assert.equal(squeezed(whole), squeezed(listed.join('')));
  // 【版面】一段一行，表格一行一行、制表符分开，印章里的字在最后
  const rows = whole.split('\n');
  assert.ok(
    rows.some((row) => squeezed(row).startsWith('本单') && JOINED.test(squeezed(row))),
    `【版面】段落接成一行：\n${whole}`,
  );
  assert.ok(
    rows.some((row) => row.split('\t').map(squeezed).join(',') === '序号,品名,件数,重量'),
    `【版面】表格按格子用制表符分开：\n${whole}`,
  );
  assert.match(squeezed(rows.at(-1)), /章$|公司/, `【版面】印章里的字在最后：\n${whole}`);

  // 【版面】复制表格
  await panel.getByRole('button', { name: '复制表格', exact: true }).click();
  await waitFor(
    '状态栏说复制了表格',
    () =>
      page.evaluate(
        () => window.__magpdf.store.getState().statusMessage?.text === '已复制表格（5 行 × 4 列）',
      ),
    5_000,
  );
  const copied = await clipboardText(page);
  assert.deepEqual(
    copied.split('\n').map((row) => row.split('\t').map(squeezed)),
    TABLE_CELLS,
    `【版面】表格的格子：\n${copied}`,
  );
  await panel.getByRole('button', { name: '表格（5 行 × 4 列）', exact: true }).click();
  assert.equal((await highlightOf(page)).focus.kind, 'table');

  // 【版面】印章：点标题在页面上标出来
  const stampTitle = panel.getByRole('button', { name: '印章（圆形，红色）', exact: true });
  await page.evaluate(() => {
    const state = window.__magpdf.store.getState();
    state.setOcrHighlight(state.activeDocumentId, null);
  });
  await canvasIdle(page);
  await viewPageAt(page, 0.8, { x: 297, y: 450 });
  await parkMouse(page);
  const plain = await page.screenshot({ scale: 'css' });
  await stampTitle.scrollIntoViewIfNeeded();
  await stampTitle.click();
  assert.equal((await highlightOf(page)).focus.kind, 'stamp');
  await canvasIdle(page);
  await parkMouse(page);
  const outlined = await page.screenshot({ scale: 'css' });
  const circle = {
    x: STAMP.x - STAMP.r - 6,
    y: STAMP.y - STAMP.r - 6,
    width: 2 * STAMP.r + 12,
    height: 2 * STAMP.r + 12,
  };
  const around = await changes(
    page,
    plain,
    outlined,
    await pageRectOnScreen(page),
    [await onScreen(page, circle)],
    [await onScreen(page, circle, 40)],
  );
  assert.ok(
    around.covered[0] > 0.2 && around.outside < 40,
    `印章标在章上：${JSON.stringify(around)}`,
  );
  await page.screenshot({ path: join(shots, 'ocr-layout-stamp.png') });

  // 【版面】「提取…」：印章库和提取印章对话框，来源是这一页，框在章上，颜色选红
  const extract = panel.getByRole('button', { name: '提取…', exact: true });
  await extract.click();
  const dialog = page.locator('.mg-extract-dialog');
  await dialog.waitFor();
  assert.equal(
    await dialog.getByRole('radio', { name: '当前文档的页面' }).isChecked(),
    true,
    '来源是当前文档的页面',
  );
  assert.equal(await dialog.getByRole('radio', { name: '红', exact: true }).isChecked(), true);
  const placed = await dialog.locator('.mg-extract-box').evaluate((el) => ({
    left: parseFloat(el.style.left) / 100,
    top: parseFloat(el.style.top) / 100,
    right: (parseFloat(el.style.left) + parseFloat(el.style.width)) / 100,
    bottom: (parseFloat(el.style.top) + parseFloat(el.style.height)) / 100,
  }));
  const ratio = (value, size) => value / size;
  const reach = 0.25 * 2 * STAMP.r;
  for (const [side, edge, size, sign] of [
    ['left', STAMP.x - STAMP.r, IMAGE.width, -1],
    ['top', STAMP.y - STAMP.r, IMAGE.height, -1],
    ['right', STAMP.x + STAMP.r, IMAGE.width, 1],
    ['bottom', STAMP.y + STAMP.r, IMAGE.height, 1],
  ]) {
    const extra = (placed[side] - ratio(edge, size)) * sign;
    assert.ok(extra > 0 && extra < ratio(reach, size), `框的 ${side} 边比章稍大：${extra}`);
  }
  await waitFor(
    '预览出来',
    () => dialog.evaluate((el) => /提取结果 \d+ × \d+ 像素/.test(el.textContent)),
    20_000,
  );
  await page.screenshot({ path: join(shots, 'ocr-layout-extract.png') });
  await dialog.getByRole('button', { name: '存入印章库', exact: true }).click();
  await dialog.waitFor({ state: 'detached' });
  const library = page.locator('.mg-stamp-library');
  await library.getByText('提取的印章').first().waitFor();
  await library.locator('.mg-dialog-close').click();
  await library.waitFor({ state: 'detached' });
  assert.equal(
    await extract.evaluate((el) => el === document.activeElement),
    true,
    '关掉印章库，焦点回到「提取…」',
  );
  assert.equal(
    await page.evaluate(() => {
      const state = window.__magpdf.store.getState();
      return state.documents[state.activeDocumentId].snapshot.dirty;
    }),
    false,
    '提取印章不改文档',
  );

  // 两档界面灰度的面板：悬停在段落第一行上露出「复制整段」，给一行标上把握不大的字看点线
  await page.evaluate(() => {
    const store = window.__magpdf.store;
    const id = store.getState().activeDocumentId;
    const ocr = store.getState().documents[id].ocr[0];
    const at = ocr.lines.findIndex((line) => Array.from(line.text).length > 6);
    store.getState().setOcrPage(id, 0, {
      ...ocr,
      lines: ocr.lines.map((line, i) => (i === at ? { ...line, lowChars: [1, 2, 4] } : line)),
    });
  });
  await panel.locator('.mg-ocr-low-char').first().waitFor();
  await panel.locator('.mg-ocr-lines').evaluate((el) => (el.scrollTop = 0));
  for (const theme of ['dark-4', 'dark-1']) {
    await useTheme(page, theme);
    // 焦点也放在这一行上：只靠鼠标悬停的话，实体鼠标一动按钮就藏起来了
    await panel.locator('.mg-ocr-paragraph .mg-ocr-line-text').first().focus();
    await panel.locator('.mg-ocr-paragraph .mg-ocr-line').first().hover();
    await panel.getByRole('button', { name: '复制整段', exact: true }).waitFor();
    await panel.screenshot({ path: join(shots, `ocr-layout-panel-${theme}.png`) });
    await page.screenshot({ path: join(shots, `ocr-layout-window-${theme}.png`) });
  }
  await panel.locator('.mg-ocr-paragraph .mg-ocr-line-text').first().focus();
  await panel.getByRole('button', { name: '复制整段', exact: true }).click();
  assert.match(squeezed(await clipboardText(page)), JOINED, '【版面】复制整段是接好的两行');
  // 键盘也走得到「复制整段」：Tab 不会被拿去收起面板
  await panel.locator('.mg-ocr-paragraph .mg-ocr-line-text').first().focus();
  await page.keyboard.press('Tab');
  assert.equal(
    await page.evaluate(() => document.activeElement?.textContent),
    '复制整段',
    '【版面】Tab 走到「复制整段」',
  );

  requestWindowClose(app.pid);
  await waitFor('测试窗口退出', () => !isRunning(app.pid), 10_000);
  console.log('识别版面：通过');
} finally {
  await browser?.close().catch(() => undefined);
  if (isRunning(app.pid)) app.kill();
  await cleanUp(scratch);
  // 中文名字的文件一个一个删（Node 24 在 Windows 上递归删这种名字有时会崩）
  for (const name of readdirSync(work)) unlinkSync(join(work, name));
  rmdirSync(work);
}
