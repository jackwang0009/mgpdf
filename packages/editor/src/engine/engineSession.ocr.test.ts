import { ERROR_CODE, EVENT, METHOD } from '@magpdf/protocol';
import type {
  DocChanged,
  DocSaveResult,
  EditResult,
  OcrApplyLayerParams,
  OcrApplyLayersParams,
  OcrPageKind,
  OcrPageKindsParams,
  OcrPageParams,
  OcrPageResult,
} from '@magpdf/protocol';
import { describe, expect, it } from 'vitest';
import { format, t } from '../i18n';
import { DEFAULT_SETTINGS } from '../settings';
import { createEditorStore } from '../store/editorStore';
import { EngineSession } from './engineSession';
import type { EngineSessionOptions } from './engineSession';
import { FakeEngine } from './fakeEngine';

/** 等在途的请求、应答和事件都走完。 */
async function flush(): Promise<void> {
  for (let i = 0; i < 6; i++) await new Promise((resolve) => setTimeout(resolve, 0));
}

/**
 * 接进一份文档，页的 pageId 从 20 起，`kinds` 是每页在 `ocr.pageKinds` 里的类型（默认两页普通页面）。
 * `ocr.page` 按 `answer` 应答，`ocr.applyLayer` 按 `layer` 应答。
 */
async function attached(
  answer: (params: OcrPageParams) => OcrPageResult | Promise<OcrPageResult>,
  layer?: (params: OcrApplyLayerParams) => EditResult,
  kinds: readonly OcrPageKind[] = ['regular', 'regular'],
  options: Partial<EngineSessionOptions> = {},
) {
  const engine = new FakeEngine();
  const store = createEditorStore();
  const page = (pageId: number, kind: OcrPageKind) => ({
    pageId,
    width: 300,
    height: 400,
    rotate: 0,
    cropBox: [0, 0, 300, 400] as [number, number, number, number],
    objects: [],
    kind,
  });
  const info = engine.open(
    '扫描件.pdf',
    kinds.map((kind, index) => page(20 + index, kind)),
  );
  const handle = engine.transport.handle;
  engine.transport.handle = (method, params) =>
    method === METHOD.OCR_PAGE
      ? answer(params as OcrPageParams)
      : method === METHOD.OCR_APPLY_LAYER && layer
        ? layer(params as OcrApplyLayerParams)
        : handle(method, params);
  const session = new EngineSession({
    transport: engine.transport,
    store,
    pickDocument: () => Promise.resolve(null),
    listDocuments: () => Promise.resolve([info]),
    ...options,
  });
  await session.attach();
  await flush();
  const ocr = () => store.getState().documents['engine-1']!.ocr ?? {};
  return { engine, store, session, ocr };
}

/** `ocr.page` 先不应答，测试调 `release` 才按顺序一条一条应答。 */
function heldAnswers() {
  const waiting: (() => void)[] = [];
  return {
    answer: (params: OcrPageParams) =>
      new Promise<OcrPageResult>((resolve) => waiting.push(() => resolve(result(params)))),
    async release() {
      waiting.shift()?.();
      await flush();
    },
  };
}

function result(params: OcrPageParams, version = 0): OcrPageResult {
  return {
    docId: params.docId,
    pageId: params.pageId,
    version,
    language: params.language,
    lines: [
      {
        text: 'B/L NO. MAG123',
        quad: [
          [10, 20],
          [110, 20],
          [110, 34],
          [10, 34],
        ],
        confidence: 0.97,
        lowConfidence: false,
        chars: [],
        lowChars: [],
      },
      {
        text: '收货人',
        quad: [
          [10, 40],
          [60, 40],
          [60, 52],
          [10, 52],
        ],
        confidence: 0.6,
        lowConfidence: true,
        chars: [],
        lowChars: [],
      },
    ],
    blocks: [
      { kind: 'paragraph', lines: [0], text: 'B/L NO. MAG123' },
      { kind: 'paragraph', lines: [1], text: '收货人' },
    ],
    stamps: [],
    cached: false,
  };
}

describe('EngineSession：识别文字', () => {
  it('按页的 pageId 和语言请求 ocr.page，行框换成页面坐标的点，记进 store', async () => {
    const { engine, session, ocr } = await attached((params) => result(params));
    const pending = session.recognizePage('engine-1', 1, 'english');
    expect(ocr()[1]).toEqual({ status: 'running', language: 'english' });
    await pending;
    expect(engine.transport.sent(METHOD.OCR_PAGE)).toEqual([
      { docId: 1, pageId: 21, language: 'english' },
    ]);
    const page = ocr()[1];
    expect(page).toMatchObject({ status: 'done', language: 'english', stale: false });
    expect(page?.status === 'done' && page.lines).toEqual([
      {
        text: 'B/L NO. MAG123',
        quad: [
          { x: 10, y: 20 },
          { x: 110, y: 20 },
          { x: 110, y: 34 },
          { x: 10, y: 34 },
        ],
        confidence: 0.97,
        lowConfidence: false,
        chars: [],
        lowChars: [],
      },
      expect.objectContaining({ text: '收货人', lowConfidence: true }),
    ]);
    expect(ocr()[1]).toMatchObject({
      blocks: [{ kind: 'paragraph' }, { kind: 'paragraph' }],
      stamps: [],
    });
  });

  /** 印章里的字排在最前、表格里的排在段落前面：写进文件时照读的先后排。 */
  function layoutResult(params: OcrPageParams): OcrPageResult {
    const at = (y: number): OcrPageResult['lines'][number]['quad'] => [
      [10, y],
      [50, y],
      [50, y + 12],
      [10, y + 12],
    ];
    const line = (text: string, y: number) => ({
      text,
      quad: at(y),
      confidence: 0.9,
      lowConfidence: false,
      chars: Array.from(text, (_, i): [number, number] => [i / text.length, (i + 1) / text.length]),
      lowChars: [0],
    });
    return {
      ...result(params),
      lines: [line('业务章', 300), line('件数', 100), line('收货人', 20), line('公司', 40)],
      blocks: [
        { kind: 'paragraph', lines: [2, 3], text: '收货人公司' },
        {
          kind: 'table',
          quad: at(100),
          rows: 1,
          columns: 1,
          cells: [
            {
              row: 0,
              column: 0,
              rowSpan: 1,
              columnSpan: 1,
              quad: at(100),
              lines: [1],
              text: '件数',
            },
          ],
        },
      ],
      stamps: [{ quad: at(300), shape: 'round', ink: 'red', lines: [0] }],
    };
  }

  it('版面记进 store；写文字层照段落、表格、印章的先后送每一行，带上每个字的位置', async () => {
    const { engine, session, ocr } = await attached(layoutResult, (params) => ({
      version: params.baseVersion + 1,
    }));
    await session.recognizePage('engine-1', 0, 'mixed');
    const company = {
      text: '公司',
      chars: [
        [0, 0.5],
        [0.5, 1],
      ],
      lowChars: [0],
    };
    expect(ocr()[0]).toMatchObject({
      lines: expect.arrayContaining([expect.objectContaining(company)]),
      blocks: [
        { kind: 'paragraph' },
        { kind: 'table', quad: [{ x: 10, y: 100 }, {}, {}, {}], cells: [{ lines: [1] }] },
      ],
      stamps: [{ quad: [{ x: 10, y: 300 }, {}, {}, {}], shape: 'round', ink: 'red' }],
    });
    await session.applyOcrLayer('engine-1', 0);
    const [sent] = engine.transport.sent<OcrApplyLayerParams>(METHOD.OCR_APPLY_LAYER);
    expect(sent!.lines.map((line) => line.text)).toEqual(['收货人', '公司', '件数', '业务章']);
    expect(sent!.lines[1]!.chars).toEqual([
      [0, 0.5],
      [0.5, 1],
    ]);
  });

  it('结果取自识别缓存时记下来，状态写“取自识别缓存”', async () => {
    const { session, ocr } = await attached((params) => ({ ...result(params), cached: true }));
    await session.recognizePage('engine-1', 0, 'mixed');
    expect(ocr()[0]).toMatchObject({ status: 'done', cached: true });
  });

  it('清空识别缓存：状态栏说删了多少；是空的也说一声；失败弹提示', async () => {
    const { engine, session, store } = await attached((params) => result(params));
    const handle = engine.transport.handle;
    const answers: unknown[] = [
      { files: 3, bytes: 3 * 1024 * 1024 },
      { files: 0, bytes: 0 },
      { code: 2007, message: '拒绝访问' },
    ];
    engine.transport.handle = (method, params) => {
      if (method !== METHOD.OCR_CLEAR_CACHE) return handle(method, params);
      const answer = answers.shift() as { code?: number };
      if (answer.code) throw answer;
      return answer;
    };
    const notices: unknown[] = [];
    session.onNotice((notice) => notices.push(notice));
    await session.clearOcrCache();
    expect(store.getState().statusMessage?.text).toBe(
      format(t.ocr.cacheCleared, { n: 3, size: '3.0 MB' }),
    );
    await session.clearOcrCache();
    expect(store.getState().statusMessage?.text).toBe(t.ocr.cacheEmpty);
    await session.clearOcrCache();
    expect(notices).toEqual([
      { kind: 'error', message: format(t.ocr.cacheClearFailed, { reason: '拒绝访问' }) },
    ]);
    expect(engine.transport.sent(METHOD.OCR_CLEAR_CACHE)).toEqual([{}, {}, {}]);
  });

  it('识别失败：原因记在这一页上，不抛出', async () => {
    const { session, ocr } = await attached(() => {
      throw { code: ERROR_CODE.E_OCR_UNAVAILABLE, message: '未找到本机 OCR 模型目录' };
    });
    await session.recognizePage('engine-1', 0, 'mixed');
    expect(ocr()[0]).toEqual({
      status: 'failed',
      language: 'mixed',
      message: '未找到本机 OCR 模型目录',
    });
  });

  it('识别期间这一页改了，或者识别之后才改，结果都标成可能过时；别的页改了不算', async () => {
    const { engine, session, ocr } = await attached((params) => result(params));
    const changed = (pageId: number, version: number) =>
      engine.transport.emit(EVENT.DOC_CHANGED, {
        docId: 1,
        version,
        changes: [{ pageId, added: [], removed: [], modified: [] }],
        pagesChanged: false,
      } satisfies DocChanged);

    const release = engine.transport.hold(METHOD.OCR_PAGE);
    const first = session.recognizePage('engine-1', 0, 'mixed');
    await flush();
    changed(21, 1);
    release();
    await first;
    expect(ocr()[0]).toMatchObject({ status: 'done', stale: false });

    const hold = engine.transport.hold(METHOD.OCR_PAGE);
    const second = session.recognizePage('engine-1', 1, 'mixed');
    await flush();
    changed(21, 2);
    hold();
    await second;
    expect(ocr()[1]).toMatchObject({ status: 'done', stale: true });

    changed(20, 3);
    await flush();
    expect(ocr()[0]).toMatchObject({ status: 'done', stale: true });
  });

  it.each([
    ['事件先到', true],
    ['应答先到', false],
  ])(
    '写文字层：带上识别出的行发 ocr.applyLayer；这一步不让识别结果过时，之后再改才算（%s）',
    async (_, eventFirst) => {
      const { engine, store, session, ocr } = await attached(
        (params) => result(params),
        (params) => {
          const version = params.baseVersion + 1;
          const event: DocChanged = {
            docId: params.docId,
            version,
            changes: [{ pageId: params.pageId, added: [9], removed: [], modified: [] }],
            pagesChanged: false,
          };
          if (eventFirst) engine.transport.emit(EVENT.DOC_CHANGED, event);
          else setTimeout(() => engine.transport.emit(EVENT.DOC_CHANGED, event), 0);
          return { version };
        },
      );
      await session.recognizePage('engine-1', 1, 'english');
      await session.applyOcrLayer('engine-1', 1);
      await flush();
      expect(engine.transport.sent(METHOD.OCR_APPLY_LAYER)).toEqual([
        {
          docId: 1,
          baseVersion: 0,
          pageId: 21,
          language: 'english',
          lines: [
            {
              text: 'B/L NO. MAG123',
              quad: [
                [10, 20],
                [110, 20],
                [110, 34],
                [10, 34],
              ],
            },
            {
              text: '收货人',
              quad: [
                [10, 40],
                [60, 40],
                [60, 52],
                [10, 52],
              ],
            },
          ],
        },
      ]);
      expect(ocr()[1]).toMatchObject({ status: 'done', stale: false });
      expect(store.getState().statusMessage?.text).toBe('第 2 页已写入文字层，保存后生效');
      expect(store.getState().documents['engine-1']!.snapshot.dirty).toBe(true);

      engine.transport.emit(EVENT.DOC_CHANGED, {
        docId: 1,
        version: 2,
        changes: [{ pageId: 21, added: [], removed: [], modified: [] }],
        pagesChanged: false,
      } satisfies DocChanged);
      await flush();
      expect(ocr()[1]).toMatchObject({ status: 'done', stale: true });
    },
  );

  it('还没有识别出文字的页不写文字层', async () => {
    const { engine, session } = await attached(
      (params) => ({ ...result(params), lines: [] }),
      () => ({ version: 1 }),
    );
    await session.applyOcrLayer('engine-1', 0);
    await session.recognizePage('engine-1', 0, 'mixed');
    await session.applyOcrLayer('engine-1', 0);
    expect(engine.transport.sent(METHOD.OCR_APPLY_LAYER)).toEqual([]);
  });

  it('打开后问清哪些页是扫描页，后台一页一页识别：当前页优先，然后往后，最后回头', async () => {
    const held = heldAnswers();
    const { engine, store, ocr } = await attached(held.answer, undefined, [
      'scan',
      'scan',
      'scan',
      'scanWithText',
      'scan',
    ]);
    expect(store.getState().documents['engine-1']!.ocrAuto).toEqual({
      scanPages: [0, 1, 2, 4],
      checked: true,
      paused: false,
    });
    const asked = () => engine.transport.sent<OcrPageParams>(METHOD.OCR_PAGE);
    expect(asked()).toEqual([{ docId: 1, pageId: 20, language: 'mixed' }]);
    expect(ocr()[0]).toEqual({ status: 'running', language: 'mixed' });

    // 识别第 1 页期间翻到第 3 页：下一页识别第 3 页，再往后跳过有文字层的第 4 页，最后回头识别第 2 页
    store.getState().setCurrentPage('engine-1', 2);
    for (let i = 0; i < 4; i++) await held.release();
    expect(asked().map((params) => params.pageId)).toEqual([20, 22, 24, 21]);
    expect(Object.keys(ocr())).toEqual(['0', '1', '2', '4']);
    expect(Object.values(ocr()).every((state) => state.status === 'done')).toBe(true);
  });

  it('偏好设置关了“打开扫描件时自动识别”：认出扫描页，但后台识别一开始就是暂停的', async () => {
    const engine = new FakeEngine();
    const store = createEditorStore();
    store.getState().setSettings({ ...DEFAULT_SETTINGS, ocrAutoStart: false });
    const info = engine.open('扫描件.pdf', [
      {
        pageId: 20,
        width: 300,
        height: 400,
        rotate: 0,
        cropBox: [0, 0, 300, 400],
        objects: [],
        kind: 'scan',
      },
    ]);
    const session = new EngineSession({
      transport: engine.transport,
      store,
      pickDocument: () => Promise.resolve(null),
      listDocuments: () => Promise.resolve([info]),
    });
    await session.attach();
    for (let i = 0; i < 3; i++) await flush();
    expect(store.getState().documents['engine-1']!.ocrAuto).toEqual({
      scanPages: [0],
      checked: true,
      paused: true,
    });
    expect(engine.transport.sent(METHOD.OCR_PAGE)).toEqual([]);
  });

  it('暂停：正在识别的这一页识别完就停；继续接着识别下一页', async () => {
    const held = heldAnswers();
    const { engine, store, ocr } = await attached(held.answer, undefined, ['scan', 'scan']);
    store.getState().setOcrAutoPaused('engine-1', true);
    await held.release();
    expect(ocr()[0]).toMatchObject({ status: 'done' });
    expect(engine.transport.sent(METHOD.OCR_PAGE)).toHaveLength(1);

    store.getState().setOcrAutoPaused('engine-1', false);
    await flush();
    expect(engine.transport.sent<OcrPageParams>(METHOD.OCR_PAGE)[1]?.pageId).toBe(21);
    await held.release();
    expect(ocr()[1]).toMatchObject({ status: 'done' });
  });

  it('手动识别排在后台识别前面，引擎不会撞上“正在识别”；这一页已经在识别时什么也不做', async () => {
    const held = heldAnswers();
    const { engine, session, ocr } = await attached(held.answer, undefined, [
      'scan',
      'regular',
      'scan',
    ]);
    let finished = false;
    const manual = session.recognizePage('engine-1', 1, 'english').then(() => {
      finished = true;
    });
    expect(ocr()[1]).toEqual({ status: 'running', language: 'english' });
    await session.recognizePage('engine-1', 0, 'english');
    await flush();
    expect(engine.transport.sent(METHOD.OCR_PAGE)).toHaveLength(1);

    await held.release();
    expect(engine.transport.sent(METHOD.OCR_PAGE)).toEqual([
      { docId: 1, pageId: 20, language: 'mixed' },
      { docId: 1, pageId: 21, language: 'english' },
    ]);
    expect(finished).toBe(false);
    await held.release();
    await manual;
    expect(ocr()[1]).toMatchObject({ status: 'done', language: 'english' });
    expect(engine.transport.sent<OcrPageParams>(METHOD.OCR_PAGE)[2]?.pageId).toBe(22);
    await held.release();
  });

  it('OCR 不可用：这一页记下原因，这份文档的自动识别暂停，不再一页页地试', async () => {
    const { engine, store, ocr } = await attached(
      () => {
        throw { code: ERROR_CODE.E_OCR_UNAVAILABLE, message: 'OCR 模型或运行时不可用' };
      },
      undefined,
      ['scan', 'scan'],
    );
    expect(ocr()[0]).toEqual({
      status: 'failed',
      language: 'mixed',
      message: 'OCR 模型或运行时不可用',
    });
    expect(store.getState().documents['engine-1']!.ocrAuto?.paused).toBe(true);
    expect(engine.transport.sent(METHOD.OCR_PAGE)).toHaveLength(1);
  });

  it('扫描页分批问；普通页面不自动识别', async () => {
    const kinds: OcrPageKind[] = Array.from({ length: 18 }, () => 'regular');
    kinds[17] = 'scan';
    const { engine, store, ocr } = await attached((params) => result(params), undefined, kinds);
    const batches = engine.transport.sent<OcrPageKindsParams>(METHOD.OCR_PAGE_KINDS);
    expect(batches.map((params) => params.pageIds.length)).toEqual([16, 2]);
    expect(store.getState().documents['engine-1']!.ocrAuto).toEqual({
      scanPages: [17],
      checked: true,
      paused: false,
    });
    expect(engine.transport.sent<OcrPageParams>(METHOD.OCR_PAGE).map((p) => p.pageId)).toEqual([
      37,
    ]);
    expect(Object.keys(ocr())).toEqual(['17']);
  });

  it('文档在识别期间关掉了：结果丢掉', async () => {
    const { engine, store, session } = await attached((params) => result(params));
    const release = engine.transport.hold(METHOD.OCR_PAGE);
    const pending = session.recognizePage('engine-1', 0, 'mixed');
    await flush();
    store.getState().closeDocument('engine-1');
    release();
    await pending;
    expect(store.getState().documents['engine-1']).toBeUndefined();
  });
});

describe('EngineSession：保存时写入文字层', () => {
  /**
   * 四页：前三页是扫描页（后台识别完），第 4 页是普通页面。`ocr.applyLayer`、`ocr.applyLayers` 版本号加 1，
   * 推 `doc.changed`；`ocr.applyLayers` 给了 `layers` 就按它应答。`order` 记下写文字层和保存的先后。
   */
  async function scanned(
    options: Partial<EngineSessionOptions> = {},
    layers?: (params: OcrApplyLayersParams) => EditResult,
  ) {
    const order: string[] = [];
    // 假引擎在 attached 里才建出来，应答要用它推事件
    const late: { engine?: FakeEngine } = {};
    const changed = (docId: number, version: number, pageIds: readonly number[]) => {
      const event: DocChanged = {
        docId,
        version,
        changes: pageIds.map((pageId) => ({ pageId, added: [9], removed: [], modified: [] })),
        pagesChanged: false,
      };
      late.engine!.transport.emit(EVENT.DOC_CHANGED, event);
      return { version };
    };
    const context = await attached(
      (params) => result(params),
      (params) => changed(params.docId, params.baseVersion + 1, [params.pageId]),
      ['scan', 'scan', 'scan', 'regular'],
      options,
    );
    const engine = context.engine;
    late.engine = engine;
    const handle = engine.transport.handle;
    engine.transport.handle = (method, params) => {
      if (method === METHOD.DOC_SAVE) order.push(method);
      if (method !== METHOD.OCR_APPLY_LAYERS) return handle(method, params);
      order.push(method);
      const p = params as OcrApplyLayersParams;
      if (layers) return layers(p);
      return changed(
        p.docId,
        p.baseVersion + 1,
        p.pages.map((page) => page.pageId),
      );
    };
    for (let i = 0; i < 4; i++) await flush();
    expect([0, 1, 2].map((index) => context.ocr()[index]?.status)).toEqual([
      'done',
      'done',
      'done',
    ]);
    const written = () =>
      engine.transport
        .sent<OcrApplyLayersParams>(METHOD.OCR_APPLY_LAYERS)
        .map((params) => params.pages.map((page) => page.pageId));
    return { ...context, order, written };
  }

  it('识别过的扫描页一起写成一步，再保存；写过的、可能过时的、普通页面不写；重新识别过的再写', async () => {
    const { engine, store, session, ocr, order, written } = await scanned();
    await session.applyOcrLayer('engine-1', 2);
    await session.recognizePage('engine-1', 3, 'mixed');
    store.getState().markOcrStale('engine-1', [1]);

    expect(await session.saveDocument('engine-1', false)).toBe(true);
    expect(written()).toEqual([[20]]);
    expect(engine.transport.sent<OcrApplyLayersParams>(METHOD.OCR_APPLY_LAYERS)[0]).toMatchObject({
      docId: 1,
      baseVersion: 1,
      pages: [
        { pageId: 20, language: 'mixed', lines: [{ text: 'B/L NO. MAG123' }, { text: '收货人' }] },
      ],
    });
    expect(order).toEqual([METHOD.OCR_APPLY_LAYERS, METHOD.DOC_SAVE]);
    expect(store.getState().statusMessage?.text).toBe(
      format(t.host.savedWithLayers, { name: '扫描件.pdf', n: 1 }),
    );
    await flush();
    expect(ocr()[0]).toMatchObject({ status: 'done', stale: false });

    await session.saveDocument('engine-1', false);
    expect(written()).toEqual([[20]]);
    expect(store.getState().statusMessage?.text).toBe(format(t.host.saved, { name: '扫描件.pdf' }));

    await session.recognizePage('engine-1', 0, 'english');
    await session.recognizePage('engine-1', 1, 'mixed');
    await session.saveDocument('engine-1', false);
    expect(written()).toEqual([[20], [20, 21]]);
  });

  it('关掉“保存时写入文字层”就不写', async () => {
    const { store, session, written } = await scanned();
    store.getState().setSettings({ ...DEFAULT_SETTINGS, ocrWriteOnSave: false });
    expect(await session.saveDocument('engine-1', false)).toBe(true);
    expect(written()).toEqual([]);
    expect(store.getState().statusMessage?.text).toBe(format(t.host.saved, { name: '扫描件.pdf' }));
  });

  it('另存为：用户选好了地方才写，取消了不写', async () => {
    const answer: { result: DocSaveResult | null } = { result: null };
    const { store, session, written } = await scanned({
      saveDocumentAs: async (_docId, prepare) => {
        if (!answer.result) return null;
        await prepare();
        return answer.result;
      },
    });
    expect(await session.saveDocument('engine-1', true)).toBe(false);
    expect(written()).toEqual([]);

    answer.result = { path: 'D:\\新.pdf', title: '新.pdf', bytes: 1, dropped: 0, mode: 'full' };
    expect(await session.saveDocument('engine-1', true)).toBe(true);
    expect(written()).toEqual([[20, 21, 22]]);
    expect(store.getState().statusMessage?.text).toBe(
      format(t.host.savedWithLayers, { name: '新.pdf', n: 3 }),
    );
  });

  it('优化保存照另存为的顺序：选好了地方才写文字层，再起任务，做完说写了几页', async () => {
    /** 主进程两步（选位置、起任务）时各写过哪些页 */
    const seen: number[][][] = [];
    let written = (): number[][] => [];
    const context = await scanned({
      optimizeSave: async (_docId, prepare) => {
        seen.push(written());
        await prepare();
        seen.push(written());
        return { jobId: 61, name: '扫描件-优化.pdf' };
      },
      cancelJob: () => Promise.resolve(),
    });
    written = context.written;
    const { engine, store, session } = context;
    expect(await session.optimizeSave!('engine-1')).toBe(true);
    expect(seen).toEqual([[], [[20, 21, 22]]]);
    engine.transport.emit(EVENT.JOB_DONE, {
      jobId: 61,
      kind: 'optimize',
      document: null,
      pages: 4,
      optimized: { before: 3 * 1024 * 1024, after: 1024 * 1024, fallback: false },
    });
    expect(store.getState().statusMessage?.text).toBe(
      format(t.optimize.done, { name: '扫描件-优化.pdf', size: '1.0 MB', before: '3.0 MB' }) +
        format(t.optimize.layers, { n: 3 }),
    );
  });

  it('优化保存取消了选位置：不写文字层，文档什么都不变', async () => {
    const { store, session, written } = await scanned({
      // 主进程选位置那一步是 false：`prepare` 不会调
      optimizeSave: () => Promise.resolve(null),
      cancelJob: () => Promise.resolve(),
    });
    const notices: unknown[] = [];
    session.onNotice((notice) => notices.push(notice));
    expect(await session.optimizeSave!('engine-1')).toBe(false);
    expect(written()).toEqual([]);
    expect(store.getState().documents['engine-1']!.snapshot.dirty).toBe(false);
    expect(store.getState().statusMessage).toBeNull();
    expect(store.getState().runningJob).toBeNull();
    expect(notices).toEqual([]);
  });

  it('写文字层失败：提示原因，照样保存', async () => {
    const { session, order, store } = await scanned({}, () => {
      throw { code: 2004, message: '页面不能修改' };
    });
    const notices: unknown[] = [];
    session.onNotice((notice) => notices.push(notice));
    expect(await session.saveDocument('engine-1', false)).toBe(true);
    expect(order).toEqual([METHOD.OCR_APPLY_LAYERS, METHOD.DOC_SAVE]);
    expect(notices).toEqual([
      { kind: 'error', message: format(t.ocr.layerFailedOnSave, { reason: '页面不能修改' }) },
    ]);
    expect(store.getState().statusMessage?.text).toBe(format(t.host.saved, { name: '扫描件.pdf' }));
  });
});
