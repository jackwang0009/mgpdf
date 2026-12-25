// 连添加内容都不行的页（`readOnly`）在引擎会话里：三处来的标记、3004 的提示、保存时的文字层。
import { ERROR_CODE, EVENT, METHOD } from '@magpdf/protocol';
import type { OcrApplyLayersParams, OcrPageParams } from '@magpdf/protocol';
import { describe, expect, it } from 'vitest';
import type { SeamSealRequest, ShapeRequest } from '../document/documentEditor';
import { format, t } from '../i18n';
import { createEditorStore } from '../store/editorStore';
import { EngineSession } from './engineSession';
import type { EngineSessionOptions } from './engineSession';
import { FAKE_READ_ONLY_REASON, FakeEngine } from './fakeEngine';
import type { FakePage } from './fakeEngine';

/** 第 1 页上的动作说的那一句。 */
const BLOCKED = format(t.overlayOnly.onPages, { pages: '1', reason: FAKE_READ_ONLY_REASON });
const MARKED = { reason: FAKE_READ_ONLY_REASON, readOnly: true };

const SHAPE: ShapeRequest = {
  shape: 'rect',
  from: { x: 10, y: 10 },
  to: { x: 60, y: 40 },
  fill: null,
  stroke: '#000000',
  lineWidth: 1,
  dash: 'solid',
};

function page(pageId: number, patch: Partial<FakePage> = {}): FakePage {
  return {
    pageId,
    width: 300,
    height: 440,
    rotate: 0,
    cropBox: [0, 0, 300, 440],
    objects: [],
    ...patch,
  };
}

async function flush(): Promise<void> {
  for (let i = 0; i < 8; i++) await new Promise((resolve) => setTimeout(resolve, 0));
}

async function attached(pages: FakePage[]) {
  const engine = new FakeEngine();
  const store = createEditorStore();
  const info = engine.open('提单.pdf', pages);
  const session = new EngineSession({
    transport: engine.transport,
    store,
    pickDocument: () => Promise.resolve(null),
    listDocuments: () => Promise.resolve([info]),
  });
  await session.attach();
  await flush();
  const overlay = (index: number) =>
    store.getState().documents['engine-1']!.snapshot.pages[index]!.overlayOnly;
  const status = () => store.getState().statusMessage;
  const editor = () => session.documentEditor('engine-1')!;
  return { engine, store, session, overlay, status, editor };
}

describe('EngineSession：连添加都不行的页', () => {
  it('页面信息、校验结论里的 readOnly 记到页面上；只能添加内容的页没有', async () => {
    const { engine, overlay } = await attached([
      page(20, { readOnly: true, checked: true }),
      page(21, { readOnly: true }),
      page(22, { overlayOnly: true, checked: true }),
    ]);
    expect(overlay(0)).toEqual(MARKED);
    expect(overlay(2)).not.toHaveProperty('readOnly');
    // 页面信息里还没有结论的页，结论推过来时记上
    expect(overlay(1)).toBeUndefined();
    engine.finishBackgroundCheck(1, 21);
    await flush();
    expect(overlay(1)).toEqual(MARKED);
  });

  it('还没校验完的页照旧让开始，引擎拒绝时说页码和原因，这一页记成只能查看', async () => {
    const { engine, overlay, status, editor } = await attached([page(20, { readOnly: true })]);
    expect(overlay(0)).toBeUndefined();
    editor().insertShape!(0, SHAPE);
    await flush();
    expect(engine.transport.sent(METHOD.EDIT_INSERT_SHAPE)).toHaveLength(1);
    expect(status()).toMatchObject({ text: BLOCKED, tone: 'warning' });
    expect(overlay(0)).toEqual(MARKED);
  });

  it('自己显示原因的命令（文字框）拿到同一句，不再另外弹', async () => {
    const { overlay, status, editor } = await attached([page(20, { readOnly: true })]);
    const failed: string[] = [];
    editor().placeComponent(
      0,
      'text',
      { x: 20, y: 20 },
      { content: '收货人', size: 12, color: '#000000', extra: {} },
      { failed: (message) => failed.push(message) },
    );
    await flush();
    expect(failed).toEqual([BLOCKED]);
    expect(status()?.text).not.toBe(BLOCKED);
    expect(overlay(0)).toEqual(MARKED);
  });

  it('改原有对象的命令也一样：没校验完就改字号，被拒后这一页记成只能查看', async () => {
    const { engine, overlay, editor } = await attached([
      page(20, {
        readOnly: true,
        objects: [
          {
            id: 1,
            kind: 'text',
            bbox: [20, 400, 120, 420],
            text: { content: 'BL NO. 0042', font: 'Helvetica', size: 10 },
          },
        ],
      }),
    ]);
    expect(overlay(0)).toBeUndefined();
    const failed: string[] = [];
    editor().setTextFont!('p0-1', { size: 18 }, { failed: (message) => failed.push(message) });
    await flush();
    expect(engine.transport.sent(METHOD.EDIT_SET_TEXT_FONT)).toHaveLength(1);
    expect(failed).toEqual([BLOCKED]);
    expect(overlay(0)).toEqual(MARKED);
  });

  it('一次写几页的命令被拒：说原因，请引擎校验那几页', async () => {
    const { engine, overlay, status, editor } = await attached([
      page(20),
      page(21, { readOnly: true }),
    ]);
    const request: SeamSealRequest = {
      pages: [0, 1],
      name: '公章.png',
      data: 'AAAA',
      edge: 'right',
      width: 100,
      top: null,
    };
    editor().placeSeamSeal!(request);
    await flush();
    expect(status()).toMatchObject({ text: FAKE_READ_ONLY_REASON, tone: 'warning' });
    expect(engine.transport.sent(METHOD.FIDELITY_CHECK).length).toBeGreaterThan(0);
    expect(overlay(1)).toEqual(MARKED);
    expect(overlay(0)).toBeUndefined();
  });

  it('知道了只能查看之后，改、删以前加的对象也不发给引擎，说引擎的原因', async () => {
    const image = {
      kind: 'image' as const,
      name: 'a.png',
      pixelWidth: 10,
      pixelHeight: 10,
      dpi: 72,
    };
    const { engine, status, editor } = await attached([
      page(20, {
        readOnly: true,
        checked: true,
        objects: [{ id: 1, kind: 'image', bbox: [10, 10, 60, 60], image }],
      }),
    ]);
    const failed: string[] = [];
    const feedback = { failed: (message: string) => failed.push(message) };
    editor().replaceImage!('p0-1', new File(['x'], 'b.png', { type: 'image/png' }), feedback);
    editor().setFill(['p0-1'], '#ff0000', feedback);
    editor().deleteObjects(['p0-1'], {}, feedback);
    await flush();
    expect(failed).toEqual([FAKE_READ_ONLY_REASON, FAKE_READ_ONLY_REASON, FAKE_READ_ONLY_REASON]);
    expect(status()).toBeNull();
    for (const method of [METHOD.EDIT_REPLACE_IMAGE, METHOD.EDIT_SET_STYLE, METHOD.EDIT_DELETE]) {
      expect(engine.transport.sent(method)).toEqual([]);
    }
  });

  it('3004 不带 readOnly（只能添加内容的页）照旧不弹提示', async () => {
    const { engine, status, editor } = await attached([page(20)]);
    const handle = engine.transport.handle;
    engine.transport.handle = (method, params) => {
      if (method !== METHOD.EDIT_INSERT_SHAPE) return handle(method, params);
      throw { code: ERROR_CODE.E_PAGE_OVERLAY_ONLY, message: '只能叠加' };
    };
    editor().insertShape!(0, SHAPE);
    await flush();
    expect(status()).toBeNull();
  });

  /** 两页扫描页，第 1 页连添加都不行；都已经识别完。 */
  async function scanned(options: Partial<EngineSessionOptions> = {}) {
    const engine = new FakeEngine();
    const store = createEditorStore();
    const info = engine.open('扫描件.pdf', [
      page(20, { kind: 'scan', readOnly: true, checked: true }),
      page(21, { kind: 'scan' }),
    ]);
    const handle = engine.transport.handle;
    engine.transport.handle = (method, params) => {
      if (method === METHOD.OCR_PAGE) {
        const p = params as OcrPageParams;
        return {
          docId: p.docId,
          pageId: p.pageId,
          version: 0,
          language: p.language,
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
          ],
          blocks: [{ kind: 'paragraph', lines: [0], text: 'B/L NO. MAG123' }],
          stamps: [],
          cached: false,
        };
      }
      if (method === METHOD.OCR_APPLY_LAYERS) {
        return { version: (params as OcrApplyLayersParams).baseVersion + 1 };
      }
      return handle(method, params);
    };
    const session = new EngineSession({
      transport: engine.transport,
      store,
      pickDocument: () => Promise.resolve(null),
      listDocuments: () => Promise.resolve([info]),
      ...options,
    });
    await session.attach();
    for (let i = 0; i < 4; i++) await flush();
    const ocr = store.getState().documents['engine-1']!.ocr!;
    expect([ocr[0]?.status, ocr[1]?.status]).toEqual(['done', 'done']);
    const written = () =>
      engine.transport
        .sent<OcrApplyLayersParams>(METHOD.OCR_APPLY_LAYERS)
        .map((params) => params.pages.map((each) => each.pageId));
    return { engine, store, session, written };
  }

  const SKIPPED = format(t.ocr.layerSkipped, { blocked: BLOCKED });

  it('保存时写文字层：连添加都不行的页跳过，照常保存，状态栏说哪一页没写', async () => {
    const { engine, store, session, written } = await scanned();
    expect(await session.saveDocument('engine-1', false)).toBe(true);
    expect(written()).toEqual([[21]]);
    expect(engine.transport.sent(METHOD.DOC_SAVE)).toHaveLength(1);
    expect(store.getState().statusMessage).toMatchObject({
      tone: 'warning',
      text: format(t.host.savedLayersSkipped, {
        saved: format(t.host.savedWithLayers, { name: '扫描件.pdf', n: 1 }),
        skipped: SKIPPED,
      }),
    });
  });

  it('优化保存一样跳过，做完时接着说哪一页没写', async () => {
    const { engine, store, session, written } = await scanned({
      optimizeSave: async (_docId, prepare) => {
        await prepare();
        return { jobId: 61, name: '扫描件-优化.pdf' };
      },
      cancelJob: () => Promise.resolve(),
    });
    expect(await session.optimizeSave!('engine-1')).toBe(true);
    expect(written()).toEqual([[21]]);
    engine.transport.emit(EVENT.JOB_DONE, {
      jobId: 61,
      kind: 'optimize',
      document: null,
      pages: 2,
      optimized: { before: 3 * 1024 * 1024, after: 1024 * 1024, fallback: false },
    });
    const done =
      format(t.optimize.done, { name: '扫描件-优化.pdf', size: '1.0 MB', before: '3.0 MB' }) +
      format(t.optimize.layers, { n: 1 });
    expect(store.getState().statusMessage).toMatchObject({
      tone: 'warning',
      text: format(t.host.savedLayersSkipped, { saved: done, skipped: SKIPPED }),
    });
  });
});
