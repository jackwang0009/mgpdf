// @vitest-environment jsdom
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import type { Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest';
import type { DocumentEditor } from '../../document/documentEditor';
import type { OcrBlock, OcrLine, OcrPageDone, OcrStamp } from '../../document/ocr';
import { box, ocrDone, ocrLine } from '../../document/ocrFixtures';
import { format, t } from '../../i18n';
import { editorStore } from '../../store/editorStore';
import { EditorHostContext } from '../editorHost';
import type { EditorHost, StampLibrary } from '../editorHost';
import { RecognitionPanel } from './RecognitionPanel';

// 提取印章对话框要解码页面缩略图：jsdom 里没有，换成一张假图
const fakeImage = { width: 600, height: 800, drawTo: () => undefined, close: () => undefined };
vi.mock('../../document/pixelImage', () => ({
  decodeBlob: () => Promise.resolve(fakeImage),
  drawPixels: () => undefined,
  encodePng: () => Promise.reject(new Error('这里不存')),
}));

declare global {
  // React 要求测试环境显式声明支持 act()
  var IS_REACT_ACT_ENVIRONMENT: boolean | undefined;
}

beforeAll(() => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  // jsdom 没有模态对话框
  HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
    this.open = true;
  };
  HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
    this.open = false;
  };
});

const ID = 'ocr-doc';
let root: Root | null = null;
let container: HTMLDivElement | null = null;

beforeEach(() => {
  editorStore.getState().openDocument({
    id: ID,
    name: '扫描件.pdf',
    dirty: false,
    version: 0,
    pages: [
      { index: 0, width: 600, height: 800, objects: [] },
      { index: 1, width: 600, height: 800, objects: [] },
    ],
  });
});

afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  root = null;
  container = null;
  editorStore.getState().closeDocument(ID);
});

function render(host: EditorHost | null): HTMLDivElement {
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  act(() =>
    root!.render(
      <EditorHostContext.Provider value={host}>
        <RecognitionPanel />
      </EditorHostContext.Provider>,
    ),
  );
  return container;
}

function host(recognized: unknown[][]): EditorHost {
  return {
    openDocument: () => Promise.resolve(),
    tileProvider: () => undefined,
    documentEditor: () => ({}) as DocumentEditor,
    onNotice: () => () => undefined,
    recognizePage: (...args) => {
      recognized.push(args);
      return Promise.resolve();
    },
  };
}

function line(text: string, lowConfidence = false): OcrLine {
  return ocrLine(text, { confidence: lowConfidence ? 0.5 : 0.95, lowConfidence });
}

/** 记下第 1 页的识别结果 */
function recognized(lines: OcrLine[], more: Partial<Omit<OcrPageDone, 'status' | 'lines'>> = {}) {
  act(() => editorStore.getState().setOcrPage(ID, 0, ocrDone(lines, more)));
}

/** 换上假的剪贴板，返回记下写进去的文字的函数 */
function clipboard() {
  const writeText = vi.fn((_: string) => Promise.resolve());
  Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
  return writeText;
}

/** 点一下，让剪贴板的异步回调走完 */
async function press(element: Element) {
  await act(async () => {
    (element as HTMLElement).click();
    await Promise.resolve();
  });
}

const labels = (view: HTMLElement) =>
  [...view.querySelectorAll('.mg-ocr-line-label')].map((l) => l.textContent);

function type(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
  act(() => {
    setter.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

const button = (view: HTMLElement, text: string) => {
  const found = [...view.querySelectorAll('button')].find((b) => b.textContent === text);
  if (!found) throw new Error(`没有按钮 ${text}`);
  return found;
};

describe('识别面板', () => {
  it('识别当前页：按选的语言交给宿主', () => {
    const recognized: unknown[][] = [];
    const view = render(host(recognized));
    expect(view.querySelector('.mg-ocr-status')?.textContent).toBe(
      format(t.ocr.notRecognized, { n: 1 }),
    );
    act(() => editorStore.getState().setOcrLanguage('english'));
    act(() => button(view, t.ocr.recognize).click());
    expect(recognized).toEqual([[ID, 0, 'english']]);
    act(() => editorStore.getState().setOcrLanguage('mixed'));
  });

  it('列出识别出的行，查找命中的行在画布上高亮，Enter 换下一处；复制本页文字', async () => {
    const writeText = clipboard();
    recognized([line('SHIPPER: MAGPDF'), line('收货人', true), line('shipper copy')], {
      elapsedMs: 1234,
    });
    const view = render(host([]));
    expect(view.querySelector('.mg-ocr-status')?.textContent).toBe(
      format(t.ocr.done, { n: 1, count: 3, seconds: '1.2' }),
    );
    expect(labels(view)).toEqual(['SHIPPER: MAGPDF', '收货人', 'shipper copy']);
    expect(view.querySelectorAll('.mg-ocr-low')).toHaveLength(1);

    const input = view.querySelector<HTMLInputElement>('.mg-ocr-find input')!;
    type(input, 'shipper');
    expect(view.querySelector('.mg-ocr-find-count')?.textContent).toBe('1/2');
    expect(editorStore.getState().documents[ID]!.ocrHighlight).toEqual({
      query: 'shipper',
      focus: { kind: 'match', page: 0, nth: 0 },
    });
    act(() => {
      input.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }));
    });
    expect(view.querySelector('.mg-ocr-find-count')?.textContent).toBe('2/2');
    expect(editorStore.getState().documents[ID]!.ocrHighlight?.focus).toEqual({
      kind: 'match',
      page: 0,
      nth: 1,
    });
    expect(view.querySelectorAll('.mg-ocr-line.mg-hit')).toHaveLength(2);
    expect(view.querySelector('.mg-ocr-line.mg-on')?.textContent).toContain('shipper copy');

    act(() => button(view, t.ocr.copyPage).click());
    await act(async () => {
      await Promise.resolve();
    });
    expect(writeText).toHaveBeenCalledWith('SHIPPER: MAGPDF\n收货人\nshipper copy');
    expect(editorStore.getState().statusMessage?.text).toBe(t.ocr.copiedPage);

    // 查找框清空：高亮也清掉
    type(input, '');
    expect(editorStore.getState().documents[ID]!.ocrHighlight).toBeUndefined();
  });

  it('取自识别缓存的结果状态里说一声；宿主能清空识别缓存时有按钮', () => {
    recognized([line('A'), line('B')], { elapsedMs: 30, cached: true });
    let cleared = 0;
    const view = render({
      ...host([]),
      clearOcrCache: () => {
        cleared++;
        return Promise.resolve();
      },
    });
    expect(view.querySelector('.mg-ocr-status')?.textContent).toBe(
      format(t.ocr.doneCached, { n: 1, count: 2 }),
    );
    act(() => button(view, t.ocr.clearCache).click());
    expect(cleared).toBe(1);
    act(() => root?.unmount());
    container?.remove();
    const without = render(host([]));
    expect(() => button(without, t.ocr.clearCache)).toThrow();
  });

  it('改过的页提示结果可能过时；识别失败显示原因', () => {
    recognized([line('A')], { elapsedMs: 10, stale: true });
    const view = render(host([]));
    expect(view.querySelector('.mg-ocr-stale')?.textContent).toBe(t.ocr.stale);
    act(() =>
      editorStore
        .getState()
        .setOcrPage(ID, 0, { status: 'failed', language: 'mixed', message: '模型不完整' }),
    );
    expect(view.querySelector('.mg-ocr-error')?.textContent).toBe(
      format(t.ocr.failed, { n: 1, reason: '模型不完整' }),
    );
  });

  it('写入文字层：交给宿主，写完之前不能再点；这一页已有文字层时改成更新', async () => {
    recognized([line('INVOICE')]);
    const written: unknown[][] = [];
    let finish: () => void = () => undefined;
    const view = render({
      ...host([]),
      applyOcrLayer: (...args) => {
        written.push(args);
        return new Promise<void>((resolve) => (finish = resolve));
      },
    });
    expect(view.querySelector('.mg-ocr-layer .mg-ocr-hint')?.textContent).toBe(t.ocr.layerHint);
    act(() => button(view, t.ocr.writeLayer).click());
    expect(written).toEqual([[ID, 0]]);
    expect(button(view, t.ocr.writingLayer).disabled).toBe(true);
    await act(async () => {
      finish();
      await Promise.resolve();
    });

    const snapshot = editorStore.getState().documents[ID]!.snapshot;
    act(() =>
      editorStore.getState().updateSnapshot(ID, {
        ...snapshot,
        pages: snapshot.pages.map((page) =>
          page.index === 0
            ? {
                ...page,
                objects: [
                  {
                    id: 'p0:1',
                    type: 'form',
                    name: t.ocr.layerName,
                    bbox: { x: 10, y: 10, width: 80, height: 14 },
                    pickable: false,
                    ocrText: true,
                  },
                ],
              }
            : page,
        ),
      }),
    );
    expect(button(view, t.ocr.updateLayer).disabled).toBe(false);
    expect(view.querySelector('.mg-ocr-layer .mg-ocr-hint')?.textContent).toBe(t.ocr.layerPresent);
  });

  it('宿主不能写文字层、或者还没有识别出文字时，没有写入按钮', () => {
    recognized([line('INVOICE')]);
    const view = render(host([]));
    expect(view.querySelector('.mg-ocr-layer')).toBeNull();
    act(() => editorStore.getState().setOcrPage(ID, 0, null));
    expect(view.querySelector('.mg-ocr-layer')).toBeNull();
  });

  it('这一页在识别时按钮不能点；别的页在识别时可以点（宿主排队）', () => {
    act(() => editorStore.getState().setOcrPage(ID, 1, { status: 'running', language: 'mixed' }));
    const view = render(host([]));
    expect(button(view, t.ocr.recognize).disabled).toBe(false);
    act(() => editorStore.getState().setOcrPage(ID, 0, { status: 'running', language: 'mixed' }));
    expect(button(view, t.ocr.recognizing).disabled).toBe(true);
  });

  it('后台自动识别：显示进度，可以暂停、继续；都识别过了只说一句', () => {
    act(() => {
      const store = editorStore.getState();
      store.setOcrScanPages(ID, [0, 1], true);
      store.setOcrPage(ID, 0, ocrDone([line('A')]));
      store.setOcrPage(ID, 1, { status: 'running', language: 'mixed' });
    });
    const view = render(host([]));
    const text = () => view.querySelector('.mg-ocr-auto-text')?.textContent;
    expect(text()).toBe(format(t.ocr.autoRunning, { done: 1, total: 2 }));

    act(() => button(view, t.ocr.pauseAuto).click());
    expect(editorStore.getState().documents[ID]!.ocrAuto?.paused).toBe(true);
    expect(text()).toBe(format(t.ocr.autoPaused, { done: 1, total: 2 }));
    act(() => button(view, t.ocr.resumeAuto).click());
    expect(editorStore.getState().documents[ID]!.ocrAuto?.paused).toBe(false);

    act(() => editorStore.getState().setOcrPage(ID, 1, ocrDone([])));
    expect(text()).toBe(format(t.ocr.autoDone, { total: 2 }));
    expect(view.querySelector('.mg-ocr-auto button')).toBeNull();
  });

  it('没有扫描页的文档不显示自动识别', () => {
    act(() => editorStore.getState().setOcrScanPages(ID, [], true));
    const view = render(host([]));
    expect(view.querySelector('.mg-ocr-auto')).toBeNull();
  });

  it('模拟文档不能识别', () => {
    const view = render(null);
    expect(view.querySelector('.mg-empty')?.textContent).toBe(t.ocr.unavailable);
    expect(button(view, t.ocr.recognize).disabled).toBe(true);
  });

  it('按处查找：一行里两处算两处，跨行的词找得到；Enter 按读的先后换一处', () => {
    recognized([line('重量重量'), line('合计重'), line('量 500')], {
      blocks: [
        { kind: 'paragraph', lines: [0], text: '重量重量' },
        { kind: 'paragraph', lines: [1, 2], text: '合计重量 500' },
      ],
    });
    const view = render(host([]));
    const input = view.querySelector<HTMLInputElement>('.mg-ocr-find input')!;
    const count = () => view.querySelector('.mg-ocr-find-count')?.textContent;
    const on = () =>
      [...view.querySelectorAll('.mg-ocr-line.mg-on .mg-ocr-line-label')].map((l) => l.textContent);
    const enter = (shiftKey = false) =>
      act(() => {
        input.dispatchEvent(
          new KeyboardEvent('keydown', { key: 'Enter', shiftKey, bubbles: true }),
        );
      });
    type(input, '重量');
    expect(count()).toBe('1/3');
    expect(view.querySelectorAll('.mg-ocr-line.mg-hit')).toHaveLength(3);
    expect(on()).toEqual(['重量重量']);
    enter();
    expect(count()).toBe('2/3');
    enter();
    // 跨行的一处：两行都标成选中
    expect(count()).toBe('3/3');
    expect(on()).toEqual(['合计重', '量 500']);
    enter(true);
    expect(count()).toBe('2/3');
    // 点一行：这一行上的第一处算当前
    act(() => view.querySelector<HTMLButtonElement>('.mg-ocr-line-text')!.click());
    expect(count()).toBe('1/3');
    expect(editorStore.getState().documents[ID]!.ocrHighlight?.focus).toEqual({
      kind: 'line',
      page: 0,
      line: 0,
    });
    // 查不到的词
    type(input, '皮重');
    expect(count()).toBe(t.ocr.noMatches);
  });

  const table: OcrBlock = {
    kind: 'table',
    quad: box(50, 100, 200, 60),
    rows: 2,
    columns: 2,
    cells: [
      {
        row: 0,
        column: 0,
        rowSpan: 1,
        columnSpan: 2,
        quad: box(50, 100, 200, 30),
        lines: [2],
        text: '货物明细',
      },
      {
        row: 1,
        column: 0,
        rowSpan: 1,
        columnSpan: 1,
        quad: box(50, 130, 100, 30),
        lines: [3],
        text: '品名',
      },
      {
        row: 1,
        column: 1,
        rowSpan: 1,
        columnSpan: 1,
        quad: box(150, 130, 100, 30),
        lines: [4],
        text: '件数',
      },
    ],
  };
  const stamp: OcrStamp = {
    quad: box(300, 400, 100, 100),
    shape: 'round',
    ink: 'red',
    lines: [5],
  };
  const layout = () =>
    recognized(
      [
        line('发货人应当如实申'),
        line('报。'),
        line('货物明细'),
        line('品名'),
        line('件数'),
        line('业务专用章'),
      ],
      {
        blocks: [{ kind: 'paragraph', lines: [0, 1], text: '发货人应当如实申报。' }, table],
        stamps: [stamp],
      },
    );

  it('按版面列出：段落、表格、印章；点标题在页面上标出来', async () => {
    const writeText = clipboard();
    layout();
    const view = render(host([]));
    expect(labels(view)).toEqual([
      '发货人应当如实申',
      '报。',
      '货物明细',
      '品名',
      '件数',
      '业务专用章',
    ]);
    const groups = [...view.querySelectorAll('.mg-ocr-group')].map((group) => group.className);
    expect(groups).toEqual([
      'mg-ocr-group mg-ocr-paragraph',
      'mg-ocr-group mg-ocr-table',
      'mg-ocr-group mg-ocr-stamp',
    ]);
    // 「复制整段」只在多行段落的第一行
    expect(view.querySelectorAll('.mg-ocr-paragraph-copy')).toHaveLength(1);
    await press(button(view, t.ocr.copyParagraph));
    expect(writeText).toHaveBeenLastCalledWith('发货人应当如实申报。');

    const titles = [...view.querySelectorAll<HTMLButtonElement>('.mg-ocr-heading-title')];
    expect(titles.map((title) => title.textContent)).toEqual([
      format(t.ocr.table, { rows: 2, columns: 2 }),
      format(t.ocr.stamp, { shape: t.ocr.stampShapes.round, ink: t.ocr.stampInks.red }),
    ]);
    act(() => titles[0]!.click());
    expect(editorStore.getState().documents[ID]!.ocrHighlight?.focus).toEqual({
      kind: 'table',
      page: 0,
      block: 1,
    });
    expect(titles[0]!.getAttribute('aria-current')).toBe('true');
    act(() => titles[1]!.click());
    expect(editorStore.getState().documents[ID]!.ocrHighlight?.focus).toEqual({
      kind: 'stamp',
      page: 0,
      stamp: 0,
    });

    await press(button(view, t.ocr.copyTable));
    expect(writeText).toHaveBeenLastCalledWith('货物明细\t\n品名\t件数');
    expect(editorStore.getState().statusMessage?.text).toBe(
      format(t.ocr.copiedTable, { rows: 2, columns: 2 }),
    );
    await press(button(view, t.ocr.copyPage));
    expect(writeText).toHaveBeenLastCalledWith(
      '发货人应当如实申报。\n货物明细\t\n品名\t件数\n业务专用章',
    );
  });

  it('Ctrl+C 复制选中的那一行，选中表格时复制表格', async () => {
    const writeText = clipboard();
    layout();
    const view = render(host([]));
    const list = view.querySelector('.mg-ocr-lines')!;
    const copyKey = async () => {
      await act(async () => {
        list.dispatchEvent(
          new KeyboardEvent('keydown', { key: 'c', ctrlKey: true, bubbles: true }),
        );
        await Promise.resolve();
      });
    };
    await copyKey();
    expect(writeText).not.toHaveBeenCalled();
    act(() => view.querySelectorAll<HTMLButtonElement>('.mg-ocr-line-text')[1]!.click());
    await copyKey();
    expect(writeText).toHaveBeenLastCalledWith('报。');
    act(() => view.querySelector<HTMLButtonElement>('.mg-ocr-heading-title')!.click());
    await copyKey();
    expect(writeText).toHaveBeenLastCalledWith('货物明细\t\n品名\t件数');
  });

  it('把握不大的字下面加点线，读屏读一句，不逐字念', () => {
    recognized([
      ocrLine('收货人张三', { lowChars: [0, 1, 4] }),
      ocrLine('abcdefghijkl', { lowChars: [0, 2, 4, 6, 8, 9, 10, 11] }),
      ocrLine('没问题'),
    ]);
    const view = render(host([]));
    const rows = [...view.querySelectorAll('.mg-ocr-line')];
    expect([...rows[0]!.querySelectorAll('.mg-ocr-low-char')].map((e) => e.textContent)).toEqual([
      '收货',
      '三',
    ]);
    expect(rows[0]!.querySelector('.mg-ocr-line-label')!.textContent).toBe('收货人张三');
    const description = (row: Element) => {
      const id = row.querySelector('.mg-ocr-line-text')!.getAttribute('aria-describedby');
      return id ? document.getElementById(id)!.textContent : null;
    };
    expect(description(rows[0]!)).toBe(format(t.ocr.lowChars, { chars: '收货、三' }));
    expect(description(rows[1]!)).toBe(format(t.ocr.lowCharsCount, { n: 8 }));
    expect(description(rows[2]!)).toBeNull();
    expect(rows[0]!.querySelector<HTMLButtonElement>('.mg-ocr-line-text')!.title).toBe(
      t.ocr.lowCharsTitle,
    );
  });

  it('焦点在行上时 Tab、空格不传到外面（不会被拿去切换面板、临时抓手）', () => {
    layout();
    const view = render(host([]));
    const reached = vi.fn();
    window.addEventListener('keydown', reached);
    const row = view.querySelector('.mg-ocr-line-text')!;
    const press = (key: string) =>
      act(() => {
        row.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true }));
      });
    press('Tab');
    press(' ');
    expect(reached).not.toHaveBeenCalled();
    press('v');
    expect(reached).toHaveBeenCalledTimes(1);
    window.removeEventListener('keydown', reached);
  });

  it('提取印章：这里没有印章库时灰着，悬停写原因', () => {
    layout();
    const view = render(host([]));
    const extract = button(view, t.ocr.extract);
    expect(extract.disabled).toBe(true);
    expect(extract.title).toBe(t.ocr.extractNoLibrary);
  });

  it('提取印章：打开印章库和提取对话框，来源是这一页，框放在印章上，颜色选好', async () => {
    layout();
    const library: StampLibrary = {
      list: () => Promise.resolve([]),
      read: () => Promise.reject(new Error('不该读')),
      import: () => Promise.reject(new Error('不该导入')),
      setPassword: () => Promise.reject(new Error('不该设密码')),
      remove: () => Promise.reject(new Error('不该删')),
    };
    const view = render({
      ...host([]),
      stampLibrary: library,
      renderRegion: () => new Promise(() => undefined),
      pageThumbnail: () => Promise.resolve('data:image/png;base64,AAAA'),
    });
    const opener = button(view, t.ocr.extract);
    expect(opener.disabled).toBe(false);
    expect(opener.title).toBe(t.ocr.extractTitle);
    await press(opener);
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    const dialog = document.querySelector('.mg-extract-dialog')!;
    expect(dialog).not.toBeNull();
    const checked = [...dialog.querySelectorAll<HTMLInputElement>('input[type=radio]:checked')].map(
      (input) => input.closest('label')!.textContent,
    );
    expect(checked).toContain(t.stampExtract.sourcePage);
    expect(checked).toContain(t.stampExtract.colorRed);
    const extractBox = dialog.querySelector<HTMLElement>('.mg-extract-box')!;
    // 印章 (300, 400) 起 100 见方，四边各放宽 8 pt；页面 600 × 800
    expect(parseFloat(extractBox.style.left)).toBeCloseTo((292 / 600) * 100, 3);
    expect(parseFloat(extractBox.style.top)).toBeCloseTo((392 / 800) * 100, 3);
    expect(parseFloat(extractBox.style.width)).toBeCloseTo((116 / 600) * 100, 3);
    expect(parseFloat(extractBox.style.height)).toBeCloseTo((116 / 800) * 100, 3);
    // 关掉提取对话框回到印章库；关掉印章库，焦点回到「提取…」
    await press(button(dialog as HTMLElement, t.stampExtract.cancel));
    expect(document.querySelector('.mg-extract-dialog')).toBeNull();
    const stamps = document.querySelector('.mg-stamp-library')!;
    await press(stamps.querySelector('.mg-dialog-close')!);
    expect(document.querySelector('.mg-stamp-library')).toBeNull();
    expect(document.activeElement).toBe(opener);
  });
});
