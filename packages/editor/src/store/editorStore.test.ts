import { describe, expect, it } from 'vitest';
import { componentDefaults } from '../document/components';
import { createMockDocument } from '../document/mockDocument';
import { overflowStatus } from '../document/textBox';
import { TEXT_FONT_MAX_CHARS, TEXT_STYLE_DEFAULT } from '../document/textStyle';
import { t } from '../i18n';
import { createEditorStore, newTextStyle } from './editorStore';

function setup() {
  const store = createEditorStore();
  const doc = createMockDocument({ id: 'doc', name: 'test.pdf', pageCount: 3, template: 'report' });
  store.getState().openDocument(doc);
  return { store, doc };
}

describe('编辑器状态', () => {
  it('状态栏的结果提示可以带色调：不写是平常的结果，写 warning 是要注意的结果，不沿用上一条的', () => {
    const store = createEditorStore();
    const message = () => store.getState().statusMessage;
    store.getState().setStatusMessage('已保存');
    expect(message()).toMatchObject({ text: '已保存' });
    expect('tone' in message()!).toBe(false);
    store.getState().setStatusMessage('有 2 个条码可能扫不出', 'warning');
    expect(message()).toMatchObject({ text: '有 2 个条码可能扫不出', tone: 'warning' });
    store.getState().setStatusMessage('已保存');
    expect('tone' in message()!).toBe(false);
    store.getState().setStatusMessage(null);
    expect(message()).toBeNull();
  });

  it('打开文档后成为活动文档，重复打开不重复加入', () => {
    const { store, doc } = setup();
    expect(store.getState().documentOrder).toEqual(['doc']);
    expect(store.getState().activeDocumentId).toBe('doc');
    store.getState().openDocument(doc);
    expect(store.getState().documentOrder).toEqual(['doc']);
  });

  it('关闭活动文档后切到相邻文档', () => {
    const { store } = setup();
    store
      .getState()
      .openDocument(
        createMockDocument({ id: 'b', name: 'b.pdf', pageCount: 1, template: 'report' }),
      );
    store.getState().closeDocument('b');
    expect(store.getState().activeDocumentId).toBe('doc');
    store.getState().closeDocument('doc');
    expect(store.getState().activeDocumentId).toBeNull();
    expect(store.getState().documentOrder).toEqual([]);
  });

  it('移动对象：包围盒平移、版本号加一、标记未保存、记一条历史', () => {
    const { store } = setup();
    const object = store.getState().documents.doc!.snapshot.pages[0]!.objects[0]!;
    store.getState().setSelection('doc', [object.id]);
    store.getState().moveObjects('doc', [object.id], 10, 5);
    const next = store.getState().documents.doc!;
    expect(next.snapshot.pages[0]!.objects[0]!.bbox.x).toBeCloseTo(object.bbox.x + 10, 6);
    expect(next.snapshot.version).toBe(1);
    expect(next.snapshot.dirty).toBe(true);
    expect(next.history.length).toBeGreaterThan(1);
  });

  it('删除对象后从选区和页面里移除', () => {
    const { store } = setup();
    const object = store.getState().documents.doc!.snapshot.pages[0]!.objects[0]!;
    store.getState().setSelection('doc', [object.id, 'not-exist']);
    store.getState().deleteObjects('doc', [object.id]);
    const next = store.getState().documents.doc!;
    expect(next.snapshot.pages[0]!.objects.some((o) => o.id === object.id)).toBe(false);
    expect(next.selection).toEqual([]);
  });

  it('换快照：视图和历史不动，选区里已经不存在的对象去掉', () => {
    const { store, doc } = setup();
    const [first, second] = doc.pages[0]!.objects;
    store.getState().setView('doc', { zoom: 2, x: 5, y: 6 });
    store.getState().setSelection('doc', [first!.id, second!.id]);
    const before = store.getState().documents.doc!;

    // 第 1 页少了一个对象（比如引擎那边删掉了）
    const pages = doc.pages.map((page, i) =>
      i === 0 ? { ...page, objects: page.objects.filter((o) => o.id !== first!.id) } : page,
    );
    store.getState().updateSnapshot('doc', { ...doc, version: 7, pages });
    const next = store.getState().documents.doc!;
    expect(next.snapshot.version).toBe(7);
    expect(next.selection).toEqual([second!.id]);
    expect(next.view).toEqual({ zoom: 2, x: 5, y: 6 });
    expect(next.history).toBe(before.history);
    expect(store.getState().activeDocumentId).toBe('doc');

    // 选区没受影响时，选区数组还是原来那个（订阅它的地方不用白忙）
    const kept = next.selection;
    store.getState().updateSnapshot('doc', { ...next.snapshot, version: 8 });
    expect(store.getState().documents.doc!.selection).toBe(kept);

    // 没打开的文档：什么也不做
    store.getState().updateSnapshot('nope', { ...doc, id: 'nope' });
    expect(store.getState().documentOrder).toEqual(['doc']);
  });

  it('指针与帧统计只在变化时更新', () => {
    const { store } = setup();
    store.getState().setPointer({ page: 0, x: 1, y: 2 });
    expect(store.getState().pointer).toEqual({ page: 0, x: 1, y: 2 });
    store.getState().setPointer(null);
    expect(store.getState().pointer).toBeNull();
    store.getState().setFrameStats({
      samples: 1,
      intervalP50: 16,
      intervalP95: 17,
      intervalMax: 18,
      workP50: 1,
      workP95: 2,
      workMax: 3,
      longFrames: 1,
    });
    expect(store.getState().frameStats?.intervalP95).toBe(17);
  });
});

describe('编辑器状态：模拟文档里调层级', () => {
  it('套打底图垫在最下面：置于底层只到它上面一层', () => {
    const store = createEditorStore();
    const bbox = { x: 0, y: 0, width: 10, height: 10 };
    store.getState().openDocument({
      id: 'overlay',
      name: '套打.pdf',
      dirty: false,
      version: 0,
      pages: [
        {
          index: 0,
          width: 600,
          height: 800,
          objects: [
            { id: 'bg', type: 'image', name: '套打底图', bbox, locked: true, backdrop: true },
            { id: 'a', type: 'path', name: 'a', bbox },
            { id: 'b', type: 'path', name: 'b', bbox },
          ],
        },
      ],
    });
    const order = () =>
      store.getState().documents['overlay']!.snapshot.pages[0]!.objects.map((o) => o.id);
    store.getState().reorderObjects('overlay', ['b'], 'back');
    expect(order()).toEqual(['bg', 'b', 'a']);
    store.getState().reorderObjects('overlay', ['b'], 'backward');
    expect(order()).toEqual(['bg', 'b', 'a']);
  });
});

describe('编辑器状态：识别文字', () => {
  const lines = [
    {
      text: 'B/L NO. 123',
      quad: [
        { x: 0, y: 0 },
        { x: 10, y: 0 },
        { x: 10, y: 5 },
        { x: 0, y: 5 },
      ] as const,
      confidence: 0.9,
      lowConfidence: false,
      chars: [],
      lowChars: [],
    },
  ];

  it('按页记下识别状态；改过的页只把识别完的结果标成可能过时', () => {
    const { store } = setup();
    const state = store.getState();
    state.setOcrPage('doc', 0, {
      status: 'done',
      language: 'mixed',
      lines,
      blocks: [{ kind: 'paragraph', lines: [0], text: 'B/L NO. 123' }],
      stamps: [],
      elapsedMs: 900,
      stale: false,
    });
    state.setOcrPage('doc', 1, { status: 'running', language: 'english' });
    store.getState().markOcrStale('doc', [0, 1, 2]);
    const ocr = store.getState().documents['doc']!.ocr!;
    expect(ocr[0]).toMatchObject({ status: 'done', stale: true });
    expect(ocr[1]).toEqual({ status: 'running', language: 'english' });
    expect(ocr[2]).toBeUndefined();
    // 已经标过的不再换对象，订阅的人不会白白重画
    const before = store.getState().documents['doc'];
    store.getState().markOcrStale('doc', [0]);
    expect(store.getState().documents['doc']).toBe(before);
    store.getState().setOcrPage('doc', 0, null);
    expect(store.getState().documents['doc']!.ocr![0]).toBeUndefined();
  });

  it('查找高亮：设上、换掉、清掉', () => {
    const { store } = setup();
    const highlight = { query: 'no', focus: { kind: 'match', page: 0, nth: 0 } } as const;
    store.getState().setOcrHighlight('doc', highlight);
    expect(store.getState().documents['doc']!.ocrHighlight).toEqual(highlight);
    store.getState().setOcrHighlight('doc', null);
    expect(store.getState().documents['doc']!.ocrHighlight).toBeUndefined();
  });

  it('识别语言和 Ctrl+F 的请求', () => {
    const { store } = setup();
    expect(store.getState().ocrLanguage).toBe('mixed');
    store.getState().setOcrLanguage('english');
    store.getState().requestOcrFind();
    store.getState().requestOcrFind();
    expect(store.getState().ocrLanguage).toBe('english');
    expect(store.getState().ocrFindRequest).toBe(2);
  });
});

describe('编辑器状态：页面的先后变了', () => {
  it('按页序号记的状态跟着换，删掉的页上的去掉；当前页删掉了停在原来的位置', () => {
    const { store } = setup();
    const state = () => store.getState().documents.doc!;
    const pages = state().snapshot.pages;
    const [a, b, c] = [
      pages[0]!.objects[0]!.id,
      pages[2]!.objects[0]!.id,
      pages[1]!.objects[0]!.id,
    ];
    // 隐藏的对象选不中：先隐藏，再选别的
    store.getState().setHidden('doc', [b], true);
    store.getState().keepHidden('doc');
    store.getState().setSelection('doc', [a, c]);
    store.getState().setOcrPage('doc', 2, { status: 'failed', language: 'mixed', message: 'x' });
    store.getState().setOcrScanPages('doc', [0, 2], true);
    store
      .getState()
      .setOcrHighlight('doc', { query: 'no', focus: { kind: 'line', page: 2, line: 1 } });
    store.getState().setPageSelection('doc', [0, 2]);
    store.getState().setCurrentPage('doc', 2);

    // 删掉第 1 页：第 2、3 页往前挪一位
    const moves = new Map([
      [1, 0],
      [2, 1],
    ]);
    store.getState().remapPages(
      'doc',
      [pages[1]!, pages[2]!].map((page, index) => ({ ...page, index })),
      (index) => moves.get(index) ?? null,
      (id) => (id === a ? null : `${id}*`),
    );
    expect(state().snapshot.pages.map((page) => page.index)).toEqual([0, 1]);
    expect(state().selection).toEqual([`${c}*`]);
    expect(state().hidden).toEqual([`${b}*`]);
    expect(state().hiddenKept).toEqual([`${b}*`]);
    expect(Object.keys(state().ocr ?? {})).toEqual(['1']);
    expect(state().ocrAuto?.scanPages).toEqual([1]);
    expect(state().ocrHighlight?.focus).toEqual({ kind: 'line', page: 1, line: 1 });
    expect(state().pageSelection).toEqual([1]);
    expect(state().currentPage).toBe(1);

    // 当前页（新的第 2 页）删掉了：停在第 2 个位置，超出时停在最后一页
    store.getState().remapPages(
      'doc',
      [{ ...state().snapshot.pages[0]!, index: 0 }],
      (index) => (index === 0 ? 0 : null),
      (id) => id,
    );
    expect(state().currentPage).toBe(0);
    expect(state().ocrHighlight?.focus).toBeNull();
    expect(state().ocrAuto?.scanPages).toEqual([]);
  });
});

describe('编辑器状态：文字工具', () => {
  it('新建文字的字号默认 12 pt，这次运行里记着；超出 4–200 或不是数的不收', () => {
    const store = createEditorStore();
    expect(store.getState().textSize).toBe(12);
    store.getState().setTextSize(18);
    expect(store.getState().textSize).toBe(18);
    store.getState().setTextSize(10.5);
    expect(store.getState().textSize).toBe(10.5);
    for (const ok of [4, 200]) {
      store.getState().setTextSize(ok);
      expect(store.getState().textSize).toBe(ok);
    }
    store.getState().setTextSize(24);
    for (const bad of [3.99, 200.01, 0, -12, Number.NaN, Infinity, -Infinity]) {
      store.getState().setTextSize(bad);
      expect(store.getState().textSize).toBe(24);
    }
  });

  it('字号没变时不通知订阅者', () => {
    const store = createEditorStore();
    let notified = 0;
    store.subscribe(() => notified++);
    store.getState().setTextSize(12);
    expect(notified).toBe(0);
    store.getState().setTextSize(13);
    expect(notified).toBe(1);
  });

  it('新建文字的字体、粗斜体、颜色、对齐、行距：默认值照文本组件的参数定义，改了这次运行里记着', () => {
    const store = createEditorStore();
    expect(newTextStyle(store.getState())).toEqual(TEXT_STYLE_DEFAULT);
    store.getState().setTextStyle({ font: '微软雅黑', bold: true });
    store.getState().setTextStyle({ italic: true, color: '#C00000' });
    store.getState().setTextStyle({ align: 'right', lineHeight: 1.5 });
    store.getState().setTextSize(20);
    expect(newTextStyle(store.getState())).toEqual({
      font: '微软雅黑',
      bold: true,
      italic: true,
      size: 20,
      color: '#c00000',
      align: 'right',
      lineHeight: 1.5,
      tracking: 0,
      indent: 0,
    });
    // 只改一项，别的不动；字体改回“自动”
    store.getState().setTextStyle({ font: '' });
    expect(store.getState().textFont).toBe('');
    expect(store.getState().textBold).toBe(true);
  });

  it('字距、首行缩进：记着改过的；字距不是 -200–500 的整数、缩进不在 0–100 mm 里的不收', () => {
    const store = createEditorStore();
    const mm100 = (100 * 72) / 25.4;
    store.getState().setTextStyle({ tracking: -200, indent: mm100 });
    expect([store.getState().textTracking, store.getState().textIndent]).toEqual([-200, mm100]);
    store.getState().setTextStyle({ tracking: 500, indent: 0 });
    expect([store.getState().textTracking, store.getState().textIndent]).toEqual([500, 0]);
    for (const bad of [
      { tracking: -201 },
      { tracking: 501 },
      { tracking: 1.5 },
      { tracking: Number.NaN },
      { indent: -1 },
      { indent: mm100 + 1 },
      { indent: Number.NaN },
    ]) {
      store.getState().setTextStyle(bad);
      expect([store.getState().textTracking, store.getState().textIndent]).toEqual([500, 0]);
    }
    let notified = 0;
    store.subscribe(() => notified++);
    store.getState().setTextStyle({ tracking: 500, indent: 0 });
    expect(notified).toBe(0);
  });

  it('新建文字的样式不合法的不收：颜色不是 #RRGGBB、行距超出 0.8–3、字体名太长', () => {
    const store = createEditorStore();
    store.getState().setTextStyle({ color: '#ff0000', lineHeight: 2, font: 'Arial' });
    for (const bad of [
      { color: '红色' },
      { color: '#ff00' },
      { lineHeight: 0.79 },
      { lineHeight: 3.01 },
      { lineHeight: Number.NaN },
      { font: 'A'.repeat(TEXT_FONT_MAX_CHARS + 1) },
    ]) {
      store.getState().setTextStyle(bad);
      expect(store.getState().textColor).toBe('#ff0000');
      expect(store.getState().textLineHeight).toBe(2);
      expect(store.getState().textFont).toBe('Arial');
    }
    store.getState().setTextStyle({ lineHeight: 0.8 });
    expect(store.getState().textLineHeight).toBe(0.8);
    store.getState().setTextStyle({ lineHeight: 3 });
    expect(store.getState().textLineHeight).toBe(3);
  });

  it('样式没变时不通知订阅者', () => {
    const store = createEditorStore();
    store.getState().setTextStyle({ font: 'Arial', bold: true });
    let notified = 0;
    store.subscribe(() => notified++);
    store.getState().setTextStyle({ font: 'Arial', bold: true });
    store.getState().setTextStyle({});
    store.getState().setTextStyle({ color: 'bad' });
    expect(notified).toBe(0);
    store.getState().setTextStyle({ bold: false });
    expect(notified).toBe(1);
  });

  it('模拟文档改原有文字的字体、字号：只改给了的项，历史记一条；不是文字的对象不动', () => {
    const { store } = setup();
    const text = store
      .getState()
      .documents.doc!.snapshot.pages[0]!.objects.find((o) => o.appearance?.kind === 'text')!;
    const other = store
      .getState()
      .documents.doc!.snapshot.pages[0]!.objects.find((o) => o.appearance?.kind !== 'text')!;
    const look = () =>
      store.getState().documents.doc!.snapshot.pages[0]!.objects.find((o) => o.id === text.id)!
        .appearance;

    store.getState().setTextObjectFont('doc', text.id, { size: 18 });
    expect(look()).toMatchObject({ kind: 'text', fontSize: 18 });
    expect(look()).not.toHaveProperty('font');
    expect(store.getState().documents.doc!.history.at(-1)).toBe(t.history.setTextFont);

    store
      .getState()
      .setTextObjectFont('doc', text.id, { font: { family: 'Arial', bold: true, italic: false } });
    expect(look()).toMatchObject({
      fontSize: 18,
      font: 'Arial',
      bold: true,
      italic: false,
    });

    const before = store.getState().documents.doc!.snapshot.pages[0]!.objects;
    store.getState().setTextObjectFont('doc', other.id, { size: 30 });
    expect(
      store.getState().documents.doc!.snapshot.pages[0]!.objects.find((o) => o.id === other.id),
    ).toEqual(before.find((o) => o.id === other.id));
  });

  it('模拟文档置入组件：给了的参数换掉默认值，其余用默认值；放好后选中它，历史记一条', () => {
    const { store } = setup();
    store
      .getState()
      .placeComponent('doc', 0, 'text', { x: 30, y: 40 }, { content: '一行\n两行', size: 20 });
    const state = store.getState().documents.doc!;
    const object = state.snapshot.pages[0]!.objects.at(-1)!;
    expect(object.component).toMatchObject({
      kind: 'text',
      values: { content: '一行\n两行', size: 20 },
    });
    expect(object.bbox.x).toBe(30);
    expect(object.bbox.y).toBe(40);
    expect(state.selection).toEqual([object.id]);
    expect(state.history.at(-1)).toBe(t.history.placeComponent);

    // 不给参数：仍是默认参数
    store.getState().placeComponent('doc', 0, 'text', { x: 30, y: 100 });
    const plain = store.getState().documents.doc!.snapshot.pages[0]!.objects.at(-1)!;
    expect(plain.component?.values).toMatchObject(componentDefaults('text'));
  });
});

describe('编辑器状态：模拟文档里的套打字段', () => {
  it('放不下时状态栏说一次；字段名跟着组件走，编号照给的顺序', () => {
    const { store } = setup();
    const page = () => store.getState().documents.doc!.snapshot.pages[0]!;
    const object = () => page().objects.at(-1)!;
    const status = () => store.getState().statusMessage?.text;
    store.getState().placeComponent(
      'doc',
      0,
      'text',
      { x: 30, y: 40 },
      {
        content: '超长的收货地址'.repeat(10),
        size: 12,
        extra: { boxWidth: 80, boxHeight: 20, overflow: 'warn' },
      },
    );
    const id = object().id;
    expect(status()).toBe(overflowStatus(object()));
    store.getState().setStatusMessage(null);

    store.getState().setFieldName('doc', id, ' 收货地址 ');
    store.getState().updateComponent('doc', id, {}, { x: 40, y: 40 });
    expect(object().component!.field).toEqual({ name: '收货地址' });
    expect(object().bbox.x).toBe(40);
    expect(status()).toBeUndefined();

    store.getState().setFieldOrder('doc', 0, [id]);
    expect(object().component!.field).toEqual({ name: '收货地址', tab: 1 });
    const history = store.getState().documents.doc!.history;
    store.getState().setFieldOrder('doc', 0, [id]);
    store.getState().setFieldName('doc', id, '收货地址');
    expect(store.getState().documents.doc!.history).toEqual(history);
  });
});

describe('编辑器状态：最近使用的组件和分类开合', () => {
  it('用过的排到最前面、不重复，最多 6 个；本来就在最前面时列表不换', () => {
    const store = createEditorStore();
    const used = () => store.getState().recentComponents;
    for (const id of ['text', 'qr', 'line', 'seal', 'date', 'awb'] as const) {
      store.getState().noteComponentUsed(id);
    }
    store.getState().noteComponentUsed('qr');
    expect(used()).toEqual(['qr', 'awb', 'date', 'seal', 'line', 'text']);
    const before = used();
    store.getState().noteComponentUsed('qr');
    expect(used()).toBe(before);
    store.getState().noteComponentUsed('image');
    expect(used()).toEqual(['image', 'qr', 'awb', 'date', 'seal', 'line']);
  });

  it('启动时读进来的整个换掉现在的；点开合只改那一类', () => {
    const store = createEditorStore();
    store.getState().restoreComponentPrefs(['seal'], { marks: true });
    expect(store.getState().recentComponents).toEqual(['seal']);
    store.getState().setComponentGroupOpen('basic', false);
    expect(store.getState().componentGroupsOpen).toEqual({ marks: true, basic: false });
    const groups = store.getState().componentGroupsOpen;
    store.getState().setComponentGroupOpen('basic', false);
    expect(store.getState().componentGroupsOpen).toBe(groups);
  });
});
