/**
 * 内置字体（《方案》5.4，《用户手册》“修改文字”一节）在界面上的样子：在真的桌面程序里，把字体下拉、编辑框、主进程的
 * `builtin_font`、引擎的 `font.system` 连起来跑一遍。
 *
 * 分三次起程序：
 *   A 空白文档：`builtin_font` 只给字体清单里的文件 → 字体下拉列出内置字体（排在有汉字的系统字体后面、标“内置”、
 *     搜“内置”也列出）→ 字体文件压住不给，选“MagPDF 楷体”新建文字：编辑框先用后备字体；写字、放光标、输入法开始选字，
 *     再放行：框换上楷体、重新量大小，字、光标、焦点、选字都不动 → 提交，页面上是楷体 → 下拉里用自己的字样、四档灰度
 *     各截一张 → 黑体加粗用粗体文件 → 存盘
 *   B 重开存好的文件：内置字体还在 → 字体压着时双击黑体的组件，放行以后基线和字体早就装好时一样，和页面上的字对得上
 *     → 楷体组件的编辑框在四档灰度下各截一张
 *   C 原有文字换成内置字体后单行改字：字体压着时点开，放行以后单行框换上内置字体（粗体用粗体文件），字和光标不动
 *
 * 没有内置字体文件（`assets\fonts` 里没有，先跑 scripts\build-fonts.ps1）时说明原因、跳过。
 *
 * 先构建发布版（步骤见 smoke.mjs 开头），再运行：
 *   node apps/desktop/e2e/builtin-fonts.mjs
 *
 * 环境变量：
 *   MAGPDF_DESKTOP_BIN   被测的可执行文件，默认 target/release/magpdf-desktop.exe；引擎要在同一个目录
 *   MAGPDF_E2E_ONLY      只跑哪几次（字母，逗号隔开，如 A,B），调试脚本用；平常不设。B 要用 A 存的文件
 *
 * 结果打印成一行 JSON，截图存到 tests/out/e2e/builtin-fonts-*.png。测试窗口不抢焦点，不动真实的鼠标键盘，不碰系统剪贴板。
 */
import assert from 'node:assert/strict';
import {
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from 'node:fs';
import { tmpdir } from 'node:os';
import { basename, dirname, join, resolve } from 'node:path';
import {
  analyzeShot,
  canvasIdle,
  cleanUp,
  connect,
  editSettled,
  engineDoc,
  engineRequest,
  isRunning,
  launchApp,
  pageToScreen,
  parkMouse,
  repo,
  samplePdf,
  sleep,
  tilesSettled,
  viewPageAt,
  waitFor,
} from './harness.mjs';

const appBin = resolve(
  process.env.MAGPDF_DESKTOP_BIN ?? join(repo, 'target/release/magpdf-desktop.exe'),
);

/** 和程序一样找内置字体目录（主进程 `builtin_fonts.rs` 的 `fonts_dir`）。 */
function fontsDir(bin) {
  const has = (dir) => (existsSync(join(dir, 'manifest.json')) ? dir : null);
  const beside = has(join(dirname(bin), 'fonts'));
  if (beside) return beside;
  for (let dir = dirname(bin); dir !== dirname(dir); dir = dirname(dir)) {
    if (basename(dir).toLowerCase() !== 'target') continue;
    const found = has(join(dirname(dir), 'assets', 'fonts'));
    if (found) return found;
  }
  return null;
}

/** 清单里的字体文件都在、大小对得上时返回各个文件的大小；不然返回跳过的原因。 */
function builtinFiles() {
  const dir = fontsDir(appBin);
  if (!dir) return { skip: '程序旁边和 assets\\fonts 里都没有 manifest.json' };
  const manifest = JSON.parse(readFileSync(join(dir, 'manifest.json'), 'utf8'));
  const sizes = {};
  for (const font of manifest.fonts) {
    const path = join(dir, font.file);
    if (!existsSync(path) || statSync(path).size !== font.size) {
      return { skip: `${path} 没有或者大小对不上（先跑 scripts\\build-fonts.ps1）` };
    }
    sizes[font.file] = font.size;
  }
  return { sizes };
}

const builtin = builtinFiles();
if (builtin.skip) {
  console.log(`跳过：没有内置字体文件。${builtin.skip}`);
  process.exit(0);
}

const shots = join(repo, 'tests/out/e2e');
mkdirSync(shots, { recursive: true });
const work = mkdtempSync(join(tmpdir(), 'magpdf-builtin-fonts-e2e-'));
const only = (process.env.MAGPDF_E2E_ONLY ?? '').split(',').filter(Boolean);

const SONG = 'MagPDF 宋体';
const KAI = 'MagPDF 楷体';
const HEI = 'MagPDF 黑体';
const FANGSONG = '朱雀仿宋（预览测试版）';
const BOX = 'textarea.mg-canvas-text-edit.mg-canvas-text-box';
const LINE = 'input.mg-canvas-text-edit';
const CHAR = '.mg-character-panel';
const THEMES = ['dark-1', 'dark-2', 'dark-3', 'dark-4'];

const summary = { steps: {}, observed: {} };
/** 程序的行为和期望不一致 */
const findings = [];
/** 脚本自己的步骤没走完 */
const failures = [];

function observe(key, value) {
  summary.observed[key] = value;
}

/** 期望 `ok`；不成立就记一条发现的问题，不中断。 */
function expectThat(step, ok, expected, observed) {
  if (ok) return true;
  findings.push({ step, expected, observed });
  console.log(`发现的问题 [${step}]：期望 ${expected}；实际 ${JSON.stringify(observed)}`);
  return false;
}

/** 跑一个步骤：出错记进“步骤失败”，截一张图，接着往下走。 */
async function step(name, page, body) {
  const started = Date.now();
  try {
    await body();
  } catch (error) {
    const message = String(error?.message ?? error)
      .split('\n')
      .slice(0, 6)
      .join(' | ');
    failures.push({ step: name, error: message });
    console.log(`步骤失败 [${name}]：${message}`);
    await page
      .screenshot({ path: join(shots, `builtin-fonts-failure-${name.split(' ')[0]}.png`) })
      .catch(() => undefined);
    await page.keyboard.press('Escape').catch(() => undefined);
  }
  summary.steps[name] = Number(((Date.now() - started) / 1000).toFixed(1));
}

async function start(files, options = {}) {
  const launched = await launchApp(appBin, files, options);
  const { browser, page } = await connect(launched.port);
  const problems = [];
  page.on('pageerror', (error) => problems.push(`页面里抛了异常：${error.message}`));
  await waitFor('界面起来了', () => page.evaluate(() => Boolean(window.__magpdf?.store)), 30_000);
  return { ...launched, browser, page, problems };
}

async function stop({ app, browser, scratch, problems }, label) {
  expectThat(label, problems.length === 0, '页面里没有异常', problems);
  await browser?.close().catch(() => undefined);
  if (isRunning(app.pid)) app.kill();
  await sleep(500);
  await cleanUp(scratch);
}

/**
 * 截住界面向主进程要字体文件的请求（`builtin_font`）：记下要了哪些；`__holdFonts` 之后压着不发，`__releaseFonts`
 * 才放行。Tauri 的 `invoke` 底下走 `fetch('http://ipc.localhost/<命令>')`，在那里截。
 */
function watchFontRequests(page) {
  return page.evaluate(() => {
    const real = window.fetch;
    const waiting = [];
    let held = false;
    const calls = (window.__fontRequests = []);
    window.__holdFonts = () => {
      held = true;
    };
    window.__releaseFonts = () => {
      held = false;
      for (const go of waiting.splice(0)) go();
    };
    window.fetch = function (input, init) {
      const url = typeof input === 'string' ? input : (input?.url ?? String(input));
      if (!/^(?:https?:\/\/ipc\.localhost|ipc:\/\/localhost)\/builtin_font(\?|$)/.test(url)) {
        return real.call(this, input, init);
      }
      calls.push(JSON.parse(init.body).file);
      if (!held) return real.call(this, input, init);
      return new Promise((done, fail) => {
        waiting.push(() => real.call(window, input, init).then(done, fail));
      });
    };
  });
}

const requests = (page) => page.evaluate(() => window.__fontRequests.slice());

/** `document.fonts` 里装着的字体。 */
const faces = (page) =>
  page.evaluate(() =>
    [...document.fonts].map((face) => ({
      family: face.family.replace(/^["']|["']$/g, ''),
      weight: face.weight,
      status: face.status,
    })),
  );

const loadedFace = (page, family, weight = 'normal') =>
  waitFor(
    `${family}（${weight}）装进页面`,
    async () =>
      (await faces(page)).find(
        (face) => face.family === family && face.weight === weight && face.status === 'loaded',
      ),
    20_000,
  );

/** 页面认不认得 `family`，用它量出来的字宽和后备字体（Arial）量出来的。 */
function fontInUse(page, family) {
  return page.evaluate((family) => {
    const context = document.createElement('canvas').getContext('2d');
    const width = (font) => {
      context.font = `40px ${font}`;
      return context.measureText('Hxg 12345 abcdefg').width;
    };
    return {
      check: document.fonts.check(`40px "${family}"`),
      width: width(`"${family}", Arial`),
      fallback: width('Arial'),
    };
  }, family);
}

function uiState(page) {
  return page.evaluate(() => {
    const state = window.__magpdf.store.getState();
    const doc = state.documents[state.activeDocumentId];
    return {
      tool: state.activeTool,
      version: doc?.snapshot.version ?? null,
      dirty: doc?.snapshot.dirty ?? null,
      selection: doc?.selection ?? [],
    };
  });
}

/** 第 1 页上的文本组件。 */
function textComponents(page) {
  return page.evaluate(() => {
    const state = window.__magpdf.store.getState();
    return state.documents[state.activeDocumentId].snapshot.pages[0].objects
      .filter((object) => object.component?.kind === 'text')
      .map((object) => ({ id: object.id, bbox: object.bbox, values: object.component.values }));
  });
}

/** 引擎说第 1 页用了哪几款字体。 */
async function documentFontNames(page) {
  const { docId, pageIds } = await engineDoc(page);
  const result = await engineRequest(page, 'font.document', { docId, pageIds: [pageIds[0]] });
  return result.pages[0].fonts.map((font) => font.name);
}

async function useTool(page, tool) {
  if ((await uiState(page)).tool === tool) return;
  await page.keyboard.press(tool === 'text' ? 't' : 'v');
  await waitFor(`工具换成 ${tool}`, async () => (await uiState(page)).tool === tool, 3_000);
}

/** 换成选择工具、取消选中，鼠标挪开，等画面画完。 */
async function deselect(page) {
  await useTool(page, 'select');
  if ((await uiState(page)).selection.length > 0) await page.keyboard.press('Escape');
  await waitFor('取消选中', async () => (await uiState(page)).selection.length === 0, 3_000);
  await parkMouse(page);
  await canvasIdle(page);
}

async function clickPage(page, x, y) {
  const at = await pageToScreen(page, x, y);
  await page.mouse.click(at.x, at.y);
}

/** ASCII 一个个按键，别的整段插入（和输入法提交一段文字一样）。 */
async function typeText(page, text) {
  if (/^[\x20-\x7e]*$/.test(text)) await page.keyboard.type(text);
  else await page.keyboard.insertText(text);
}

const optionsFont = (page) =>
  page.locator('.mg-options .mg-font-picker.mg-compact button[aria-label="字体"]');
const popup = (page) => page.locator('.mg-font-popup');
const popupSearch = (page) => popup(page).locator('input[role="combobox"]');
const escapeRegExp = (text) => text.replace(/[.*+?^${}()|[\]\\]/g, '\\$&');

/** 从字体下拉里选内置字体：它那一行右边还有“内置”两个字，按名字那一块认。 */
async function pickBuiltin(page, trigger, family) {
  await trigger.click();
  await popupSearch(page).fill(family);
  const exact = new RegExp(`^${escapeRegExp(family)}$`);
  await popup(page)
    .locator('[role="option"]')
    .filter({ has: page.locator('.mg-font-option-name', { hasText: exact }) })
    .click();
  await popup(page).waitFor({ state: 'detached', timeout: 5_000 });
}

/** 下拉里现在画出来的行。 */
function popupRows(page) {
  return page.evaluate(() =>
    [...document.querySelectorAll('.mg-font-popup [role="option"]')].map((option) => {
      const name = option.querySelector('.mg-font-option-name');
      return {
        name: (name ?? option).textContent,
        tag: option.querySelector('.mg-font-builtin')?.textContent ?? null,
        label: option.getAttribute('aria-label'),
        title: option.getAttribute('title'),
        font: name ? getComputedStyle(name).fontFamily : null,
      };
    }),
  );
}

async function showCharacterPanel(page) {
  await page.locator('.dv-tab', { hasText: '字符' }).first().click();
  await page.locator(CHAR).waitFor({ state: 'visible', timeout: 5_000 });
}

/** 四档灰度各截一张（只在界面上试看，不存设置）。 */
async function shootThemes(page, name) {
  for (const theme of THEMES) {
    await page.evaluate((id) => window.__magpdf.store.getState().previewTheme(id), theme);
    await sleep(200);
    await page.screenshot({ path: join(shots, `builtin-fonts-${name}-${theme}.png`) });
  }
  await page.evaluate(() => window.__magpdf.store.getState().previewTheme(null));
}

/** 编辑框（多行的、单行的）现在的样子；`same` 是说还是 `window.__box` 那一个。 */
function boxState(box) {
  return box.evaluate((element) => {
    const rect = element.getBoundingClientRect();
    return {
      same: element === window.__box,
      focused: document.activeElement === element,
      value: element.value,
      start: element.selectionStart,
      end: element.selectionEnd,
      width: rect.width,
      top: rect.top,
      family: getComputedStyle(element).fontFamily,
      weight: getComputedStyle(element).fontWeight,
      ime: (window.__ime ?? []).slice(),
    };
  });
}

/** 记住现在这个编辑框，记下它收到的输入法事件。 */
const markBox = (box) =>
  box.evaluate((element) => {
    window.__box = element;
    window.__ime = [];
    for (const type of ['compositionstart', 'compositionend']) {
      element.addEventListener(type, () => window.__ime.push(type));
    }
  });

/** 编辑框里第一行的基线（屏幕 y）：第一个字是 H，最左边几列里最低的墨点就是基线。 */
async function boxBaseline(page, box) {
  await box.evaluate((element) => {
    element.style.caretColor = 'transparent';
  });
  const rect = await box.boundingBox();
  assert.ok(rect, '编辑框有位置');
  // 边框三像素不量
  const inner = { x: rect.x + 3, y: rect.y + 3, width: rect.width - 6, height: rect.height - 6 };
  const shot = await analyzeShot(page, await page.screenshot({ scale: 'css' }), inner);
  assert.ok(shot.ink, '编辑框里量不到字迹');
  return { rect, baseline: shot.stemBottom };
}

// ---------- A：空白文档 ----------

async function sessionA(saved) {
  const run = await start([], { env: { MAGPDF_SAVE_AS: saved } });
  const { page } = run;
  try {
    await step('A0 主进程只给清单里的文件', page, async () => {
      const got = await page.evaluate(async () => {
        const invoke = window.__TAURI_INTERNALS__.invoke;
        const bytes = await invoke('builtin_font', { file: 'MagPDFKai-Regular.ttf' });
        const refused = [];
        for (const file of ['manifest.json', '..\\x.ttf', 'fonts/MagPDFKai-Regular.ttf']) {
          await invoke('builtin_font', { file }).catch((error) => refused.push(error.message));
        }
        return { type: Object.prototype.toString.call(bytes), length: bytes.byteLength, refused };
      });
      expectThat(
        'A0',
        got.type === '[object ArrayBuffer]' &&
          got.length === builtin.sizes['MagPDFKai-Regular.ttf'],
        '拿到整个文件的原始字节',
        got,
      );
      expectThat('A0', got.refused.length === 3, '清单里没有的、带目录的都拒绝', got.refused);
    });

    await page.keyboard.press('Control+n');
    const dialog = page.locator('dialog.mg-new-dialog');
    await dialog.waitFor({ timeout: 10_000 });
    await dialog.getByRole('button', { name: '新建', exact: true }).click();
    await dialog.waitFor({ state: 'detached', timeout: 15_000 });
    await tilesSettled(page, 1);
    await watchFontRequests(page);
    await page.evaluate(() => {
      window.__holdFonts();
      window.__magpdf.store.getState().setTextSize(20);
    });
    await useTool(page, 'text');

    await step('A1 字体下拉列出内置字体', page, async () => {
      const engine = (await engineRequest(page, 'font.system', {})).fonts;
      const names = engine.filter((font) => font.builtin).map((font) => font.family);
      expectThat(
        'A1',
        names.join() === [SONG, KAI, HEI, FANGSONG].join(),
        '引擎列出四款内置字体',
        names,
      );
      const first = engine.findIndex((font) => font.builtin);
      const grouped = engine.every((font, index) => {
        if (index < first) return font.cjk && !font.builtin;
        if (index < first + names.length) return Boolean(font.builtin);
        return !font.cjk && !font.builtin;
      });
      expectThat('A1', grouped, '排在有汉字的系统字体后面、别的系统字体前面', { first });

      await optionsFont(page).click();
      await popupSearch(page).fill('内置');
      const tagged = await popupRows(page);
      observe(
        'A1 搜“内置”',
        tagged.map((row) => row.name),
      );
      expectThat(
        'A1',
        tagged.map((row) => row.name).join() === names.join(),
        '搜“内置”只列出内置字体，顺序照引擎的',
        tagged.map((row) => row.name),
      );
      expectThat(
        'A1',
        tagged.every(
          (row) =>
            row.tag === '内置' &&
            row.title === '随 MagPDF 安装的字体' &&
            row.label === `${row.name}，内置`,
        ),
        '每行标“内置”、读屏读得出、悬停有说明',
        tagged,
      );
      // 不搜时滚到内置字体那里（“自动”占第一行）：前一行、后一行是系统字体
      await popupSearch(page).fill('');
      await page.evaluate(
        (top) => {
          document.querySelector('.mg-font-popup [role="listbox"]').scrollTop = top;
        },
        Math.max(0, first - 2) * 24,
      );
      const around = await waitFor(
        '滚到内置字体',
        async () => {
          const rows = await popupRows(page);
          return rows.some((row) => row.name === names[0]) ? rows : null;
        },
        5_000,
      );
      const at = around.findIndex((row) => row.name === names[0]);
      expectThat(
        'A1',
        around[at - 1]?.name === engine[first - 1]?.family &&
          around[at + names.length]?.name === engine[first + names.length]?.family,
        '内置字体前后挨着系统字体',
        around.map((row) => row.name),
      );
      await page.screenshot({ path: join(shots, 'builtin-fonts-list-grouped.png') });
      await page.keyboard.press('Escape');
    });

    await step('A2 楷体新建文字，写着字时字体才到', page, async () => {
      await pickBuiltin(page, optionsFont(page), KAI);
      await viewPageAt(page, 2, { x: 170, y: 120 });
      const { version } = await uiState(page);
      await clickPage(page, 60, 100);
      const box = page.locator(BOX);
      await box.waitFor({ timeout: 5_000 });
      await typeText(page, 'Hxg 楷体样张 12345 abcdefg');
      await markBox(box);
      await box.evaluate((element) => element.setSelectionRange(2, 2));
      expectThat(
        'A2',
        (await requests(page)).includes('MagPDFKai-Regular.ttf'),
        '向主进程要楷体的文件',
        await requests(page),
      );
      expectThat(
        'A2',
        !(await faces(page)).some((face) => face.family === KAI),
        '文件还没到时没装上，用后备字体显示',
        await faces(page),
      );
      const cdp = await page.context().newCDPSession(page);
      try {
        await cdp.send('Input.imeSetComposition', {
          text: 'ti',
          selectionStart: 2,
          selectionEnd: 2,
        });
        const before = await boxState(box);
        assert.deepEqual(before.ime, ['compositionstart'], '输入法的模拟没起作用');
        await page.screenshot({ path: join(shots, 'builtin-fonts-kai-before.png') });
        await page.evaluate(() => window.__releaseFonts());
        await loadedFace(page, KAI);
        await waitFor(
          '框按楷体重新摆过',
          async () => Math.abs((await boxState(box)).width - before.width) > 1,
          5_000,
        );
        const after = await boxState(box);
        observe('A2 框宽', { 后备: before.width, 楷体: after.width });
        expectThat(
          'A2',
          after.same &&
            after.focused &&
            after.value === before.value &&
            after.start === before.start &&
            after.end === before.end &&
            after.ime.join() === 'compositionstart',
          '框还是那一个，字、光标、焦点、输入法选字都不动',
          { before, after },
        );
        await cdp.send('Input.imeSetComposition', {
          text: 'tih',
          selectionStart: 3,
          selectionEnd: 3,
        });
        await cdp.send('Input.insertText', { text: '提' });
      } finally {
        await cdp.detach().catch(() => undefined);
      }
      const typed = await boxState(box);
      expectThat(
        'A2',
        typed.value === 'Hx提g 楷体样张 12345 abcdefg' &&
          typed.ime.join() === 'compositionstart,compositionend',
        '选字接着进行，选定的字进在光标处',
        typed,
      );
      const used = await fontInUse(page, KAI);
      observe('A2 楷体', used);
      expectThat(
        'A2',
        used.check && Math.abs(used.width - used.fallback) > 1,
        '页面认得楷体，量出来的字宽和后备字体不一样',
        used,
      );
      const family = await box.evaluate((element) => getComputedStyle(element).fontFamily);
      expectThat('A2', family.includes(KAI), '编辑框用楷体', family);
      await page.screenshot({ path: join(shots, 'builtin-fonts-kai-editing.png') });
      await page.keyboard.press('Control+Enter');
      await editSettled(page, version + 1, '新建楷体文字');
      const component = (await textComponents(page)).at(-1);
      expectThat('A2', component.values.extra?.font === KAI, '组件记着楷体', component.values);
      const fonts = await documentFontNames(page);
      observe('A2 页面用的字体', fonts);
      expectThat(
        'A2',
        fonts.some((name) => name.includes('MagPDFKai')),
        '页面上的字用的是内置楷体',
        fonts,
      );
      await deselect(page);
      await page.screenshot({ path: join(shots, 'builtin-fonts-kai-page.png') });
      await useTool(page, 'text');
    });

    await step('A3 下拉里用内置字体自己的字样', page, async () => {
      await optionsFont(page).click();
      await popupSearch(page).fill('内置');
      for (const family of [SONG, KAI, HEI, FANGSONG]) await loadedFace(page, family);
      const shown = await popupRows(page);
      expectThat(
        'A3',
        shown.length === 4 && shown.every((row) => row.font?.includes(row.name)),
        '名字用自己的字样',
        shown,
      );
      await shootThemes(page, 'list');
      await page.keyboard.press('Escape');
    });

    await step('A4 黑体加粗用粗体文件', page, async () => {
      await pickBuiltin(page, optionsFont(page), HEI);
      await page.evaluate(() => window.__magpdf.store.getState().setTextStyle({ bold: true }));
      await viewPageAt(page, 2, { x: 170, y: 210 });
      const { version } = await uiState(page);
      await clickPage(page, 60, 200);
      const box = page.locator(BOX);
      await box.waitFor({ timeout: 5_000 });
      await typeText(page, 'HILL 黑体加粗 12345');
      await loadedFace(page, HEI, 'bold');
      expectThat(
        'A4',
        (await requests(page)).includes('MagPDFHei-Bold.otf'),
        '加粗的要黑体的粗体文件',
        await requests(page),
      );
      const style = await box.evaluate((element) => ({
        family: getComputedStyle(element).fontFamily,
        weight: getComputedStyle(element).fontWeight,
      }));
      expectThat(
        'A4',
        style.family.includes(HEI) && style.weight === '700',
        '框里是黑体粗体',
        style,
      );
      await page.screenshot({ path: join(shots, 'builtin-fonts-bold-editing.png') });
      await page.keyboard.press('Control+Enter');
      await editSettled(page, version + 1, '新建黑体粗体文字');
      const fonts = await documentFontNames(page);
      expectThat('A4', fonts.includes('MagPDFHei-Bold'), '页面上的字用黑体粗体', fonts);
      await page.evaluate(() => window.__magpdf.store.getState().setTextStyle({ bold: false }));
    });

    await step('A5 黑体常规、存盘', page, async () => {
      await viewPageAt(page, 2, { x: 170, y: 310 });
      const { version } = await uiState(page);
      await clickPage(page, 60, 300);
      await page.locator(BOX).waitFor({ timeout: 5_000 });
      // 第一行只有英文：组件框顶按大写字母估，基线对得最准
      await typeText(page, 'HILL 12345');
      await page.keyboard.press('Control+Enter');
      await editSettled(page, version + 1, '新建黑体文字');
      const calls = await requests(page);
      expectThat('A5', new Set(calls).size === calls.length, '每个字体文件只要一次', calls);
      observe('A 要过的字体文件', calls);
      await page.keyboard.press('Control+s');
      await waitFor(
        '存好',
        async () => existsSync(saved) && (await uiState(page)).dirty === false,
        20_000,
      );
    });
  } finally {
    await stop(run, 'A');
  }
}

// ---------- B：重开 ----------

async function sessionB(saved) {
  const run = await start([saved]);
  const { page } = run;
  try {
    await tilesSettled(page, 1);
    await watchFontRequests(page);
    await page.evaluate(() => window.__holdFonts());

    await step('B1 重开以后内置字体还在', page, async () => {
      const fonts = await documentFontNames(page);
      observe('B1 页面用的字体', fonts);
      for (const name of ['MagPDFKai', 'MagPDFHei-Bold', 'MagPDFHei-Regular']) {
        expectThat(
          'B1',
          fonts.some((font) => font.includes(name)),
          `还用着 ${name}`,
          fonts,
        );
      }
      const components = await textComponents(page);
      expectThat(
        'B1',
        components.map((c) => c.values.extra?.font).join() === [KAI, HEI, HEI].join(),
        '组件还记着内置字体',
        components.map((c) => c.values),
      );
    });

    const open = async (component) => {
      const { x, y, width, height } = component.bbox;
      await viewPageAt(page, 2, { x: x + width / 2, y: y + height / 2 });
      const at = await pageToScreen(page, x + width / 2, y + height / 2);
      await page.mouse.dblclick(at.x, at.y);
      const box = page.locator(BOX);
      await box.waitFor({ timeout: 5_000 });
      return box;
    };
    const close = async () => {
      await page.keyboard.press('Escape');
      await page.locator(BOX).waitFor({ state: 'detached', timeout: 5_000 });
      await deselect(page);
    };

    await step('B2 字体还没到时打开黑体组件，到了以后基线对得上', page, async () => {
      await useTool(page, 'select');
      const regular = (await textComponents(page)).find(
        (c) => c.values.extra?.font === HEI && !c.values.extra?.bold,
      );
      assert.ok(regular, '有黑体常规的组件');
      const box = await open(regular);
      await markBox(box);
      const before = await boxState(box);
      expectThat(
        'B2',
        (await requests(page)).includes('MagPDFHei-Regular.otf'),
        '向主进程要黑体的文件',
        await requests(page),
      );
      await page.evaluate(() => window.__releaseFonts());
      await loadedFace(page, HEI);
      await waitFor(
        '框按黑体的基线重新摆过',
        async () => Math.abs((await boxState(box)).top - before.top) > 1,
        5_000,
      );
      const after = await boxState(box);
      expectThat(
        'B2',
        after.same &&
          after.value === before.value &&
          after.start === before.start &&
          after.end === before.end &&
          after.focused,
        '框还是那一个，字、光标、焦点不动',
        { before, after },
      );
      const arrived = await boxBaseline(page, box);
      await page.screenshot({ path: join(shots, 'builtin-fonts-hei-arrived.png') });
      await close();
      const grown = {
        x: arrived.rect.x - 10,
        y: arrived.rect.y - 10,
        width: arrived.rect.width + 20,
        height: arrived.rect.height + 20,
      };
      const drawn = await analyzeShot(page, await page.screenshot({ scale: 'css' }), grown);
      assert.ok(drawn.ink, '页面上量不到字迹');
      // 字体已经装好时打开的
      const again = await open(regular);
      const loaded = await boxBaseline(page, again);
      await close();
      const baselines = {
        到了以后: arrived.baseline,
        早就装好: loaded.baseline,
        页面: drawn.stemBottom,
        框顶移动: Math.round((after.top - before.top) * 10) / 10,
      };
      observe('B2 基线', baselines);
      expectThat(
        'B2',
        Math.abs(arrived.baseline - loaded.baseline) <= 1,
        '后到的字体和早就装好的摆得一样',
        baselines,
      );
      expectThat(
        'B2',
        Math.abs(arrived.baseline - drawn.stemBottom) <= 2,
        '编辑框里的基线对得上页面上的',
        baselines,
      );
    });

    await step('B3 楷体组件的编辑框', page, async () => {
      await useTool(page, 'select');
      const kai = (await textComponents(page)).find((c) => c.values.extra?.font === KAI);
      const box = await open(kai);
      await loadedFace(page, KAI);
      const family = await box.evaluate((element) => getComputedStyle(element).fontFamily);
      expectThat('B3', family.includes(KAI), '编辑框用楷体', family);
      await shootThemes(page, 'box');
      await close();
    });
  } finally {
    await stop(run, 'B');
  }
}

// ---------- C：原有文字 ----------

async function sessionC() {
  const file = join(work, 'sample.pdf');
  writeFileSync(file, samplePdf());
  const run = await start([file]);
  const { page } = run;
  try {
    await tilesSettled(page, 1);
    await useTool(page, 'select');
    await viewPageAt(page, 1.5, { x: 200, y: 215 });
    /** 第 1 页上原有的文字对象，从上到下 */
    const texts = () =>
      page.evaluate(() => {
        const state = window.__magpdf.store.getState();
        return state.documents[state.activeDocumentId].snapshot.pages[0].objects
          .filter((object) => object.type === 'text' && !object.component)
          .map((object) => ({ id: object.id, bbox: object.bbox }))
          .sort((a, b) => a.bbox.y - b.bbox.y);
      });
    const center = (bbox) => [bbox.x + bbox.width / 2, bbox.y + bbox.height / 2];
    /** 选中第 `index` 行，在字符面板里做 `change`，等改完 */
    const restyle = async (index, change) => {
      const line = (await texts())[index];
      await clickPage(page, ...center(line.bbox));
      await waitFor('选中了一行', async () => (await uiState(page)).selection.length === 1, 3_000);
      await showCharacterPanel(page);
      const { version } = await uiState(page);
      await change();
      await editSettled(page, version + 1, '改原有文字的样式');
    };

    await step('C0 原有文字换成内置字体', page, async () => {
      const panelFont = page.locator(`${CHAR} button.mg-font-trigger`);
      await restyle(0, () => pickBuiltin(page, panelFont, KAI));
      await deselect(page);
      await restyle(1, () => pickBuiltin(page, panelFont, HEI));
      const { version } = await uiState(page);
      await page.locator(`${CHAR} button[aria-label="粗体"]`).click();
      await editSettled(page, version + 1, '原有文字加粗');
      await deselect(page);
      const fonts = await documentFontNames(page);
      observe('C0 页面用的字体', fonts);
      expectThat(
        'C0',
        fonts.some((name) => name.includes('MagPDFKai')) && fonts.includes('MagPDFHei-Bold'),
        '两行换成了内置楷体、黑体粗体',
        fonts,
      );
    });

    await watchFontRequests(page);
    await page.evaluate(() => window.__holdFonts());
    await useTool(page, 'text');
    const input = page.locator(LINE);

    await step('C1 改黑体粗体的行，输入法选着字时字体才到', page, async () => {
      const line = (await texts())[1];
      await clickPage(page, ...center(line.bbox));
      await input.waitFor({ timeout: 5_000 });
      const { version } = await uiState(page);
      await markBox(input);
      await input.evaluate((element) => element.setSelectionRange(3, 3));
      expectThat(
        'C1',
        (await requests(page)).includes('MagPDFHei-Bold.otf'),
        '按 PDF 里的名字认出黑体粗体，要粗体文件',
        await requests(page),
      );
      const cdp = await page.context().newCDPSession(page);
      try {
        await cdp.send('Input.imeSetComposition', {
          text: 'ti',
          selectionStart: 2,
          selectionEnd: 2,
        });
        const before = await boxState(input);
        assert.deepEqual(before.ime, ['compositionstart'], '输入法的模拟没起作用');
        await page.evaluate(() => window.__releaseFonts());
        await loadedFace(page, HEI, 'bold');
        await waitFor(
          '单行框换上黑体',
          async () => (await boxState(input)).family.includes(HEI),
          5_000,
        );
        const after = await boxState(input);
        observe('C1 单行框', { before, after });
        expectThat(
          'C1',
          after.same &&
            after.focused &&
            after.value === before.value &&
            after.start === before.start &&
            after.end === before.end &&
            after.ime.join() === 'compositionstart' &&
            after.weight === '700',
          '换上黑体粗体，字、光标、焦点、输入法选字都不动',
          { before, after },
        );
        await cdp.send('Input.insertText', { text: '提' });
      } finally {
        await cdp.detach().catch(() => undefined);
      }
      const typed = await boxState(input);
      expectThat(
        'C1',
        typed.value === 'POR提T OF LOADING: SHANGHAI' &&
          typed.ime.join() === 'compositionstart,compositionend',
        '选定的字进在光标处',
        typed,
      );
      await page.screenshot({ path: join(shots, 'builtin-fonts-line-bold.png') });
      // Esc 放弃：框里改过的字不提交
      await page.keyboard.press('Escape');
      await input.waitFor({ state: 'detached', timeout: 5_000 });
      expectThat('C1', (await uiState(page)).version === version, '放弃以后不发命令', version);
    });

    await step('C2 改楷体的行', page, async () => {
      const line = (await texts())[0];
      await clickPage(page, ...center(line.bbox));
      await input.waitFor({ timeout: 5_000 });
      await waitFor(
        '单行框用楷体',
        async () => (await boxState(input)).family.includes(KAI),
        5_000,
      );
      await page.screenshot({ path: join(shots, 'builtin-fonts-line-kai.png') });
      await page.keyboard.press('Escape');
    });
  } finally {
    await stop(run, 'C');
  }
}

const saved = join(work, 'builtin-fonts.pdf');
const sessions = { A: () => sessionA(saved), B: () => sessionB(saved), C: sessionC };
try {
  for (const [name, run] of Object.entries(sessions)) {
    if (only.length > 0 && !only.includes(name)) continue;
    if (name === 'B' && !existsSync(saved)) {
      failures.push({ step: 'B', error: 'A 没有存好文件，没法重开' });
      continue;
    }
    await run();
  }
} finally {
  rmSync(work, { recursive: true, force: true });
}
console.log(JSON.stringify(summary));
if (findings.length > 0 || failures.length > 0) {
  console.log(`发现的问题 ${findings.length} 个，步骤失败 ${failures.length} 个`);
  process.exitCode = 1;
}
