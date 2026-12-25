import type { DocumentFont } from '@magpdf/protocol';
import { describe, expect, it } from 'vitest';
import type { PageEditability, PageObjectMarks } from '../document/documentEditor';
import type { OcrPageState } from '../document/ocr';
import { ocrDone as ocrResult, ocrLine } from '../document/ocrFixtures';
import type { StoredTemplate } from './editorHost';
import { fontsRow, locksRow, pagesRow, scanRow, storedStatus } from './templateCheckRows';
import type { ScanInput } from './templateCheckRows';

/** 查完了的结果：第几页 → 那一页的结果 */
function done<T>(pages: readonly T[]) {
  return {
    status: 'done' as const,
    pages: new Map(pages.map((value, index) => [index, value])),
    scanned: pages.length,
    total: pages.length,
    error: null,
  };
}

function scanning<T>(scanned: number, total: number) {
  return { status: 'scanning' as const, pages: new Map<number, T>(), scanned, total, error: null };
}

const failed = <T>() => ({
  status: 'failed' as const,
  pages: new Map<number, T>(),
  scanned: 0,
  total: 3,
  error: '引擎没有回应',
});

const texts = (row: { lines: readonly { text: string }[] }) => row.lines.map((line) => line.text);

/** `n` 页，第 `bad` 页（从 1 起）是 `kind`，别的能改 */
function editability(n: number, kind: PageEditability['editable'], bad: readonly number[]) {
  return done(
    Array.from({ length: n }, (_, i): PageEditability['editable'] =>
      bad.includes(i + 1) ? kind : 'full',
    ),
  );
}

describe('存为模板时的检查：页面能不能改', () => {
  it('在查时写查到第几页', () => {
    const row = pagesRow(scanning(12, 40));
    expect(row.state).toBe('busy');
    expect(texts(row)).toEqual(['正在检查页面…（12 / 40）']);
  });

  it('都能改', () => {
    const row = pagesRow(editability(3, 'addOnly', []));
    expect(row.state).toBe('ok');
    expect(texts(row)).toEqual(['每一页都能修改']);
  });

  it('不能改原有内容的页和只能查看的页分开说', () => {
    const scan = done<PageEditability['editable']>(
      Array.from({ length: 9 }, (_, i) =>
        i === 2 || i === 6 ? 'addOnly' : i === 8 ? 'viewOnly' : 'full',
      ),
    );
    const row = pagesRow(scan);
    expect(row.state).toBe('warn');
    expect(texts(row)).toEqual(['第 3、7 页原有的内容不能改，只能往上添加', '第 9 页只能查看']);
  });

  it('超过 8 页时只写前 3 页和总数，悬停给全部', () => {
    const bad = [3, 7, 9, 11, 12, 13, 14, 15, 16, 17, 18, 20];
    const row = pagesRow(editability(20, 'addOnly', bad));
    expect(row.lines).toEqual([
      {
        text: '第 3、7、9…等 12 页原有的内容不能改，只能往上添加',
        title: '第 3、7、9、11、12、13、14、15、16、17、18、20 页',
      },
    ]);
  });

  it('没查成写原因', () => {
    const row = pagesRow(failed());
    expect(row.state).toBe('warn');
    expect(texts(row)).toEqual(['没查成：引擎没有回应']);
  });
});

const ocrDone = (stale = false, lines = 1): OcrPageState =>
  ocrResult(
    Array.from({ length: lines }, (_, i) => ocrLine(`第 ${i + 1} 行`)),
    { stale },
  );

const running: OcrPageState = { status: 'running', language: 'mixed' };

function input(over: Partial<ScanInput> & { scanPages?: readonly number[] } = {}): ScanInput {
  const { scanPages = [1, 4], ...rest } = over;
  return {
    auto: { scanPages, checked: true, paused: false },
    results: {},
    layered: () => false,
    writeOnSave: true,
    blocked: () => null,
    requested: [],
    ...rest,
  };
}

describe('存为模板时的检查：扫描页有没有识别', () => {
  it('扫描页种类还没问完', () => {
    for (const auto of [undefined, { scanPages: [1], checked: false, paused: false }]) {
      const row = scanRow(input({ auto }))!;
      expect(row.state).toBe('busy');
      expect(texts(row)).toEqual(['正在看有没有扫描页…']);
      expect(row.pending).toEqual([]);
    }
  });

  it('没有扫描页就没有这一行', () => {
    expect(scanRow(input({ scanPages: [] }))).toBeNull();
  });

  it('没识别的页列出来，给按钮', () => {
    const row = scanRow(input({ results: { 1: ocrDone(true) } }))!;
    expect(row.state).toBe('warn');
    // 识别之后改过的（stale）算没识别
    expect(texts(row)).toEqual(['第 2、5 页是扫描页，文字还没有识别，存成模板后搜不到、复制不了']);
    expect(row.pending).toEqual([1, 4]);
    expect(row.progress).toBeNull();
  });

  it('点过按钮、还在识别时写进度', () => {
    const row = scanRow(input({ requested: [1, 4], results: { 1: ocrDone(), 4: running } }))!;
    expect(row.state).toBe('busy');
    expect(row.progress).toEqual({ done: 1, total: 2 });
  });

  it('识别失败的写原因，还能再识别', () => {
    const failure: OcrPageState = {
      status: 'failed',
      language: 'mixed',
      message: '识别模型不见了',
    };
    const row = scanRow(input({ requested: [1, 4], results: { 1: failure, 4: failure } }))!;
    expect(row.state).toBe('warn');
    expect(texts(row)).toEqual([
      '第 2、5 页是扫描页，文字还没有识别，存成模板后搜不到、复制不了',
      '第 2、5 页识别失败：识别模型不见了',
    ]);
    expect(row.pending).toEqual([1, 4]);
    expect(row.progress).toBeNull();
  });

  it('都识别了', () => {
    const row = scanRow(input({ results: { 1: ocrDone(), 4: ocrDone(false, 0) } }))!;
    expect(row.state).toBe('ok');
    expect(texts(row)).toEqual(['扫描页的文字已经识别，会一起存进模板']);
    expect(row.pending).toEqual([]);
  });

  it('偏好设置关掉“保存时写入文字层”：识别好了也不会存进模板；手动写过文字层的照样存', () => {
    const results = { 1: ocrDone(), 4: ocrDone() };
    const row = scanRow(input({ results, writeOnSave: false }))!;
    expect(row.state).toBe('warn');
    expect(texts(row)).toEqual([
      '扫描页的文字识别好了，但偏好设置里关掉了“保存时写入文字层”，不会存进模板',
    ]);
    const layered = scanRow(input({ results, writeOnSave: false, layered: () => true }))!;
    expect(layered.state).toBe('ok');
  });

  it('写不进文字层的页（只能查看、不许修改）说是哪几页', () => {
    const results = { 1: ocrDone(), 4: ocrDone() };
    const row = scanRow(input({ results, blocked: (pages) => `第 ${pages.length} 页：改不了` }))!;
    expect(row.state).toBe('warn');
    expect(texts(row)).toEqual(['第 2 页：改不了（识别出的文字写不进模板）']);
  });
});

const font = (name: string, state: DocumentFont['state'], family?: string): DocumentFont => ({
  name,
  state,
  ...(family ? { family } : {}),
  uses: 1,
});

describe('存为模板时的检查：字体', () => {
  it('在查时', () => {
    expect(texts(fontsRow(scanning(0, 3)))).toEqual(['正在检查字体…']);
  });

  it('缺失的字体', () => {
    const row = fontsRow(done([[font('FZLTHJW', 'missing'), font('Arial', 'system', 'Arial')]]));
    expect(row.state).toBe('warn');
    expect(texts(row)).toEqual(['这台电脑上没有、文档里也没带的字体：FZLTHJW。显示用的是替代字体']);
  });

  it('只带了用到的字，这台电脑上也没有', () => {
    const row = fontsRow(done([[font('MagSynthGeo', 'subset')]]));
    expect(row.state).toBe('warn');
    expect(texts(row)).toEqual([
      '只带了用到的字：MagSynthGeo。这台电脑上也没有这些字体，改字时会换成别的字体',
    ]);
  });

  it('只带了用到的字，这台电脑上有：只是说明', () => {
    const row = fontsRow(done([[font('SimSun', 'subset', '宋体')]]));
    expect(row.state).toBe('info');
    expect(texts(row)).toEqual([
      '只带了用到的字：宋体（SimSun）。这台电脑上有，改字没问题；别的电脑上没装的话，改字时会换成别的字体',
    ]);
  });

  it('都没有问题', () => {
    const row = fontsRow(done([[font('Helvetica', 'standard'), font('SimHei', 'embedded')]]));
    expect(row.state).toBe('ok');
    expect(texts(row)).toEqual(['字体没有问题']);
  });

  it('同名的合成一个；超过 6 款只写前 6 款和总数，悬停给全部', () => {
    const names = ['A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I'];
    const row = fontsRow(
      done([names.map((name) => font(name, 'missing')), [font('A', 'missing')]]),
    );
    expect(row.lines).toEqual([
      {
        text: '这台电脑上没有、文档里也没带的字体：A、B、C、D、E、F 等 9 款。显示用的是替代字体',
        title: 'A、B、C、D、E、F、G、H、I',
      },
    ]);
  });
});

const marks = (locked: number): PageObjectMarks => ({ page: 0, locked, textLayer: false });

describe('存为模板时的检查：锁定的对象', () => {
  it('在查时', () => {
    const row = locksRow(scanning(0, 3));
    expect(row.state).toBe('busy');
    expect(texts(row)).toEqual(['正在检查锁定的对象…']);
  });

  it('各页锁定的个数加起来', () => {
    const row = locksRow(done([marks(2), marks(0), marks(3)]));
    expect(row.state).toBe('info');
    expect(texts(row)).toEqual(['锁定了 5 个对象，从模板新建后它们不能被选中、修改']);
  });

  it('没有锁定的对象', () => {
    const row = locksRow(done([marks(0)]));
    expect(row.state).toBe('info');
    expect(texts(row)).toEqual(['没有锁定的对象。抬头、Logo 这类固定内容可以在图层面板里锁定']);
  });
});

describe('存为模板以后状态栏的话', () => {
  const stored: StoredTemplate = {
    id: 'user:1',
    name: '提单',
    category: '',
    builtin: false,
    overlay: false,
    pageCount: 1,
    pageWidth: 300,
    pageHeight: 400,
    thumbnail: null,
    folder: null,
    pending: false,
    problem: null,
    locked: false,
  };

  it('没写文字层、写了几页、有页没写进去', () => {
    expect(storedStatus(stored)).toEqual({ text: '已存储模板「提单」' });
    expect(storedStatus({ ...stored, writtenLayers: 2 })).toEqual({
      text: '已存储模板「提单」，写入了 2 页的文字层',
    });
    expect(storedStatus({ ...stored, skippedLayers: '第 1 页没写' })).toEqual({
      text: '已存储模板「提单」。第 1 页没写',
      tone: 'warning',
    });
  });
});
