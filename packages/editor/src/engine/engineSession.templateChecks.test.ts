import { ERROR_CODE, EVENT, METHOD } from '@magpdf/protocol';
import type { OcrApplyLayersParams, OcrPageParams, OcrPageResult } from '@magpdf/protocol';
import { describe, expect, it } from 'vitest';
import { format, t } from '../i18n';
import { DEFAULT_SETTINGS } from '../settings';
import { createEditorStore } from '../store/editorStore';
import { EngineSession } from './engineSession';
import type { HostTemplateEntry } from './engineSession';
import { FAKE_READ_ONLY_REASON, FakeEngine } from './fakeEngine';
import type { FakeObject, FakePage } from './fakeEngine';

/** 等在途的请求、应答和事件都走完。 */
async function flush(): Promise<void> {
  for (let i = 0; i < 6; i++) await new Promise((resolve) => setTimeout(resolve, 0));
}

const ENTRY: HostTemplateEntry = {
  id: 'user:1',
  name: '提单',
  category: '货代',
  pageCount: 2,
  pageWidth: 300,
  pageHeight: 400,
  thumbnail: null,
};

/** 一页上识别出一行字 */
function recognized(params: OcrPageParams): OcrPageResult {
  return {
    docId: params.docId,
    pageId: params.pageId,
    version: 0,
    language: params.language,
    lines: [
      {
        text: '收货人',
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
    blocks: [{ kind: 'paragraph', lines: [0], text: '收货人' }],
    stamps: [],
    cached: false,
  };
}

const path = (id: number, more: Partial<FakeObject> = {}): FakeObject => ({
  id,
  kind: 'path',
  bbox: [10, 10, 60, 60],
  ...more,
});

/**
 * 接进一份文档，页的 pageId 从 20 起，自动识别关掉。`order` 记下写文字层、存模板的先后；`layers` 给了就按它应答
 * `ocr.applyLayers`（缺省版本号加 1）。
 */
async function attached(
  pages: readonly Partial<FakePage>[],
  layers?: (params: OcrApplyLayersParams) => unknown,
) {
  const engine = new FakeEngine();
  const store = createEditorStore();
  store.getState().setSettings({ ...DEFAULT_SETTINGS, ocrAutoStart: false });
  const info = engine.open(
    '提单.pdf',
    pages.map((page, index) => ({
      pageId: 20 + index,
      width: 300,
      height: 400,
      rotate: 0,
      cropBox: [0, 0, 300, 400],
      objects: [],
      ...page,
    })),
  );
  const order: string[] = [];
  const handle = engine.transport.handle;
  engine.transport.handle = (method, params) => {
    if (method === METHOD.OCR_PAGE) return recognized(params as OcrPageParams);
    if (method === METHOD.OCR_APPLY_LAYERS) {
      order.push(method);
      const p = params as OcrApplyLayersParams;
      return layers ? layers(p) : { version: p.baseVersion + 1 };
    }
    return handle(method, params);
  };
  const session = new EngineSession({
    transport: engine.transport,
    store,
    pickDocument: () => Promise.resolve(null),
    listDocuments: () => Promise.resolve([info]),
    listTemplates: () => Promise.resolve([]),
    createDocument: () => Promise.reject(new Error('这个用例用不到')),
    storeTemplate: () => {
      order.push('store_template');
      return Promise.resolve(ENTRY);
    },
  });
  const notices: unknown[] = [];
  session.onNotice((notice) => notices.push(notice));
  await session.attach();
  await flush();
  const editor = session.documentEditor('engine-1')!;
  return { engine, store, session, editor, order, notices };
}

describe('EngineSession：存为模板时的检查', () => {
  it('校验页面能不能改：请引擎校验，再从快照读结论；不改文档、不出撤销记录', async () => {
    const { engine, store, editor } = await attached([
      {},
      { overlayOnly: true },
      { readOnly: true },
    ]);
    const before = store.getState().documents['engine-1']!;
    expect(await editor.checkFidelity!([0, 1, 2])).toEqual([
      { page: 0, editable: 'full' },
      { page: 1, editable: 'addOnly' },
      { page: 2, editable: 'viewOnly' },
    ]);
    expect(engine.transport.sent(METHOD.FIDELITY_CHECK)).toEqual([
      { docId: 1, pageIds: [20, 21, 22] },
    ]);
    await flush();
    const after = store.getState().documents['engine-1']!;
    expect(after.snapshot.version).toBe(before.snapshot.version);
    expect(after.history).toBe(before.history);
    expect(after.currentPage).toBe(0);
    // 结论和后台校验一样记进了界面
    expect(after.snapshot.pages[1]!.overlayOnly).toBeDefined();
  });

  it('数锁定的对象：锁着的组按里面的对象数，套打底图、只在这次打开锁的不算；顺带说有没有文字层', async () => {
    const group = { id: '0000000a', locked: true };
    const { store, editor } = await attached([
      {
        objects: [
          path(1, { backdrop: true }),
          path(2, { locked: true }),
          path(3, { groups: [group] }),
          path(4, { groups: [group] }),
          path(5),
          path(6, { ocrText: true }),
        ],
      },
      { objects: [path(8)] },
    ]);
    store.getState().setLocked('engine-1', ['p0-5'], true);
    expect(await editor.objectMarks!([0, 1])).toEqual([
      { page: 0, locked: 3, textLayer: true },
      { page: 1, locked: 0, textLayer: false },
    ]);
  });

  it('引擎正在重启时拒绝（对话框那边停着不报错）', async () => {
    const { engine, editor } = await attached([{}]);
    engine.transport.emit(EVENT.ENGINE_RESTARTING, {});
    await expect(editor.checkFidelity!([0])).rejects.toMatchObject({
      code: ERROR_CODE.E_ENGINE_RESTARTED,
    });
    await expect(editor.objectMarks!([0])).rejects.toMatchObject({
      code: ERROR_CODE.E_ENGINE_RESTARTED,
    });
  });
});

describe('EngineSession：存为模板时写入文字层', () => {
  it('先把认好的扫描页写成文字层，再存；返回写了几页', async () => {
    const { engine, session, order } = await attached([{ kind: 'scan' }, { kind: 'scan' }, {}]);
    await session.recognizePage('engine-1', 0, 'mixed');
    await session.recognizePage('engine-1', 1, 'mixed');
    const stored = await session.templates!.store('engine-1', '提单', '货代');
    expect(order).toEqual([METHOD.OCR_APPLY_LAYERS, 'store_template']);
    expect(engine.transport.sent<OcrApplyLayersParams>(METHOD.OCR_APPLY_LAYERS)[0]!.pages).toEqual([
      expect.objectContaining({ pageId: 20 }),
      expect.objectContaining({ pageId: 21 }),
    ]);
    expect(stored).toMatchObject({ name: '提单', writtenLayers: 2 });
    expect(stored.skippedLayers).toBeUndefined();

    // 写过的不再写
    const again = await session.templates!.store('engine-1', '提单', '货代', { replace: true });
    expect(again.writtenLayers).toBeUndefined();
    expect(engine.transport.sent(METHOD.OCR_APPLY_LAYERS)).toHaveLength(1);
  });

  it('偏好设置里关掉“保存时写入文字层”就不写', async () => {
    const { store, session, order } = await attached([{ kind: 'scan' }]);
    store
      .getState()
      .setSettings({ ...DEFAULT_SETTINGS, ocrAutoStart: false, ocrWriteOnSave: false });
    await session.recognizePage('engine-1', 0, 'mixed');
    const stored = await session.templates!.store('engine-1', '提单', '货代');
    expect(order).toEqual(['store_template']);
    expect(stored.writtenLayers).toBeUndefined();
  });

  it('写不成照样存，存好以后提示原因', async () => {
    const { session, order, notices } = await attached([{ kind: 'scan' }], () => {
      throw { code: ERROR_CODE.E_INVALID_ARGUMENT, message: '这一页没有可见区域' };
    });
    await session.recognizePage('engine-1', 0, 'mixed');
    const stored = await session.templates!.store('engine-1', '提单', '货代');
    expect(order).toEqual([METHOD.OCR_APPLY_LAYERS, 'store_template']);
    expect(stored.writtenLayers).toBeUndefined();
    expect(notices).toEqual([
      {
        kind: 'error',
        message: format(t.templates.layersFailed, { reason: '这一页没有可见区域' }),
      },
    ]);
  });

  it('只能查看的页写不进去：照样存，说是哪一页', async () => {
    const { engine, session, order } = await attached([{ kind: 'scan', readOnly: true }]);
    engine.finishBackgroundCheck(1, 20);
    await flush();
    await session.recognizePage('engine-1', 0, 'mixed');
    const stored = await session.templates!.store('engine-1', '提单', '货代');
    expect(order).toEqual(['store_template']);
    expect(stored.skippedLayers).toContain(FAKE_READ_ONLY_REASON);
  });

  it('写的时候引擎重启了：手里的编号对不上，不存', async () => {
    const { engine, session, order } = await attached([{ kind: 'scan' }]);
    await session.recognizePage('engine-1', 0, 'mixed');
    const release = engine.transport.hold(METHOD.OCR_APPLY_LAYERS);
    const storing = session.templates!.store('engine-1', '提单', '货代');
    const rejected = expect(storing).rejects.toThrow(t.templates.documentUnavailable);
    await flush();
    engine.transport.emit(EVENT.ENGINE_RESTARTING, {});
    release();
    await rejected;
    expect(order).toEqual([METHOD.OCR_APPLY_LAYERS]);
  });
});
