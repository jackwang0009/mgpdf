/**
 * 识别文字（方案 6.2）：「文字 → 识别当前页文字」打开识别面板并识别第 1 页；再识别一次取自识别缓存，
 * 「清空识别缓存」删掉它；面板按版面列出识别出的行；
 * Ctrl+F 把光标放进查找框，命中的字记成查找高亮；「复制本页文字」把整页文字写进剪贴板（换成页面里的假剪贴板）；
 * 「写入文字层」把识别结果写成看不见的文字层，Ctrl+S 存回文件，文件里有带 `/Role (OCRText)` 的文字层。
 * 后台自动识别（方案 6.2 第 5 步）：把第 1 页放大截图，做成一份两页的“扫描件”再打开，不用点，两页都识别出来，
 * 文档也不算已修改；Ctrl+S 时两页的文字层自动写进文件。
 * 要先有本机的 OCR 模型（`models/fetch-models.ps1`）。
 */
import assert from 'node:assert/strict';
import { copyFileSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { inflateSync } from 'node:zlib';
import {
  cleanUp,
  connect,
  fakeClipboard,
  isRunning,
  launchApp,
  pageRectOnScreen,
  repo,
  requestWindowClose,
  tilesSettled,
  waitFor,
} from './harness.mjs';

const appBin = resolve(
  process.env.MAGPDF_DESKTOP_BIN ?? join(repo, 'target/release/magpdf-desktop.exe'),
);
// 要存回文件，先复制一份
const work = mkdtempSync(join(tmpdir(), 'magpdf-ocr-e2e-'));
const sample = join(work, '提单.pdf');
copyFileSync(join(repo, 'tests/corpus/synthetic/freight-bl-composite.pdf'), sample);

/** 文件里所有流的内容（压缩过的解开），拼成一个 latin1 字符串。 */
function streamText(bytes) {
  const text = bytes.toString('latin1');
  const parts = [];
  const pattern = /stream\r?\n/g;
  let match;
  while ((match = pattern.exec(text))) {
    const start = match.index + match[0].length;
    const end = text.indexOf('endstream', start);
    if (end < 0) break;
    const raw = bytes.subarray(start, end);
    try {
      parts.push(inflateSync(raw).toString('latin1'));
    } catch {
      parts.push(raw.toString('latin1'));
    }
    pattern.lastIndex = end + 'endstream'.length;
  }
  return parts.join('\n');
}

/** JPEG 的像素宽高（读第一个 SOF 段）。 */
function jpegSize(bytes) {
  let at = 2;
  while (at + 9 < bytes.length) {
    if (bytes[at] !== 0xff) throw new Error(`JPEG 第 ${at} 字节不是段标记`);
    const marker = bytes[at + 1];
    if (marker >= 0xc0 && marker <= 0xc3) {
      return { width: bytes.readUInt16BE(at + 7), height: bytes.readUInt16BE(at + 5) };
    }
    at += 2 + bytes.readUInt16BE(at + 2);
  }
  throw new Error('JPEG 里没有 SOF 段');
}

/** 一份每页只有一张整页 JPEG 的 PDF，就像扫描仪出来的：没有文字。 */
function scanPdf(jpeg, widthPt, heightPt, pageCount) {
  const { width, height } = jpegSize(jpeg);
  const chunks = [];
  const offsets = [];
  let length = 0;
  const push = (data) => {
    const bytes = typeof data === 'string' ? Buffer.from(data, 'latin1') : data;
    chunks.push(bytes);
    length += bytes.length;
  };
  const object = (id, dictionary, stream) => {
    offsets[id] = length;
    if (!stream) {
      push(`${id} 0 obj\n${dictionary}\nendobj\n`);
      return;
    }
    push(`${id} 0 obj\n${dictionary}\nstream\n`);
    push(stream);
    push('\nendstream\nendobj\n');
  };
  const w = widthPt.toFixed(2);
  const h = heightPt.toFixed(2);
  const pageIds = Array.from({ length: pageCount }, (_, index) => 4 + index * 2);
  push('%PDF-1.7\n%\xe2\xe3\xcf\xd3\n');
  object(1, '<< /Type /Catalog /Pages 2 0 R >>');
  object(
    2,
    `<< /Type /Pages /Kids [${pageIds.map((id) => `${id} 0 R`).join(' ')}] /Count ${pageCount} >>`,
  );
  object(
    3,
    `<< /Type /XObject /Subtype /Image /Width ${width} /Height ${height} /ColorSpace /DeviceRGB ` +
      `/BitsPerComponent 8 /Filter /DCTDecode /Length ${jpeg.length} >>`,
    jpeg,
  );
  const content = Buffer.from(`q ${w} 0 0 ${h} 0 0 cm /Im0 Do Q`, 'latin1');
  for (const id of pageIds) {
    object(
      id,
      `<< /Type /Page /Parent 2 0 R /MediaBox [0 0 ${w} ${h}] ` +
        `/Resources << /XObject << /Im0 3 0 R >> >> /Contents ${id + 1} 0 R >>`,
    );
    object(id + 1, `<< /Length ${content.length} >>`, content);
  }
  const xref = length;
  const size = offsets.length;
  push(`xref\n0 ${size}\n0000000000 65535 f \n`);
  for (let id = 1; id < size; id++) push(`${String(offsets[id]).padStart(10, '0')} 00000 n \n`);
  push(`trailer\n<< /Size ${size} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`);
  return Buffer.concat(chunks);
}

/** 第 1 页放大到 200% 后截图（只截画布里看得见的那一块），连同那一块在页面上的大小（pt）。 */
async function capturePage(page) {
  const before = await page.evaluate(() => window.__magpdf.controller().scheduler.stats.completed);
  await page.evaluate(() => {
    const controller = window.__magpdf.controller();
    const rect = controller.pageLayout.pageRect(0);
    controller.setView({ zoom: 2, x: rect.x, y: rect.y });
  });
  await tilesSettled(page, before + 1);
  const clip = await pageRectOnScreen(page);
  const jpeg = await page.screenshot({
    type: 'jpeg',
    quality: 92,
    clip: { x: clip.x, y: clip.y, width: clip.width, height: clip.height },
  });
  const scale = (clip.zoom * 96) / 72;
  return { jpeg, widthPt: clip.width / scale, heightPt: clip.height / scale };
}

/** 假剪贴板里的纯文字。 */
function clipboardText(page) {
  return page.evaluate(async () => {
    const [item] = await navigator.clipboard.read();
    return item ? (await item.getType('text/plain')).text() : '';
  });
}

/** 去掉空白：一段里几行接起来时补不补空格、表格的格子之间是制表符，都不算差别。 */
const squeezed = (text) => text.replace(/\s/g, '');

/** 活动文档第 `index` 页的识别状态。 */
function ocrPage(page, index) {
  return page.evaluate((at) => {
    const state = window.__magpdf.store.getState();
    return state.documents[state.activeDocumentId]?.ocr?.[at] ?? null;
  }, index);
}

const { app, port, scratch } = await launchApp(appBin, [sample]);
let browser;
let shot;
try {
  const connection = await connect(port);
  browser = connection.browser;
  const { page } = connection;
  await tilesSettled(page, 1);
  await fakeClipboard(page);

  await page.getByRole('button', { name: '文字', exact: true }).click();
  await page.getByRole('menuitem', { name: '识别当前页文字' }).click();
  const panel = page.locator('.mg-ocr-panel');
  await panel.waitFor();
  const started = Date.now();
  const result = await waitFor(
    '第 1 页识别完',
    async () => {
      const state = await ocrPage(page, 0);
      return state && state.status !== 'running' ? state : null;
    },
    60_000,
    100,
  );
  assert.equal(result.status, 'done', JSON.stringify(result));
  const texts = result.lines.map((line) => line.text);
  console.log(
    `识别第 1 页：${texts.length} 行，界面记的用时 ${result.elapsedMs} ms（等待 ${Date.now() - started} ms）`,
  );
  assert.ok(
    texts.some((text) => /BILL\s*OF\s*LADING/i.test(text)),
    `没有认出标题：\n${texts.join('\n')}`,
  );
  assert.equal(await panel.locator('.mg-ocr-line').count(), texts.length);
  assert.match(
    await panel.locator('.mg-ocr-status').textContent(),
    new RegExp(`第 1 页识别出 ${texts.length} 行`),
  );
  assert.equal(result.cached, false, '头一次识别不会取自缓存');

  // 再识别一次：这一页的样子没变，结果取自识别缓存，行一样；清空识别缓存，状态栏说删了一条
  await panel.getByRole('button', { name: '识别当前页', exact: true }).click();
  const again = await waitFor(
    '第 1 页再识别一次，取自识别缓存',
    async () => {
      const state = await ocrPage(page, 0);
      return state?.status === 'done' && state.cached ? state : null;
    },
    30_000,
    50,
  );
  assert.deepEqual(
    again.lines.map((line) => line.text),
    texts,
  );
  assert.equal(
    await panel.locator('.mg-ocr-status').textContent(),
    `第 1 页识别出 ${texts.length} 行（取自识别缓存）`,
  );
  console.log(`再识别第 1 页：取自识别缓存，界面记的用时 ${again.elapsedMs} ms`);
  await panel.getByRole('button', { name: '清空识别缓存', exact: true }).click();
  const cleared = await waitFor(
    '状态栏说清空了识别缓存',
    () =>
      page.evaluate(() => {
        const text = window.__magpdf.store.getState().statusMessage?.text ?? '';
        return text.startsWith('已清空识别缓存') ? text : null;
      }),
    5_000,
  );
  assert.match(cleared, /^已清空识别缓存：1 条识别结果，\d+ KB$/);
  await page.evaluate(() => window.__magpdf.store.getState().setStatusMessage(null));

  // Ctrl+F：光标进查找框，输入的词命中标题那一行
  await page.keyboard.press('Control+F');
  const find = panel.locator('.mg-ocr-find input');
  await waitFor(
    '查找框拿到焦点',
    () => find.evaluate((el) => el === document.activeElement),
    5_000,
  );
  await page.keyboard.type('lading');
  const highlight = await page.evaluate(() => {
    const state = window.__magpdf.store.getState();
    return state.documents[state.activeDocumentId].ocrHighlight;
  });
  assert.equal(highlight?.query, 'lading');
  assert.equal(highlight.focus?.kind, 'match', '有命中就要有当前那一处');
  assert.match(
    await panel.locator('.mg-ocr-line.mg-on .mg-ocr-line-label').first().textContent(),
    /lading/i,
  );
  assert.match(await panel.locator('.mg-ocr-find-count').textContent(), /^1\/\d+$/);
  await page.keyboard.press('Escape');
  assert.equal(
    await page.evaluate(() => {
      const state = window.__magpdf.store.getState();
      return state.documents[state.activeDocumentId].ocrHighlight ?? null;
    }),
    null,
    'Esc 清空查找框，高亮也去掉',
  );

  // 复制本页文字：照版面的先后，每一行恰好一次，状态栏说复制了本页
  await panel.getByRole('button', { name: '复制本页文字', exact: true }).click();
  const message = await waitFor(
    '状态栏说复制的结果',
    () => page.evaluate(() => window.__magpdf.store.getState().statusMessage?.text ?? null),
    5_000,
  );
  assert.equal(message, '已复制本页文字');
  const listed = await panel.locator('.mg-ocr-line-label').allTextContents();
  assert.equal(listed.length, texts.length);
  assert.equal(squeezed(await clipboardText(page)), squeezed(listed.join('')));
  for (const text of texts) {
    assert.ok(squeezed(listed.join('\n')).includes(squeezed(text)), `面板里少了：${text}`);
  }

  // 写入文字层：一步修改，文档变成已修改；这一页多了一个看不见的文字层对象，识别结果不算过时
  await panel.getByRole('button', { name: '写入文字层', exact: true }).click();
  await waitFor(
    '状态栏说写好了',
    () =>
      page.evaluate(
        () =>
          window.__magpdf.store.getState().statusMessage?.text ===
          '第 1 页已写入文字层，保存后生效',
      ),
    10_000,
  );
  const layer = await waitFor(
    '页面对象里有文字层',
    () =>
      page.evaluate(() => {
        const state = window.__magpdf.store.getState();
        const doc = state.documents[state.activeDocumentId];
        return doc.snapshot.pages[0].objects.find((object) => object.ocrText) ?? null;
      }),
    10_000,
  );
  assert.equal(layer.name, '识别文字层');
  assert.equal(layer.pickable, false, '文字层点不中');
  assert.equal((await ocrPage(page, 0)).stale, false, '写文字层不让识别结果过时');
  await panel.getByRole('button', { name: '更新文字层', exact: true }).waitFor();

  // Ctrl+S 存回去：先让焦点离开面板（点一下标尺交汇处，那里没有对象）
  const corner = await page.evaluate(() => {
    const rect = window.__magpdf.controller().container.getBoundingClientRect();
    return { x: rect.left + 6, y: rect.top + 6 };
  });
  await page.mouse.click(corner.x, corner.y);
  await page.keyboard.press('Control+s');
  await waitFor(
    '状态栏写“已保存”',
    () =>
      page.evaluate(
        () => window.__magpdf.store.getState().statusMessage?.text === '已保存“提单.pdf”',
      ),
    10_000,
  );
  const streams = streamText(readFileSync(sample));
  assert.match(streams, /\/MagPDF\s*<<[^>]*\/Role\s*\(OCRText\)/, '页面内容里有文字层的标记');
  assert.match(streams, /\b3 Tr\b/, '文字层是看不见的文字');

  // 截一张第 1 页的图，下面做成扫描件
  shot = await capturePage(page);

  requestWindowClose(app.pid);
  await waitFor('测试窗口退出', () => !isRunning(app.pid), 10_000);
  console.log('识别文字：通过');
} finally {
  await browser?.close().catch(() => undefined);
  if (isRunning(app.pid)) app.kill();
  await cleanUp(scratch);
}

// 后台自动识别：两页都是同一张截图，打开就开始识别，不用点
const scan = join(work, '扫描件.pdf');
writeFileSync(scan, scanPdf(shot.jpeg, shot.widthPt, shot.heightPt, 2));
const second = await launchApp(appBin, [scan]);
let secondBrowser;
try {
  const connection = await connect(second.port);
  secondBrowser = connection.browser;
  const { page } = connection;
  const started = Date.now();
  const recognized = await waitFor(
    '两页都自动识别完',
    () =>
      page.evaluate(() => {
        // 页面的脚本可能还没跑起来
        const state = window.__magpdf?.store.getState();
        if (!state) return null;
        const doc = state.documents[state.activeDocumentId];
        const pages = [0, 1].map((index) => doc?.ocr?.[index]);
        const finished = pages.every((p) => p && p.status !== 'running');
        return doc?.ocrAuto?.checked && finished
          ? { auto: doc.ocrAuto, pages, dirty: doc.snapshot.dirty }
          : null;
      }),
    90_000,
    100,
  );
  assert.deepEqual(recognized.auto.scanPages, [0, 1], '两页都认成扫描页');
  for (const [index, state] of recognized.pages.entries()) {
    assert.equal(state.status, 'done', `第 ${index + 1} 页：${JSON.stringify(state)}`);
    assert.ok(
      state.lines.some((line) => /BILL\s*OF\s*LADING/i.test(line.text)),
      `第 ${index + 1} 页没有认出标题：\n${state.lines.map((line) => line.text).join('\n')}`,
    );
  }
  assert.equal(recognized.dirty, false, '自动识别不改文档');
  console.log(
    `自动识别两页扫描件：${recognized.pages.map((p) => p.lines.length).join('、')} 行，` +
      `打开到识别完 ${Date.now() - started} ms`,
  );

  // 保存时自动写入文字层：Ctrl+S 存回去，两页扫描页一起写成一步，存进文件；识别结果不算过时
  const corner = await page.evaluate(() => {
    const rect = window.__magpdf.controller().container.getBoundingClientRect();
    return { x: rect.left + 6, y: rect.top + 6 };
  });
  await page.mouse.click(corner.x, corner.y);
  await page.keyboard.press('Control+s');
  const savedMessage = await waitFor(
    '状态栏说保存了',
    () =>
      page.evaluate(() => {
        const text = window.__magpdf.store.getState().statusMessage?.text ?? '';
        return text.startsWith('已保存') ? text : null;
      }),
    15_000,
  );
  assert.equal(savedMessage, '已保存“扫描件.pdf”，2 页扫描页写入了识别文字层');
  const layers = streamText(readFileSync(scan)).match(/\/Role\s*\(OCRText\)/g) ?? [];
  assert.equal(layers.length, 2, '两页都写进了文字层');
  const after = await page.evaluate(() => {
    const state = window.__magpdf.store.getState();
    const doc = state.documents[state.activeDocumentId];
    return { dirty: doc.snapshot.dirty, stale: [0, 1].map((index) => doc.ocr[index].stale) };
  });
  assert.deepEqual(after, { dirty: false, stale: [false, false] });
  console.log('保存时写入文字层：通过');

  requestWindowClose(second.app.pid);
  await waitFor('测试窗口退出', () => !isRunning(second.app.pid), 10_000);
  console.log('自动识别：通过');
} finally {
  await secondBrowser?.close().catch(() => undefined);
  if (isRunning(second.app.pid)) second.app.kill();
  await cleanUp(second.scratch);
  rmSync(work, { recursive: true, force: true });
}
