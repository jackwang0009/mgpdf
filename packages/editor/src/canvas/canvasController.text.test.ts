// @vitest-environment jsdom
// 文字工具：点一下新建文字、多行原位编辑“文本”组件、切工具时交掉写着的字。
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { BuiltinFontUse } from '../document/builtinFonts';
import { COMPONENT_DEFAULTS, mockComponentObject } from '../document/components';
import type {
  DocumentEditor,
  EditFeedback,
  SetTextOptions,
  TextInfo,
  TextLineInfo,
} from '../document/documentEditor';
import type { PageObject } from '../document/types';
import type { Point } from '../geometry';
import { t } from '../i18n';
import { createEditorStore } from '../store/editorStore';
import type { ToolId } from '../tools/tools';
import { cssPxPerPt } from '../view/viewState';
import { CanvasController } from './canvasController';
import { GlTileRenderer } from './glRenderer';
import {
  TEXT_BOX_BORDER,
  TEXT_BOX_FONT,
  TEXT_BOX_INSET,
  estimateBaselineOffset,
} from './textBoxEdit';

/** 控制器用到的那部分合成器接口；测试里不真的画。 */
function stubRenderer(): GlTileRenderer {
  return {
    isLost: false,
    frameStats: { draws: 0, uploads: 0 },
    resize: () => undefined,
    beginFrame: () => undefined,
    drawQuad: () => undefined,
    endFrame: () => undefined,
    uploadTexture: () => null,
    deleteTexture: () => undefined,
    onContextLost: () => () => undefined,
    dispose: () => undefined,
  } as unknown as GlTileRenderer;
}

/**
 * 记下修改入口收到的命令；`texts` 是各个文字对象读出来的详情。给了 `lines` 才有 `readTextLine`（没给的和老引擎一样没有
 * 这个方法）：值是 `'reject'` 的读一行时出错。
 */
function recordingEditor(
  texts: Readonly<Record<string, TextInfo>> = {},
  lines?: Readonly<Record<string, TextLineInfo | 'reject' | Promise<TextLineInfo>>>,
  check?: DocumentEditor['checkText'],
  useFont?: DocumentEditor['useBuiltinFont'],
) {
  const places: { page: number; kind: string; at: Point; values: unknown }[] = [];
  /** 每次置入收到的“失败了说一声”的回调（和 `places` 一一对应） */
  const placeFeedback: (EditFeedback | undefined)[] = [];
  const updates: { id: string; values: unknown }[] = [];
  const setTexts: [string, string][] = [];
  /** 每次改字收到的第三个参数（和 `setTexts` 一一对应），没给的是 undefined */
  const setTextOptions: (SetTextOptions | undefined)[] = [];
  const editor: DocumentEditor = {
    transformObjects: () => undefined,
    deleteObjects: () => undefined,
    placeComponent: (page, kind, at, values, feedback) => {
      places.push({ page, kind, at, values });
      placeFeedback.push(feedback);
    },
    updateComponent: (id, values) => updates.push({ id, values }),
    readText: (id) => Promise.resolve(texts[id] ?? null),
    ...(lines
      ? {
          readTextLine: (id: string) => {
            const line = lines[id];
            if (line === 'reject') return Promise.reject(new Error('引擎不认 text.line'));
            return line ? Promise.resolve(line) : Promise.resolve(null);
          },
        }
      : {}),
    ...(check ? { checkText: check } : {}),
    ...(useFont ? { useBuiltinFont: useFont } : {}),
    setText: (id, text, options) => {
      setTexts.push([id, text]);
      setTextOptions.push(options);
    },
    readStyle: () => Promise.resolve({ fill: null, stroke: null }),
    setFill: () => undefined,
    reorder: () => undefined,
    undo: () => undefined,
    redo: () => undefined,
    jumpHistory: () => undefined,
  };
  return { editor, places, placeFeedback, updates, setTexts, setTextOptions };
}

/** 页面坐标里的位置：一个“文本”组件（多行，居中，行距 1.5 倍，20 pt）、一个条码、一行普通文字。 */
const MULTILINE = { ...COMPONENT_DEFAULTS.text, content: 'BL NO. 0042\n第二行', size: 20 };
const textComponent = (id = 'c1'): PageObject =>
  mockComponentObject(
    id,
    'text',
    { ...MULTILINE, extra: { align: 'center', lineHeight: 1.5 } },
    { x: 100, y: 200 },
  );
const barcode = (): PageObject =>
  mockComponentObject('b1', 'code128', COMPONENT_DEFAULTS.code128, { x: 100, y: 400 });
const plainText = (): PageObject => ({
  id: 't1',
  type: 'text',
  name: '文字',
  bbox: { x: 100, y: 300, width: 120, height: 14 },
  appearance: { kind: 'text', text: 'BL NO. 0042', fontSize: 12, color: '#000000' },
});

/** 一页 600×800 pt。`mock` 为真时没有修改入口（模拟文档，修改直接落在 store 上）。 */
function mountText(
  options: {
    objects?: readonly PageObject[];
    mock?: boolean;
    tool?: ToolId;
    texts?: Record<string, TextInfo>;
    lines?: Record<string, TextLineInfo | 'reject' | Promise<TextLineInfo>>;
    check?: DocumentEditor['checkText'];
    useFont?: DocumentEditor['useBuiltinFont'];
  } = {},
) {
  vi.stubGlobal('requestAnimationFrame', () => 1);
  vi.stubGlobal('cancelAnimationFrame', () => undefined);
  Object.assign(HTMLElement.prototype, {
    setPointerCapture: () => undefined,
    releasePointerCapture: () => undefined,
    hasPointerCapture: () => false,
  });
  vi.spyOn(GlTileRenderer, 'create').mockReturnValue(stubRenderer());
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
  const store = createEditorStore();
  store.getState().openDocument({
    id: 'doc',
    name: '测试.pdf',
    dirty: false,
    version: 0,
    pages: [{ index: 0, width: 600, height: 800, objects: [...(options.objects ?? [])] }],
  });
  const container = document.createElement('div');
  container.getBoundingClientRect = () => new DOMRect(0, 0, 800, 600);
  document.body.append(container);
  const recorder = recordingEditor(options.texts, options.lines, options.check, options.useFont);
  const controller = new CanvasController({
    store,
    documentId: 'doc',
    container,
    ...(options.mock ? {} : { editor: recorder.editor }),
  });
  store.getState().setTool(options.tool ?? 'text');
  const overlay = container.querySelector('.mg-canvas-overlay')!;
  /** 页面坐标里的一点在窗口里的位置（标尺占了左、上各一条）；容器就在窗口左上角，所以也是容器里的位置 */
  const client = (x: number, y: number) => {
    const view = controller.view;
    const pageRect = controller.pageLayout.pageRect(0);
    const scale = cssPxPerPt(view.zoom);
    return {
      clientX: (pageRect.x + x - view.x) * scale + 20,
      clientY: (pageRect.y + y - view.y) * scale + 20,
    };
  };
  const mouse = (type: string, x: number, y: number, init: MouseEventInit = {}) => {
    const event = new MouseEvent(type, {
      ...client(x, y),
      bubbles: true,
      cancelable: true,
      ...init,
    });
    overlay.dispatchEvent(event);
    return event;
  };
  /** 点一下：按下、抬起 */
  const tap = (x: number, y: number) => {
    mouse('pointerdown', x, y);
    mouse('pointerup', x, y);
  };
  const field = () => container.querySelector<HTMLTextAreaElement>('textarea.mg-canvas-text-edit');
  const input = () => container.querySelector<HTMLInputElement>('input.mg-canvas-text-edit');
  return { store, container, controller, overlay, client, mouse, tap, field, input, ...recorder };
}

/** jsdom 会把字体族里不必加引号的名字去掉引号：设成同一个值再读回来，和元素上读回来的比。 */
function cssFamily(family: string): string {
  const probe = document.createElement('div');
  probe.style.fontFamily = family;
  return probe.style.fontFamily;
}

/** 像用户那样把文字写进编辑框。 */
function write(box: HTMLTextAreaElement | HTMLInputElement, value: string) {
  box.value = value;
  box.dispatchEvent(new Event('input', { bubbles: true }));
}

function press(box: HTMLElement, key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  box.dispatchEvent(event);
  return event;
}

const ctrlEnter = (box: HTMLElement) => press(box, 'Enter', { ctrlKey: true });

/** 点到编辑框外面（别的面板、工具栏）：不在画布上，所以不会被当成工具的点击。 */
function clickOutside() {
  document.body.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, cancelable: true }));
}

/** 编辑框第一行的位置：竖直中线、基线（容器里的 y），和文字的左缘（x）。 */
function firstLine(box: HTMLElement) {
  const fontPx = parseFloat(box.style.fontSize);
  const linePx = parseFloat(box.style.lineHeight);
  const content = parseFloat(box.style.top) + TEXT_BOX_BORDER;
  return {
    fontPx,
    linePx,
    x: parseFloat(box.style.left) + TEXT_BOX_INSET,
    middle: content + linePx / 2,
    baseline: content + estimateBaselineOffset(fontPx, linePx),
  };
}

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.body.replaceChildren();
});

describe('文字工具：点空白处新建文字', () => {
  it('开一个空的多行编辑框并聚焦；第一行的竖直中线、左边缘就在点下去的地方，字号是选项栏里的 12 pt', () => {
    const { controller, tap, client, field } = mountText();
    try {
      expect(field()).toBeNull();
      tap(100, 100);
      const box = field()!;
      expect(box).not.toBeNull();
      expect(box.value).toBe('');
      expect(document.activeElement).toBe(box);
      expect(box.getAttribute('aria-label')).toBe(t.canvas.newText);

      const scale = cssPxPerPt(controller.view.zoom);
      const line = firstLine(box);
      expect(line.fontPx).toBeCloseTo(12 * scale, 6);
      expect(line.linePx).toBeCloseTo(12 * scale * 1.2, 6);
      const click = client(100, 100);
      expect(line.x).toBeCloseTo(click.clientX, 6);
      // 竖直位置对齐到整数像素：差不到半个像素
      expect(Math.abs(line.middle - click.clientY)).toBeLessThanOrEqual(0.5);
      // 一行高；不换行
      expect(parseFloat(box.style.height)).toBeCloseTo(line.linePx + 2 * TEXT_BOX_BORDER, 6);
      expect(box.getAttribute('wrap')).toBe('off');
    } finally {
      controller.dispose();
    }
  });

  it('写多行、Ctrl+Enter：交给修改入口的是内容和字号，位置是页面坐标；工具不变', () => {
    const { controller, store, tap, field, places } = mountText();
    try {
      tap(100, 100);
      const box = field()!;
      write(box, 'BL NO. 0042\n第二行');
      expect(parseFloat(box.style.height)).toBeCloseTo(2 * firstLine(box).linePx + 2, 6);
      const event = ctrlEnter(box);
      expect(event.defaultPrevented).toBe(true);

      expect(field()).toBeNull();
      expect(places).toHaveLength(1);
      expect(places[0]).toMatchObject({
        page: 0,
        kind: 'text',
        values: { content: 'BL NO. 0042\n第二行', size: 12 },
      });
      expect(Object.keys(places[0]!.values as object).sort()).toEqual(['content', 'size']);
      expect(places[0]!.at.x).toBeCloseTo(100, 6);
      expect(store.getState().activeTool).toBe('text');
    } finally {
      controller.dispose();
    }
  });

  it('建出来的字落在敲字的地方：第一行的基线对上编辑框里第一行的基线，缩放不是 100% 也一样', () => {
    const { controller, tap, field, client, places } = mountText();
    try {
      for (const [zoom, content, ascent] of [
        [undefined, 'Hello', 0.72],
        [2, 'Hello', 0.72],
        [2, '提单号', 0.82],
      ] as const) {
        if (zoom) controller.zoomAtPoint({ x: 0, y: 0 }, zoom);
        tap(100, 100);
        const box = field()!;
        write(box, content);
        const line = firstLine(box);
        ctrlEnter(box);
        const placed = places.at(-1)!;
        const scale = cssPxPerPt(controller.view.zoom);
        // 引擎生成的组件第一行基线 = 框顶 + 0.72（中文行 0.82）个字号；编辑框里的基线换成页面坐标
        const pageY =
          (line.baseline - 20) / scale + controller.view.y - controller.pageLayout.pageRect(0).y;
        expect(placed.at.y + ascent * 12).toBeCloseTo(pageY, 6);
        expect(placed.at.x).toBeCloseTo(100, 6);
        // 第一行的竖直中线离点下去的地方不到半个像素
        expect(Math.abs(line.middle - client(100, 100).clientY)).toBeLessThanOrEqual(0.5);
      }
    } finally {
      controller.dispose();
    }
  });

  it('放大到 200% 的具体数：32 px 的字、行高 1.2 倍时基线在行顶下 30 px（Edge 里量过），框顶在点上方 4.59 pt 左右', () => {
    const { controller, tap, field, places } = mountText();
    try {
      controller.zoomAtPoint({ x: 0, y: 0 }, 2);
      expect(controller.view.zoom).toBe(2);
      tap(100, 100);
      const box = field()!;
      expect(box.style.fontSize).toBe('32px');
      expect(box.style.lineHeight).toBe('38.4px');
      write(box, 'Hello');
      ctrlEnter(box);
      // 点的竖直中线在 (100 + 0) pt：框顶 = 基线 − 0.72 × 12；基线 = 点 − 行高的一半 + 30 px（对齐到整数像素）
      const at = places[0]!.at;
      expect(at.x).toBeCloseTo(100, 6);
      expect(at.y).toBeCloseTo(95.235, 2);
      expect(Math.abs(at.y - (100 - 4.59))).toBeLessThan(0.2);
    } finally {
      controller.dispose();
    }
  });

  it('什么也没写（空的、只有空白和换行）：不建，也不提示', () => {
    const { controller, store, tap, field, places } = mountText();
    try {
      tap(100, 100);
      ctrlEnter(field()!);
      expect(field()).toBeNull();

      tap(100, 100);
      write(field()!, '  \n \n');
      ctrlEnter(field()!);
      expect(field()).toBeNull();

      tap(100, 100);
      write(field()!, ' \n');
      clickOutside();
      expect(field()).toBeNull();
      expect(places).toEqual([]);
      expect(store.getState().statusMessage).toBeNull();
    } finally {
      controller.dispose();
    }
  });

  it('Esc 放弃；输入法选字时的 Enter、Ctrl+Enter、Esc 是输入法的', () => {
    const { controller, tap, field, places } = mountText();
    try {
      tap(100, 100);
      const box = field()!;
      write(box, '提单');
      box.dispatchEvent(new CompositionEvent('compositionstart'));
      press(box, 'Enter', { ctrlKey: true });
      press(box, 'Escape');
      expect(field()).toBe(box);
      box.dispatchEvent(new CompositionEvent('compositionend'));
      press(box, 'Enter', { ctrlKey: true, isComposing: true });
      press(box, 'Escape', { isComposing: true });
      expect(field()).toBe(box);
      expect(places).toEqual([]);

      // 单按 Enter 是换行，不提交
      expect(press(box, 'Enter').defaultPrevented).toBe(false);
      expect(field()).toBe(box);

      const escape = press(box, 'Escape');
      expect(escape.defaultPrevented).toBe(true);
      expect(field()).toBeNull();
      expect(places).toEqual([]);
    } finally {
      controller.dispose();
    }
  });

  it('点到框外的画布：写的字交掉，这一下不再新建下一段；再点空白处才新建', () => {
    const { controller, tap, mouse, field, places } = mountText();
    try {
      tap(100, 100);
      write(field()!, '第一段');
      // 点在页面别处：先提交，这一下点击到此为止
      mouse('pointerdown', 300, 400);
      mouse('pointerup', 300, 400);
      expect(places).toHaveLength(1);
      expect(places[0]!.values).toEqual({ content: '第一段', size: 12 });
      expect(field()).toBeNull();

      tap(300, 400);
      expect(field()).not.toBeNull();
      expect(places).toHaveLength(1);
    } finally {
      controller.dispose();
    }
  });

  it('点到画布之外的地方（面板、工具栏）也提交', () => {
    const { controller, tap, field, places } = mountText();
    try {
      tap(100, 100);
      write(field()!, 'abc');
      clickOutside();
      expect(field()).toBeNull();
      expect(places).toHaveLength(1);
    } finally {
      controller.dispose();
    }
  });

  it('点编辑框自己、点选项栏的字号框不提交；焦点去了别处（不是字号框）才提交', () => {
    const { controller, tap, field, places } = mountText();
    try {
      tap(100, 100);
      const box = field()!;
      write(box, 'abc');
      // 点编辑框自己
      box.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, cancelable: true }));
      expect(field()).toBe(box);
      // 点选项栏的字号框：不算外面，焦点转过去时也不提交
      const keeps = document.createElement('label');
      keeps.setAttribute('data-keeps-text-edit', '');
      const size = document.createElement('input');
      keeps.append(size);
      document.body.append(keeps);
      size.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, cancelable: true }));
      size.focus();
      expect(field()).toBe(box);
      expect(places).toEqual([]);
      // 焦点回到编辑框，再去别的输入框：提交
      controller.focusTextEdit();
      expect(document.activeElement).toBe(box);
      const other = document.createElement('input');
      document.body.append(other);
      other.focus();
      expect(field()).toBeNull();
      expect(places).toHaveLength(1);
      expect(places[0]!.values).toEqual({ content: 'abc', size: 12 });
    } finally {
      controller.dispose();
    }
  });

  it('点页面外面、点标尺：什么也不开', () => {
    const { controller, tap, field } = mountText();
    try {
      tap(-30, 100);
      tap(100, -30);
      tap(300, 900);
      expect(field()).toBeNull();
    } finally {
      controller.dispose();
    }
  });

  it('超过 500 个字：框标红留着，原因写在框的提示和状态栏上，改好再交', () => {
    const { controller, store, tap, mouse, field, places } = mountText();
    try {
      tap(100, 100);
      const box = field()!;
      write(box, 'a'.repeat(501));
      ctrlEnter(box);
      expect(field()).toBe(box);
      expect(box.getAttribute('aria-invalid')).toBe('true');
      expect(box.title).toBe('内容最多 500 个字');
      expect(store.getState().statusMessage?.text).toBe('内容最多 500 个字');
      expect(places).toEqual([]);

      // 点到画布别处：框留着，点击不交给工具（否则选区一变框就关了）
      const down = mouse('pointerdown', 300, 400);
      mouse('pointerup', 300, 400);
      expect(down.defaultPrevented).toBe(true);
      expect(field()).toBe(box);
      expect(document.activeElement).toBe(box);

      write(box, 'a'.repeat(500));
      expect(box.hasAttribute('aria-invalid')).toBe(false);
      expect(box.title).toBe('');
      ctrlEnter(box);
      expect(field()).toBeNull();
      expect(places).toHaveLength(1);
      expect(places[0]!.values).toEqual({ content: 'a'.repeat(500), size: 12 });
    } finally {
      controller.dispose();
    }
  });

  it('花括号没写对：和属性面板一样的说法，框标红', () => {
    const { controller, tap, field, places } = mountText();
    try {
      tap(100, 100);
      write(field()!, '运费 {');
      ctrlEnter(field()!);
      expect(field()!.getAttribute('aria-invalid')).toBe('true');
      expect(field()!.title).toContain('花括号');
      expect(places).toEqual([]);
    } finally {
      controller.dispose();
    }
  });

  it('选项栏里的字号：新建时用它；编辑框开着时改了，框里的字跟着变，建出来的也是新字号', () => {
    const { controller, store, tap, field, client, places } = mountText();
    try {
      store.getState().setTextSize(24);
      tap(100, 100);
      const box = field()!;
      const scale = cssPxPerPt(controller.view.zoom);
      expect(parseFloat(box.style.fontSize)).toBeCloseTo(24 * scale, 6);

      store.getState().setTextSize(40);
      expect(parseFloat(box.style.fontSize)).toBeCloseTo(40 * scale, 6);
      // 变字号时第一行的竖直中线还在点下去的地方
      expect(Math.abs(firstLine(box).middle - client(100, 100).clientY)).toBeLessThanOrEqual(0.5);

      write(box, 'Hello');
      ctrlEnter(box);
      expect(places[0]!.values).toEqual({ content: 'Hello', size: 40 });
    } finally {
      controller.dispose();
    }
  });

  it('缩放、滚动时编辑框跟着页面走，字号跟着缩放', () => {
    const { controller, tap, field, client } = mountText();
    try {
      tap(100, 100);
      const box = field()!;
      const before = firstLine(box);
      controller.zoomAtPoint({ x: 0, y: 0 }, controller.view.zoom * 2);
      const after = firstLine(box);
      expect(after.fontPx).toBeCloseTo(before.fontPx * 2, 6);
      const click = client(100, 100);
      expect(after.x).toBeCloseTo(click.clientX, 6);
      expect(Math.abs(after.middle - click.clientY)).toBeLessThanOrEqual(0.5);
    } finally {
      controller.dispose();
    }
  });

  it('框的大小跟着内容：行数乘行高，写得越长越宽，删光了留一点宽度', () => {
    const { controller, tap, field } = mountText();
    try {
      tap(100, 100);
      const box = field()!;
      const empty = parseFloat(box.style.width);
      expect(empty).toBeGreaterThan(0);
      write(box, 'Hello World');
      const one = parseFloat(box.style.width);
      write(box, 'Hello World, and more');
      expect(parseFloat(box.style.width)).toBeGreaterThan(one);
      expect(one).toBeGreaterThan(empty);
      write(box, '');
      expect(parseFloat(box.style.width)).toBe(empty);
    } finally {
      controller.dispose();
    }
  });

  it('模拟文档（没有修改入口）：建出来的组件落在 store 上并选中，历史里是一步', () => {
    const { controller, store, tap, field } = mountText({ mock: true });
    try {
      tap(100, 100);
      write(field()!, '你好\nHello');
      ctrlEnter(field()!);
      const state = store.getState().documents.doc!;
      const created = state.snapshot.pages[0]!.objects.at(-1)!;
      expect(created.component).toMatchObject({
        kind: 'text',
        values: { content: '你好\nHello', size: 12 },
      });
      expect(state.selection).toEqual([created.id]);
      expect(state.history.at(-1)).toBe(t.history.placeComponent);
      expect(created.bbox.x).toBeCloseTo(100, 6);
    } finally {
      controller.dispose();
    }
  });

  it('组件面板里点了组件、等着放的时候，点页面还是放那个组件，不开编辑框', () => {
    const { controller, store, tap, field, places } = mountText();
    try {
      store.getState().setPlacing('code128');
      tap(100, 100);
      expect(field()).toBeNull();
      expect(places).toHaveLength(1);
      expect(places[0]!.kind).toBe('code128');
    } finally {
      controller.dispose();
    }
  });
});

describe('文字工具：点已有的文字', () => {
  it('点“文本”组件：开多行框，盖在原来的字上，内容、字号、行距、对齐都按组件', () => {
    const { controller, store, tap, field, client } = mountText({ objects: [textComponent()] });
    try {
      tap(110, 210);
      const box = field()!;
      expect(box).not.toBeNull();
      expect(document.activeElement).toBe(box);
      expect(box.value).toBe('BL NO. 0042\n第二行');
      expect(box.getAttribute('aria-label')).toBe(t.canvas.editComponentText);
      expect(store.getState().documents.doc!.selection).toEqual(['c1']);

      const scale = cssPxPerPt(controller.view.zoom);
      expect(parseFloat(box.style.fontSize)).toBeCloseTo(20 * scale, 6);
      expect(parseFloat(box.style.lineHeight)).toBeCloseTo(20 * scale * 1.5, 6);
      expect(box.style.textAlign).toBe('center');
      // 不换行；至少有两行那么高（还要盖住原来的外框，下面一条单独测）
      expect(parseFloat(box.style.height)).toBeGreaterThanOrEqual(2 * 20 * scale * 1.5 + 2);
      expect(box.getAttribute('wrap')).toBe('off');
      // 左缘对上组件的左缘，第一行基线在框顶下 0.72 个字号（第一行全是 ASCII）
      const line = firstLine(box);
      const at = client(100, 200 + 0.72 * 20);
      expect(line.x).toBeCloseTo(at.clientX, 6);
      expect(Math.abs(line.baseline - at.clientY)).toBeLessThanOrEqual(0.5);
    } finally {
      controller.dispose();
    }
  });

  it('框盖得住原来的字：内容删短以后也不缩到比组件原来的外框小，缩放之后一样', () => {
    const { controller, store, tap, field, client } = mountText({ objects: [textComponent()] });
    try {
      tap(110, 210);
      const box = field()!;
      // 模拟文档里这个组件的外框：左上角 (100, 200)，宽 121 pt，高 60 pt
      const object = store.getState().documents.doc!.snapshot.pages[0]!.objects[0]!;
      const { width, height } = object.bbox;
      expect([object.bbox.x, object.bbox.y, object.bbox.height]).toEqual([100, 200, 60]);
      expect(width).toBeCloseTo(121, 6);
      const covers = () => {
        const scale = cssPxPerPt(controller.view.zoom);
        const left = parseFloat(box.style.left);
        const top = parseFloat(box.style.top);
        expect(left + parseFloat(box.style.width)).toBeGreaterThanOrEqual(
          client(100 + width, 200).clientX,
        );
        expect(top + parseFloat(box.style.height)).toBeGreaterThanOrEqual(
          client(100, 200 + height).clientY - 0.5,
        );
        expect(parseFloat(box.style.width)).toBeGreaterThanOrEqual(width * scale);
      };
      covers();
      write(box, 'x');
      covers();
      write(box, '');
      covers();
      controller.zoomAtPoint({ x: 0, y: 0 }, controller.view.zoom * 2);
      covers();
    } finally {
      controller.dispose();
    }
  });

  it('选择工具双击“文本”组件：同样开多行框；双击别的组件什么也不开', () => {
    const { controller, mouse, field } = mountText({
      objects: [textComponent(), barcode()],
      tool: 'select',
    });
    try {
      mouse('dblclick', 110, 410);
      expect(field()).toBeNull();
      mouse('dblclick', 110, 210);
      expect(field()).not.toBeNull();
      expect(field()!.value).toBe('BL NO. 0042\n第二行');
    } finally {
      controller.dispose();
    }
  });

  it('太新的“文本”组件：文字工具点、选择工具双击都不开编辑框，状态栏用黄字说原因', () => {
    const made = textComponent();
    const outdated = { ...made, component: { ...made.component!, tooNew: true } };
    const { controller, store, tap, mouse, field, updates } = mountText({ objects: [outdated] });
    try {
      tap(110, 210);
      expect(field()).toBeNull();
      expect(store.getState().statusMessage).toMatchObject({
        text: t.properties.tooNew,
        tone: 'warning',
      });
      store.getState().setStatusMessage(null);
      store.getState().setTool('select');
      mouse('dblclick', 110, 210);
      expect(field()).toBeNull();
      expect(store.getState().statusMessage?.text).toBe(t.properties.tooNew);
      expect(updates).toEqual([]);
    } finally {
      controller.dispose();
    }
  });

  it('文字工具点其他组件：在那里新建文字，不改它', () => {
    const { controller, tap, field, places } = mountText({ objects: [barcode()] });
    try {
      tap(110, 410);
      expect(field()!.getAttribute('aria-label')).toBe(t.canvas.newText);
      expect(places).toEqual([]);
    } finally {
      controller.dispose();
    }
  });

  it('第一行有中文：第一行基线在框顶下 0.82 个字号（黑体字形比 Helvetica 高）', () => {
    const chinese = mockComponentObject(
      'c2',
      'text',
      { ...COMPONENT_DEFAULTS.text, content: '提单号', size: 20 },
      { x: 100, y: 200 },
    );
    const { controller, tap, field, client } = mountText({ objects: [chinese] });
    try {
      tap(110, 210);
      const at = client(100, 200 + 0.82 * 20);
      expect(Math.abs(firstLine(field()!).baseline - at.clientY)).toBeLessThanOrEqual(0.5);
    } finally {
      controller.dispose();
    }
  });

  it('改了内容：Ctrl+Enter 交一条改参数的命令，只带内容', () => {
    const { controller, tap, field, updates } = mountText({ objects: [textComponent()] });
    try {
      tap(110, 210);
      write(field()!, 'BL NO. 0043\n第二行\n第三行');
      ctrlEnter(field()!);
      expect(field()).toBeNull();
      expect(updates).toEqual([{ id: 'c1', values: { content: 'BL NO. 0043\n第二行\n第三行' } }]);
    } finally {
      controller.dispose();
    }
  });

  it('没改：提交（Ctrl+Enter、点到外面）不发命令', () => {
    const { controller, tap, field, updates } = mountText({ objects: [textComponent()] });
    try {
      tap(110, 210);
      ctrlEnter(field()!);
      expect(field()).toBeNull();
      tap(110, 210);
      clickOutside();
      expect(field()).toBeNull();
      // 改了又改回去也算没改
      tap(110, 210);
      write(field()!, 'x');
      write(field()!, 'BL NO. 0042\n第二行');
      ctrlEnter(field()!);
      expect(updates).toEqual([]);
    } finally {
      controller.dispose();
    }
  });

  it('清空：框标红留着，原因是内容不能是空的；Esc 放弃，不发命令', () => {
    const { controller, store, tap, field, updates } = mountText({ objects: [textComponent()] });
    try {
      tap(110, 210);
      const box = field()!;
      write(box, '');
      ctrlEnter(box);
      expect(field()).toBe(box);
      expect(box.getAttribute('aria-invalid')).toBe('true');
      expect(box.title).toBe('内容不能是空的');
      expect(store.getState().statusMessage?.text).toBe('内容不能是空的');
      write(box, '  \n ');
      ctrlEnter(box);
      expect(box.getAttribute('aria-invalid')).toBe('true');

      press(box, 'Escape');
      expect(field()).toBeNull();
      expect(updates).toEqual([]);
    } finally {
      controller.dispose();
    }
  });

  it('输入法选字时的 Enter、Esc 不提交也不放弃', () => {
    const { controller, tap, field, updates } = mountText({ objects: [textComponent()] });
    try {
      tap(110, 210);
      const box = field()!;
      write(box, '新内容');
      box.dispatchEvent(new CompositionEvent('compositionstart'));
      press(box, 'Enter', { ctrlKey: true });
      press(box, 'Escape');
      box.dispatchEvent(new CompositionEvent('compositionend'));
      press(box, 'Escape', { isComposing: true });
      expect(field()).toBe(box);
      expect(updates).toEqual([]);
      ctrlEnter(box);
      expect(updates).toEqual([{ id: 'c1', values: { content: '新内容' } }]);
    } finally {
      controller.dispose();
    }
  });

  it('选择工具下点到框外：先提交，这一下照常交给选择工具（点空白处取消选中）', () => {
    const { controller, store, mouse, tap, field, updates } = mountText({
      objects: [textComponent()],
      tool: 'select',
    });
    try {
      mouse('dblclick', 110, 210);
      write(field()!, '新内容');
      mouse('pointerdown', 400, 600);
      mouse('pointerup', 400, 600);
      expect(updates).toEqual([{ id: 'c1', values: { content: '新内容' } }]);
      expect(field()).toBeNull();
      expect(store.getState().documents.doc!.selection).toEqual([]);
      tap(400, 600);
      expect(field()).toBeNull();
    } finally {
      controller.dispose();
    }
  });

  it('模拟文档：改的内容落在 store 的组件参数上', () => {
    const { controller, store, tap, field } = mountText({ objects: [textComponent()], mock: true });
    try {
      tap(110, 210);
      write(field()!, '换一句');
      ctrlEnter(field()!);
      const object = store.getState().documents.doc!.snapshot.pages[0]!.objects[0]!;
      expect(object.component?.values.content).toBe('换一句');
      expect(store.getState().documents.doc!.history.at(-1)).toBe(t.history.updateComponent);
    } finally {
      controller.dispose();
    }
  });

  it('只能叠加内容的页上：原有的组件不能改（状态栏说明），新加的可以', () => {
    // 原有的（不是本次打开以后加的）组件挪到 y = 500，新加的在 y = 200
    const original = textComponent('old');
    const old: PageObject = { ...original, added: false, bbox: { ...original.bbox, y: 500 } };
    const { controller, store, tap, field } = mountText({ objects: [old, textComponent()] });
    try {
      const snapshot = store.getState().documents.doc!.snapshot;
      store.getState().updateSnapshot('doc', {
        ...snapshot,
        pages: [{ ...snapshot.pages[0]!, overlayOnly: { reason: '测试' } }],
      });
      tap(110, 510);
      expect(field()).toBeNull();
      expect(store.getState().statusMessage?.text).toBe(t.canvas.textOverlayOnly);
      tap(110, 210);
      expect(field()).not.toBeNull();
    } finally {
      controller.dispose();
    }
  });

  it('文档被改了（版本变了）或选区变了：框直接关掉，不提交', () => {
    const { controller, store, tap, field, updates } = mountText({
      objects: [textComponent()],
    });
    try {
      tap(110, 210);
      write(field()!, '新内容');
      const snapshot = store.getState().documents.doc!.snapshot;
      store.getState().updateSnapshot('doc', { ...snapshot, version: snapshot.version + 1 });
      expect(field()).toBeNull();

      tap(110, 210);
      write(field()!, '新内容');
      store.getState().setSelection('doc', []);
      expect(field()).toBeNull();
      expect(updates).toEqual([]);
    } finally {
      controller.dispose();
    }
  });
});

describe('文字工具：普通文字的单行编辑', () => {
  const info: TextInfo = { content: 'BL NO. 0042', font: 'Helvetica', size: 12, editable: true };

  it('点普通文字：开单行输入框（和双击一样），Enter 提交', async () => {
    const { controller, tap, input, field, setTexts } = mountText({
      objects: [plainText()],
      texts: { t1: info },
    });
    try {
      tap(110, 305);
      await vi.waitFor(() => expect(input()).not.toBeNull());
      expect(field()).toBeNull();
      expect(input()!.value).toBe('BL NO. 0042');
      // 框比墨迹的外框宽出三成字号以上：字从笔尖起排，不留的话最后一个字右边被切掉一点
      const scale = cssPxPerPt(controller.view.zoom);
      const fontPx = Math.max(11, 12 * scale);
      expect(parseFloat(input()!.style.width)).toBeCloseTo(120 * scale + 8 + 0.3 * fontPx, 2);
      write(input()!, 'BL NO. 0043');
      press(input()!, 'Enter');
      expect(input()).toBeNull();
      expect(setTexts).toEqual([['t1', 'BL NO. 0043']]);
    } finally {
      controller.dispose();
    }
  });

  it('点到框外时提交，点击不再新建文字', async () => {
    const { controller, tap, mouse, input, field, setTexts } = mountText({
      objects: [plainText()],
      texts: { t1: info },
    });
    try {
      tap(110, 305);
      await vi.waitFor(() => expect(input()).not.toBeNull());
      write(input()!, '改了');
      mouse('pointerdown', 400, 600);
      mouse('pointerup', 400, 600);
      expect(setTexts).toEqual([['t1', '改了']]);
      expect(input()).toBeNull();
      expect(field()).toBeNull();
    } finally {
      controller.dispose();
    }
  });
});

describe('文字工具：单行编辑框旁的字体提示', () => {
  const info: TextInfo = { content: 'BL NO. 0042', font: 'Helvetica', size: 12, editable: true };

  it('按改字一样的范围问；提示跟着编辑框，提交后收掉', async () => {
    const asked: [string, string, string][] = [];
    const { controller, tap, input, container } = mountText({
      objects: [plainText()],
      texts: { t1: info },
      check: (id, text, scope) => {
        asked.push([id, text, scope]);
        return Promise.resolve({ substituted: '柒', font: '黑体' });
      },
    });
    try {
      tap(110, 305);
      await vi.waitFor(() => expect(input()).not.toBeNull());
      const note = () => container.querySelector<HTMLElement>('.mg-canvas-text-hint');
      write(input()!, 'BL NO. 柒');
      await vi.waitFor(() => expect(note()!.textContent).toContain('“柒”'));
      expect(asked).toEqual([['t1', 'BL NO. 柒', 'object']]);
      const mirror = container.querySelector<HTMLElement>('.mg-canvas-text-mirror')!;
      expect(mirror.style.left).toBe(input()!.style.left);
      expect(mirror.style.fontSize).toBe(input()!.style.fontSize);
      press(input()!, 'Enter');
      expect(container.querySelector('.mg-canvas-text-hint, .mg-canvas-text-mirror')).toBeNull();
    } finally {
      controller.dispose();
    }
  });

  it('老引擎没有这个方法：什么都不加', async () => {
    const { controller, tap, input, container } = mountText({
      objects: [plainText()],
      texts: { t1: info },
    });
    try {
      tap(110, 305);
      await vi.waitFor(() => expect(input()).not.toBeNull());
      expect(container.querySelector('.mg-canvas-text-hint, .mg-canvas-text-mirror')).toBeNull();
      expect(input()!.classList.contains('mg-canvas-text-checked')).toBe(false);
    } finally {
      controller.dispose();
    }
  });
});

describe('文字工具：点已有的文字，整行改', () => {
  /** 一行两个对象：`BL NO. 0042`（t1）和右边的 `提单号`（t2）；引擎把它们认成一行。 */
  const second = (): PageObject => ({
    id: 't2',
    type: 'text',
    name: '文字',
    bbox: { x: 226, y: 300, width: 40, height: 14 },
    appearance: { kind: 'text', text: '提单号', fontSize: 12, color: '#000000' },
  });
  const info: TextInfo = { content: 'BL NO. 0042', font: 'Helvetica', size: 12, editable: true };
  const line: TextLineInfo = {
    ids: ['t1', 't2'],
    text: 'BL NO. 0042 提单号',
    bounds: { x: 100, y: 300, width: 166, height: 14 },
    segments: [
      { id: 't1', start: 0, end: 11 },
      { id: 't2', start: 12, end: 15 },
    ],
  };
  const options = (lines: Record<string, TextLineInfo | 'reject' | Promise<TextLineInfo>>) => ({
    objects: [plainText(), second()],
    texts: { t1: info },
    lines,
  });

  it('编辑框盖住整行、里面是整行的字，光标在点到的字旁边（不全选）；提交按整行改', async () => {
    const { controller, tap, input, setTexts, setTextOptions, client } = mountText(
      options({ t1: line }),
    );
    try {
      // 点在 t1 右端附近：100 + 120 × 0.96 ≈ 215
      tap(215, 305);
      await vi.waitFor(() => expect(input()).not.toBeNull());
      const box = input()!;
      expect(box.value).toBe('BL NO. 0042 提单号');
      expect(box.selectionStart).toBe(11);
      expect(box.selectionEnd).toBe(11);
      // 盖住整行：左边缘在整行的左边，宽度够整行
      const scale = cssPxPerPt(controller.view.zoom);
      expect(parseFloat(box.style.left) + 4).toBeCloseTo(client(100, 305).clientX, 2);
      expect(parseFloat(box.style.width)).toBeCloseTo(
        166 * scale + 8 + 0.3 * Math.max(11, 12 * scale),
        2,
      );
      expect(document.activeElement).toBe(box);

      write(box, 'BL NO. 0042 提单号码');
      press(box, 'Enter');
      expect(input()).toBeNull();
      expect(setTexts).toEqual([['t1', 'BL NO. 0042 提单号码']]);
      expect(setTextOptions).toEqual([{ scope: 'line' }]);
    } finally {
      controller.dispose();
    }
  });

  it('点在第二个对象上：光标在它的字里（按横向位置估），点的是 t2 就从 t2 起算', async () => {
    const { controller, tap, input } = mountText({
      ...options({ t2: line }),
      texts: { t2: { ...info, content: '提单号' } },
    });
    try {
      // t2 横跨 226–266，点在正中：第 12 个字之后再过 1.5 个字，四舍五入到 2 → 14
      tap(246, 305);
      await vi.waitFor(() => expect(input()).not.toBeNull());
      expect(input()!.selectionStart).toBe(14);
    } finally {
      controller.dispose();
    }
  });

  it('光标的位置按字符（码点）数换成输入框里的下标：前面有代理对时也对', async () => {
    const wide: TextLineInfo = {
      ...line,
      text: '𠀀 BL NO. 0042 提单号',
      segments: [
        { id: 't1', start: 2, end: 13 },
        { id: 't2', start: 14, end: 17 },
      ],
    };
    const { controller, tap, input } = mountText(options({ t1: wide }));
    try {
      tap(215, 305);
      await vi.waitFor(() => expect(input()).not.toBeNull());
      // 码点 13 在输入框里是第 14 个 UTF-16 单元（“𠀀”占两个）
      expect(input()!.selectionStart).toBe(14);
    } finally {
      controller.dispose();
    }
  });

  it('被剪切着的字（包围盒只是露出来的那一段）：估不出点在第几个字上，光标放在它末尾', async () => {
    const { controller, tap, input } = mountText({
      ...options({ t1: line }),
      objects: [
        { ...plainText(), bbox: { x: 100, y: 300, width: 40, height: 14 }, clipped: true },
        second(),
      ],
    });
    try {
      tap(105, 305);
      await vi.waitFor(() => expect(input()).not.toBeNull());
      expect(input()!.selectionStart).toBe(11);
    } finally {
      controller.dispose();
    }
  });

  it('行里有锁定的对象：只改点到的这一个，和以前一样发（没有 scope）', async () => {
    const { controller, store, tap, input, setTexts, setTextOptions } = mountText(
      options({ t1: line }),
    );
    try {
      store.getState().setLocked('doc', ['t2'], true);
      tap(110, 305);
      await vi.waitFor(() => expect(input()).not.toBeNull());
      expect(input()!.value).toBe('BL NO. 0042');
      // 只改一个对象时和老办法一样：全选
      expect(input()!.selectionStart).toBe(0);
      expect(input()!.selectionEnd).toBe(11);
      write(input()!, 'BL NO. 0043');
      press(input()!, 'Enter');
      expect(setTexts).toEqual([['t1', 'BL NO. 0043']]);
      expect(setTextOptions).toEqual([undefined]);
    } finally {
      controller.dispose();
    }
  });

  it('行里有隐藏的对象：同样退回只改点到的这一个', async () => {
    const { controller, store, tap, input, setTextOptions } = mountText(options({ t1: line }));
    try {
      store.getState().setHidden('doc', ['t2'], true);
      tap(110, 305);
      await vi.waitFor(() => expect(input()).not.toBeNull());
      expect(input()!.value).toBe('BL NO. 0042');
      write(input()!, 'BL NO. 0043');
      press(input()!, 'Enter');
      expect(setTextOptions).toEqual([undefined]);
    } finally {
      controller.dispose();
    }
  });

  it('引擎认不了这个方法（读一行出错）：退回只改点到的这一个，不提示', async () => {
    const { controller, store, tap, input, setTexts, setTextOptions } = mountText(
      options({ t1: 'reject' }),
    );
    try {
      tap(110, 305);
      await vi.waitFor(() => expect(input()).not.toBeNull());
      expect(input()!.value).toBe('BL NO. 0042');
      write(input()!, 'BL NO. 0043');
      press(input()!, 'Enter');
      expect(setTexts).toEqual([['t1', 'BL NO. 0043']]);
      expect(setTextOptions).toEqual([undefined]);
      expect(store.getState().statusMessage).toBeNull();
    } finally {
      controller.dispose();
    }
  });

  it('点到的对象自己不能改：不开编辑框，状态栏写原因', async () => {
    const reason = '这段文字没有字符映射，不能直接修改，可以整体移动和缩放';
    const { controller, store, tap, input } = mountText({
      objects: [plainText(), second()],
      texts: { t1: { ...info, editable: false, reason } },
      lines: { t1: { ...line, ids: ['t1'], blocked: reason } },
    });
    try {
      tap(110, 305);
      await vi.waitFor(() => expect(store.getState().statusMessage?.text).toBe(reason));
      expect(input()).toBeNull();
    } finally {
      controller.dispose();
    }
  });

  it('等引擎回话的时候点到别处：这次编辑取消，迟到的一行不再开框', async () => {
    let arrive!: (value: TextLineInfo) => void;
    const pending = new Promise<TextLineInfo>((resolve) => {
      arrive = resolve;
    });
    const { controller, tap, input, setTexts } = mountText(options({ t1: pending }));
    try {
      tap(110, 305);
      expect(input()).toBeNull();
      clickOutside();
      arrive(line);
      await pending;
      await new Promise((resolve) => setTimeout(resolve, 0));
      expect(input()).toBeNull();
      expect(setTexts).toEqual([]);
    } finally {
      controller.dispose();
    }
  });

  it('没改的字：不发命令', async () => {
    const { controller, tap, input, setTexts } = mountText(options({ t1: line }));
    try {
      tap(110, 305);
      await vi.waitFor(() => expect(input()).not.toBeNull());
      press(input()!, 'Enter');
      expect(input()).toBeNull();
      expect(setTexts).toEqual([]);
    } finally {
      controller.dispose();
    }
  });
});

describe('文字工具：字体、颜色、对齐、行距跟着字符面板、段落面板走', () => {
  const STYLE = {
    font: '黑体',
    bold: true,
    italic: true,
    color: '#cc0000',
    align: 'center',
    lineHeight: 1.5,
  } as const;

  it('新建文字的框一开始是默认样式；开着的时候改了样式，框里的字体、粗斜体、颜色、对齐、行距马上跟着变', () => {
    const { controller, store, tap, field, client } = mountText();
    try {
      tap(100, 100);
      const box = field()!;
      expect(box.style.fontFamily).toBe(cssFamily(TEXT_BOX_FONT));
      expect(box.style.fontWeight).toBe('normal');
      expect(box.style.fontStyle).toBe('normal');
      expect(box.style.textAlign).toBe('left');
      expect(box.style.color).toBe('rgb(0, 0, 0)');
      // 黑字配白底，不然看不清
      expect(box.classList.contains('mg-canvas-text-paper')).toBe(true);

      store.getState().setTextStyle(STYLE);
      expect(box.style.fontFamily).toContain('黑体');
      expect(box.style.fontWeight).toBe('bold');
      expect(box.style.fontStyle).toBe('italic');
      expect(box.style.color).toBe('rgb(204, 0, 0)');
      expect(box.style.textAlign).toBe('center');
      const scale = cssPxPerPt(controller.view.zoom);
      expect(parseFloat(box.style.lineHeight)).toBeCloseTo(12 * scale * 1.5, 6);
      // 行距变了，第一行的竖直中线还在点下去的地方
      expect(Math.abs(firstLine(box).middle - client(100, 100).clientY)).toBeLessThanOrEqual(0.5);

      // 浅色的字不用白底
      store.getState().setTextStyle({ color: '#ffcc00' });
      expect(box.classList.contains('mg-canvas-text-paper')).toBe(false);
    } finally {
      controller.dispose();
    }
  });

  it('建出来的组件带着样式：不是默认值的才发；都改回默认值就只剩内容和字号', () => {
    const { controller, store, tap, field, places } = mountText();
    try {
      store.getState().setTextStyle(STYLE);
      store.getState().setTextSize(20);
      tap(100, 100);
      write(field()!, 'Hello');
      ctrlEnter(field()!);
      expect(places[0]!.values).toEqual({
        content: 'Hello',
        size: 20,
        color: '#cc0000',
        extra: { font: '黑体', bold: true, italic: true, align: 'center', lineHeight: 1.5 },
      });

      store.getState().setTextStyle({
        font: '',
        bold: false,
        italic: false,
        color: '#000000',
        align: 'left',
        lineHeight: 1.2,
      });
      store.getState().setTextSize(12);
      tap(100, 300);
      write(field()!, 'Hello');
      ctrlEnter(field()!);
      expect(places[1]!.values).toEqual({ content: 'Hello', size: 12 });
    } finally {
      controller.dispose();
    }
  });

  it('行距、字体变了，建出来的字第一行基线还是对上编辑框里第一行的基线', () => {
    const { controller, store, tap, field, places } = mountText();
    try {
      store.getState().setTextStyle({ lineHeight: 2, font: '黑体', bold: true });
      store.getState().setTextSize(30);
      tap(100, 100);
      const box = field()!;
      write(box, 'Hello');
      const line = firstLine(box);
      ctrlEnter(box);
      const scale = cssPxPerPt(controller.view.zoom);
      const pageY =
        (line.baseline - 20) / scale + controller.view.y - controller.pageLayout.pageRect(0).y;
      expect(places[0]!.at.y + 0.72 * 30).toBeCloseTo(pageY, 6);
    } finally {
      controller.dispose();
    }
  });

  it('改“文本”组件：框按组件的字体、粗斜体、颜色、字号、对齐、行距', () => {
    const styled = mockComponentObject(
      'c3',
      'text',
      {
        ...MULTILINE,
        color: '#2244aa',
        extra: { font: '宋体', bold: true, italic: true, align: 'right', lineHeight: 2 },
      },
      { x: 100, y: 200 },
    );
    const { controller, tap, field } = mountText({ objects: [styled] });
    try {
      tap(110, 210);
      const box = field()!;
      const scale = cssPxPerPt(controller.view.zoom);
      expect(box.style.fontFamily).toContain('宋体');
      expect(box.style.fontWeight).toBe('bold');
      expect(box.style.fontStyle).toBe('italic');
      expect(box.style.color).toBe('rgb(34, 68, 170)');
      expect(box.style.textAlign).toBe('right');
      expect(parseFloat(box.style.fontSize)).toBeCloseTo(20 * scale, 6);
      expect(parseFloat(box.style.lineHeight)).toBeCloseTo(20 * scale * 2, 6);
      expect(box.classList.contains('mg-canvas-text-paper')).toBe(true);
    } finally {
      controller.dispose();
    }
  });

  it('改组件时新建文字的样式变了不相干：框不动；提交只发内容', () => {
    const { controller, store, tap, field, updates } = mountText({ objects: [textComponent()] });
    try {
      tap(110, 210);
      const box = field()!;
      store.getState().setTextStyle(STYLE);
      expect(box.style.fontFamily).toBe(cssFamily(TEXT_BOX_FONT));
      expect(box.style.fontWeight).toBe('normal');
      write(box, '改一下');
      ctrlEnter(box);
      expect(updates).toEqual([{ id: 'c1', values: { content: '改一下' } }]);
    } finally {
      controller.dispose();
    }
  });

  it('新建文字时点面板里带 data-keeps-text-edit 的控件：框不交；样式改了框跟着变，焦点回到框里接着写', () => {
    const { controller, store, tap, field, places } = mountText();
    try {
      tap(100, 100);
      const box = field()!;
      write(box, 'abc');
      const panel = document.createElement('div');
      panel.setAttribute('data-keeps-text-edit', '');
      const bold = document.createElement('button');
      panel.append(bold);
      document.body.append(panel);
      bold.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, cancelable: true }));
      bold.focus();
      expect(field()).toBe(box);
      expect(places).toEqual([]);

      store.getState().setTextStyle({ bold: true });
      expect(box.style.fontWeight).toBe('bold');
      controller.focusTextEdit();
      expect(document.activeElement).toBe(box);
      ctrlEnter(box);
      expect(places[0]!.values).toEqual({ content: 'abc', size: 12, extra: { bold: true } });
    } finally {
      controller.dispose();
    }
  });

  it('改组件时点字符面板（没有 data-keeps-text-edit）：先把写的字交掉，框关了；没改的不发命令', () => {
    const { controller, tap, field, updates } = mountText({ objects: [textComponent()] });
    try {
      const button = document.createElement('button');
      document.body.append(button);
      tap(110, 210);
      button.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, cancelable: true }));
      expect(field()).toBeNull();
      expect(updates).toEqual([]);

      tap(110, 210);
      write(field()!, '新内容');
      button.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true, cancelable: true }));
      expect(field()).toBeNull();
      expect(updates).toEqual([{ id: 'c1', values: { content: '新内容' } }]);
    } finally {
      controller.dispose();
    }
  });

  it('引擎不收新建的文字（选的字体用不了）：状态栏说原因，框按原样再打开、标红，字不丢；改了字体再交就放上去了', () => {
    const { controller, store, tap, field, places, placeFeedback, client } = mountText();
    try {
      store.getState().setTextStyle({ font: '没有的字体' });
      tap(100, 100);
      write(field()!, 'Hello\n第二行');
      ctrlEnter(field()!);
      expect(field()).toBeNull();
      expect(places).toHaveLength(1);

      placeFeedback[0]!.failed('系统里没有“没有的字体”这款字体');
      const box = field()!;
      expect(box).not.toBeNull();
      expect(box.value).toBe('Hello\n第二行');
      expect(box.getAttribute('aria-invalid')).toBe('true');
      expect(box.title).toBe('系统里没有“没有的字体”这款字体');
      expect(store.getState().statusMessage?.text).toBe('系统里没有“没有的字体”这款字体');
      expect(document.activeElement).toBe(box);
      // 框还在原来点的地方
      expect(firstLine(box).x).toBeCloseTo(client(100, 100).clientX, 6);
      expect(Math.abs(firstLine(box).middle - client(100, 100).clientY)).toBeLessThanOrEqual(0.5);

      // 换了字体，标红去掉；再交就是第二次置入，内容原样
      store.getState().setTextStyle({ font: '黑体' });
      expect(box.hasAttribute('aria-invalid')).toBe(false);
      expect(box.title).toBe('');
      ctrlEnter(box);
      expect(field()).toBeNull();
      expect(places).toHaveLength(2);
      expect(places[1]!.values).toEqual({
        content: 'Hello\n第二行',
        size: 12,
        extra: { font: '黑体' },
      });
    } finally {
      controller.dispose();
    }
  });

  it('引擎不收时用户已经去做别的了（换了工具、开了别的框）：只在状态栏说，不抢着开框', () => {
    const { controller, store, tap, field, places, placeFeedback } = mountText();
    try {
      tap(100, 100);
      write(field()!, '第一段');
      ctrlEnter(field()!);
      store.getState().setTool('select');
      placeFeedback[0]!.failed('原因一');
      expect(field()).toBeNull();
      expect(store.getState().statusMessage?.text).toBe('原因一');

      store.getState().setTool('text');
      tap(100, 100);
      write(field()!, '第二段');
      ctrlEnter(field()!);
      tap(100, 300);
      const other = field()!;
      write(other, '第三段');
      placeFeedback[1]!.failed('原因二');
      // 正在写的第三段不被换掉
      expect(field()).toBe(other);
      expect(other.value).toBe('第三段');
      expect(other.hasAttribute('aria-invalid')).toBe(false);
      expect(store.getState().statusMessage?.text).toBe('原因二');
      expect(places).toHaveLength(2);
    } finally {
      controller.dispose();
    }
  });

  it('改了样式、字号之后引擎还是不收：框按现在的样式再开（不是提交时的）', () => {
    const { controller, store, tap, field, placeFeedback } = mountText();
    try {
      tap(100, 100);
      write(field()!, 'Hello');
      ctrlEnter(field()!);
      store.getState().setTextStyle({ bold: true, align: 'right' });
      placeFeedback[0]!.failed('不收');
      const box = field()!;
      expect(box.style.fontWeight).toBe('bold');
      expect(box.style.textAlign).toBe('right');
    } finally {
      controller.dispose();
    }
  });
});

describe('文字工具：字距和首行缩进', () => {
  const MM10 = (10 * 72) / 25.4;

  it('新建文字的框照字距、缩进显示，改了样式马上跟着变；建出来的组件带着这两项', () => {
    const { controller, store, tap, field, places } = mountText();
    try {
      store.getState().setTextStyle({ tracking: 200 });
      tap(100, 100);
      const box = field()!;
      const scale = cssPxPerPt(controller.view.zoom);
      expect(parseFloat(box.style.letterSpacing)).toBeCloseTo(0.2 * 12 * scale, 6);
      expect(box.style.paddingLeft).toBe('');

      store.getState().setTextStyle({ indent: MM10 });
      expect(parseFloat(box.style.paddingLeft)).toBeCloseTo(3 + MM10 * scale, 3);
      write(box, '提单号');
      ctrlEnter(box);
      expect(places[0]!.values).toEqual({
        content: '提单号',
        size: 12,
        extra: { tracking: 200, indent: MM10 },
      });
      // 组件框的左缘还在点下去的地方：缩进在组件里面
      expect(places[0]!.at.x).toBeCloseTo(100, 6);
    } finally {
      controller.dispose();
    }
  });

  it('改没框的“文本”组件：字距照组件的；框往左让出缩进，字还落在原来的地方', () => {
    // 引擎给的外框是字的墨迹：缩进 10 mm 的组件，墨迹从放置点往右 10 mm 开始
    const object = mockComponentObject(
      'c1',
      'text',
      { ...MULTILINE, extra: { indent: MM10, tracking: -100 } },
      { x: 100 + MM10, y: 200 },
    );
    const { controller, tap, field, client } = mountText({ objects: [object] });
    try {
      tap(100 + MM10 + 5, 210);
      const box = field()!;
      const scale = cssPxPerPt(controller.view.zoom);
      expect(parseFloat(box.style.letterSpacing)).toBeCloseTo(-0.1 * 20 * scale, 3);
      expect(parseFloat(box.style.paddingLeft)).toBeCloseTo(3 + MM10 * scale, 3);
      // 文字区左缘在放置点上，缩进让在左内边距里
      expect(firstLine(box).x).toBeCloseTo(client(100, 200).clientX, 6);
    } finally {
      controller.dispose();
    }
  });
});

describe('切工具、换文档、关文档时写着的字', () => {
  it('从文字工具换到别的工具：新建文字交掉，不是丢掉', () => {
    const { controller, store, tap, field, places } = mountText();
    try {
      tap(100, 100);
      write(field()!, '换工具之前写的');
      store.getState().setTool('select');
      expect(field()).toBeNull();
      expect(places).toHaveLength(1);
      expect(places[0]!.values).toEqual({ content: '换工具之前写的', size: 12 });
    } finally {
      controller.dispose();
    }
  });

  it('从文字工具换到别的工具：改组件的字、改普通文字的字也交掉', async () => {
    const info: TextInfo = { content: 'BL NO. 0042', font: 'Helvetica', size: 12, editable: true };
    const { controller, store, tap, field, input, updates, setTexts } = mountText({
      objects: [textComponent(), plainText()],
      texts: { t1: info },
    });
    try {
      tap(110, 210);
      write(field()!, '改过的组件');
      store.getState().setTool('hand');
      expect(updates).toEqual([{ id: 'c1', values: { content: '改过的组件' } }]);

      store.getState().setTool('text');
      tap(110, 305);
      await vi.waitFor(() => expect(input()).not.toBeNull());
      write(input()!, '改过的文字');
      store.getState().setTool('crop');
      expect(setTexts).toEqual([['t1', '改过的文字']]);
      expect(input()).toBeNull();
    } finally {
      controller.dispose();
    }
  });

  it('换工具时写得不对的丢掉，状态栏说明原因', () => {
    const { controller, store, tap, field, places } = mountText();
    try {
      tap(100, 100);
      write(field()!, 'a'.repeat(501));
      store.getState().setTool('select');
      expect(field()).toBeNull();
      expect(places).toEqual([]);
      expect(store.getState().statusMessage?.text).toBe('内容最多 500 个字');
    } finally {
      controller.dispose();
    }
  });

  it('外壳在关文档、保存模板、批量、打印、拆分之前调的 commitTextEdit：交掉写着的字', () => {
    const { controller, tap, field, places } = mountText();
    try {
      tap(100, 100);
      write(field()!, '打印之前写的');
      controller.commitTextEdit();
      expect(field()).toBeNull();
      expect(places).toHaveLength(1);

      tap(100, 100);
      controller.commitTextEdit();
      expect(field()).toBeNull();
      expect(places).toHaveLength(1);
      // 没有编辑框时什么也不做
      expect(() => controller.commitTextEdit()).not.toThrow();
    } finally {
      controller.dispose();
    }
  });

  it('切到别的文档：交掉写着的字', () => {
    const { controller, store, tap, field, places } = mountText();
    try {
      store.getState().openDocument({
        id: 'other',
        name: '别的.pdf',
        dirty: false,
        version: 0,
        pages: [{ index: 0, width: 600, height: 800, objects: [] }],
      });
      store.getState().activateDocument('doc');
      tap(100, 100);
      write(field()!, '切文档之前写的');
      store.getState().activateDocument('other');
      expect(field()).toBeNull();
      expect(places).toHaveLength(1);
    } finally {
      controller.dispose();
    }
  });

  it('控制器销毁时框跟着没了', () => {
    const { controller, tap, container } = mountText();
    tap(100, 100);
    expect(container.querySelector('textarea')).not.toBeNull();
    controller.dispose();
    expect(container.querySelector('textarea')).toBeNull();
  });
});

describe('文字工具：内置字体的字样到了以后重新摆框', () => {
  /** `useBuiltinFont` 的假实现：记下问了什么，测试里手动让字体“到”。 */
  function pendingFonts() {
    const asked: [string, boolean][] = [];
    const waiting: ((use: BuiltinFontUse | null) => void)[] = [];
    return {
      asked,
      use: (name: string, bold: boolean) => {
        asked.push([name, bold]);
        return new Promise<BuiltinFontUse | null>((resolve) => waiting.push(resolve));
      },
      /** 问过的都回话，等回话处理完 */
      arrive: async (use: BuiltinFontUse | null) => {
        for (const resolve of waiting.splice(0)) resolve(use);
        await new Promise((resolve) => setTimeout(resolve, 0));
      },
    };
  }

  /** 编辑框的量具照 `metrics` 量：装上字体前后给不同的基线和字宽。行高照量具上设的。 */
  function measureProbe(metrics: { baseline: number; width: number }) {
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(function (
      this: HTMLElement,
    ) {
      if (this.parentElement?.classList.contains('mg-canvas-text-probe')) {
        return new DOMRect(0, metrics.baseline, 0, 0);
      }
      if (this.classList.contains('mg-canvas-text-probe')) {
        const lines = (this.textContent ?? '').split('\n').length;
        return new DOMRect(0, 0, metrics.width, lines * parseFloat(this.style.lineHeight));
      }
      return new DOMRect(0, 0, 0, 0);
    } as unknown as () => DOMRect);
  }

  const KAI: BuiltinFontUse = { family: 'MagPDF 楷体', weight: 'normal' };

  it('改组件：按量出来的新基线、新字宽重新摆框；字、光标、焦点不动', async () => {
    const fonts = pendingFonts();
    const styled = mockComponentObject(
      'c3',
      'text',
      { ...MULTILINE, extra: { font: 'MagPDF 楷体' } },
      { x: 100, y: 200 },
    );
    const { controller, tap, field } = mountText({ objects: [styled], useFont: fonts.use });
    const metrics = { baseline: 20, width: 400 };
    measureProbe(metrics);
    try {
      tap(110, 210);
      const box = field()!;
      expect(fonts.asked).toEqual([['MagPDF 楷体', false]]);
      write(box, 'BL NO. 0042\n第三行');
      box.setSelectionRange(2, 7);
      const top = parseFloat(box.style.top);
      const width = parseFloat(box.style.width);

      metrics.baseline = 10;
      metrics.width = 500;
      await fonts.arrive(KAI);
      expect(field()).toBe(box);
      expect(parseFloat(box.style.top)).toBeCloseTo(top + 10, 6);
      expect(parseFloat(box.style.width)).toBeCloseTo(width + 100, 6);
      expect(box.value).toBe('BL NO. 0042\n第三行');
      expect([box.selectionStart, box.selectionEnd]).toEqual([2, 7]);
      expect(document.activeElement).toBe(box);
    } finally {
      controller.dispose();
    }
  });

  it('新建文字：建出来的第一行基线对上装上字体以后量出来的基线', async () => {
    const fonts = pendingFonts();
    const { controller, store, tap, field, places } = mountText({ useFont: fonts.use });
    const metrics = { baseline: 12, width: 50 };
    measureProbe(metrics);
    try {
      store.getState().setTextStyle({ font: 'MagPDF 黑体', bold: true });
      tap(100, 100);
      expect(fonts.asked).toEqual([['MagPDF 黑体', true]]);
      const box = field()!;
      write(box, 'Hello');
      metrics.baseline = 8;
      await fonts.arrive({ family: 'MagPDF 黑体', weight: 'bold' });
      const scale = cssPxPerPt(controller.view.zoom);
      const baseline = parseFloat(box.style.top) + TEXT_BOX_BORDER + 8;
      ctrlEnter(box);
      const pageY =
        (baseline - 20) / scale + controller.view.y - controller.pageLayout.pageRect(0).y;
      expect(places[0]!.at.y + 0.72 * 12).toBeCloseTo(pageY, 6);
    } finally {
      controller.dispose();
    }
  });

  it('输入法正在选字时字体到了：框还是那一个，选字不中断', async () => {
    const fonts = pendingFonts();
    const { controller, store, tap, field } = mountText({ useFont: fonts.use });
    try {
      store.getState().setTextStyle({ font: 'MagPDF 楷体' });
      tap(100, 100);
      const box = field()!;
      write(box, 'kai');
      box.dispatchEvent(new CompositionEvent('compositionstart', { bubbles: true }));
      await fonts.arrive(KAI);
      expect(field()).toBe(box);
      expect(box.value).toBe('kai');
      // 选字还没结束：Ctrl+Enter、Esc 仍然是输入法的
      ctrlEnter(box);
      press(box, 'Escape');
      expect(field()).toBe(box);
      box.dispatchEvent(new CompositionEvent('compositionend', { bubbles: true }));
      ctrlEnter(box);
      expect(field()).toBeNull();
    } finally {
      controller.dispose();
    }
  });

  it('开着框改样式：换字体、换粗细时去要，改别的不要；自动不要', () => {
    const fonts = pendingFonts();
    const { controller, store, tap } = mountText({ useFont: fonts.use });
    try {
      tap(100, 100);
      expect(fonts.asked).toEqual([]);
      store.getState().setTextStyle({ font: 'MagPDF 宋体' });
      store.getState().setTextStyle({ color: '#cc0000', italic: true });
      store.getState().setTextSize(30);
      store.getState().setTextStyle({ bold: true });
      store.getState().setTextStyle({ font: '' });
      expect(fonts.asked).toEqual([
        ['MagPDF 宋体', false],
        ['MagPDF 宋体', true],
      ]);
    } finally {
      controller.dispose();
    }
  });

  it('字体到之前框已经收掉：什么也不做', async () => {
    const fonts = pendingFonts();
    const { controller, store, tap, field, container } = mountText({ useFont: fonts.use });
    try {
      store.getState().setTextStyle({ font: 'MagPDF 楷体' });
      tap(100, 100);
      press(field()!, 'Escape');
      await fonts.arrive(KAI);
      expect(container.querySelector('.mg-canvas-text-edit')).toBeNull();
    } finally {
      controller.dispose();
    }
  });

  it('原有文字用的是内置字体：单行框换上它（按 PDF 里的名字问），字和光标不动，提示那一层跟着', async () => {
    const fonts = pendingFonts();
    const { controller, tap, input, container } = mountText({
      objects: [plainText()],
      texts: {
        t1: { content: 'BL NO. 0042', font: 'MagPDFKai-Regular', size: 12, editable: true },
      },
      useFont: fonts.use,
      check: () => Promise.resolve(null),
    });
    try {
      tap(110, 305);
      await vi.waitFor(() => expect(input()).not.toBeNull());
      const box = input()!;
      const before = [box.value, box.selectionStart, box.selectionEnd];
      expect(fonts.asked).toEqual([['MagPDFKai-Regular', false]]);
      expect(box.style.fontFamily).toBe(cssFamily('"MagPDFKai-Regular", sans-serif'));
      await fonts.arrive({ family: 'MagPDF 楷体', weight: 'bold' });
      expect(input()).toBe(box);
      expect(box.style.fontFamily).toBe(cssFamily('"MagPDF 楷体", sans-serif'));
      expect(box.style.fontWeight).toBe('bold');
      expect([box.value, box.selectionStart, box.selectionEnd]).toEqual(before);
      expect(document.activeElement).toBe(box);
      const mirror = container.querySelector<HTMLElement>('.mg-canvas-text-mirror')!;
      expect(mirror.style.fontFamily).toBe(box.style.fontFamily);
      expect(mirror.style.fontWeight).toBe('bold');
    } finally {
      controller.dispose();
    }
  });
});
