// @vitest-environment jsdom
// 控制器要往容器里放 canvas，需要 DOM；编辑器包的其他测试都是纯逻辑，跑在 node 环境里。
import { metrics } from '@magpdf/ui';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { COMPONENT_DEFAULTS, COMPONENT_DRAG_TYPE } from '../document/components';
import type {
  DocumentEditor,
  PageTransform,
  TextInfo,
  TextLineInfo,
} from '../document/documentEditor';
import { createMockDocument } from '../document/mockDocument';
import { transformRect } from '../document/pageSpace';
import type { PageObject } from '../document/types';
import type { Point, Rect } from '../geometry';
import { t } from '../i18n';
import { createEditorStore } from '../store/editorStore';
import { NUDGE_STEP_PT } from '../tools/selectTool';
import { cssPxPerPt } from '../view/viewState';
import { CanvasController, repaintedArea } from './canvasController';
import { GlTileRenderer } from './glRenderer';
import { AbortError } from './tileProvider';
import type { RawPixels, TileProvider, TileRequest, TileResult } from './tileProvider';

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

function mount(options: { readonly pages?: number; readonly editor?: DocumentEditor } = {}) {
  const store = createEditorStore();
  store.getState().openDocument(
    createMockDocument({
      id: 'doc',
      name: '测试.pdf',
      pageCount: options.pages ?? 1,
      template: 'report',
    }),
  );
  const container = document.createElement('div');
  document.body.append(container);
  const controller = new CanvasController({
    store,
    documentId: 'doc',
    container,
    ...(options.editor ? { editor: options.editor } : {}),
  });
  return { store, container, controller };
}

beforeEach(() => {
  // jsdom 没有画布上下文；叠加层拿不到 2D 上下文时控制器本来就会跳过绘制
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(null);
});

afterEach(() => {
  vi.restoreAllMocks();
  document.body.replaceChildren();
});

describe('页面的画面变了哪里', () => {
  const page = { index: 0, width: 200, height: 100, objects: [] };
  const rect: Rect = { x: 10, y: 20, width: 30, height: 40 };

  it('修订号没变就没变；变了而且说了变的是哪一块，只重画那一块', () => {
    expect(repaintedArea({ ...page, revision: 1 }, { ...page, revision: 1 })).toBeNull();
    expect(
      repaintedArea({ ...page, revision: 1 }, { ...page, revision: 2, damage: { since: 1, rect } }),
    ).toEqual(rect);
    expect(repaintedArea({ ...page, revision: 1 }, { ...page, revision: 2 })).toBe('page');
  });

  it('中间漏看了一次修订号：说的那一块不全，整页重画', () => {
    expect(
      repaintedArea({ ...page, revision: 1 }, { ...page, revision: 3, damage: { since: 2, rect } }),
    ).toBe('page');
  });

  it('模拟文档没有修订号：页面对象换了就整页重画', () => {
    expect(repaintedArea(page, { ...page, objects: [] })).toBe('page');
    expect(repaintedArea(page, page)).toBeNull();
  });
});

describe('画布上的“WebGL2 不可用”提示层', () => {
  it('WebGL2 可用时没有这一层，最上面是接收鼠标事件的叠加层', () => {
    vi.spyOn(GlTileRenderer, 'create').mockReturnValue(stubRenderer());
    const { container, controller } = mount();
    try {
      // 这一层盖住整个画布。哪怕只是标成 hidden 留在那里，样式表里的 display 也会让它照常显示，
      // 鼠标事件就到不了叠加层：滚轮、拖动、选择全部失灵。
      expect(container.querySelector('.mg-canvas-message')).toBeNull();
      expect(container.lastElementChild?.className).toBe('mg-canvas-overlay');
      expect(controller.hasWebGL).toBe(true);
    } finally {
      controller.dispose();
    }
    expect(container.childElementCount).toBe(0);
  });

  it('WebGL2 不可用时显示提示，释放时一并移除', () => {
    vi.spyOn(GlTileRenderer, 'create').mockReturnValue(null);
    const { container, controller } = mount();
    try {
      const message = container.querySelector('.mg-canvas-message');
      expect(message?.textContent).toBe(t.canvas.webglUnavailable);
      expect(controller.hasWebGL).toBe(false);
    } finally {
      controller.dispose();
    }
    expect(container.childElementCount).toBe(0);
  });
});

describe('工具产生的修改交给谁', () => {
  function recordingEditor() {
    const calls: unknown[][] = [];
    const editor: DocumentEditor = {
      transformObjects: (changes) => calls.push(['transform', changes]),
      deleteObjects: (ids) => calls.push(['delete', ids]),
      placeComponent: (page, kind, at) => calls.push(['place', page, kind, at]),
      updateComponent: (id, values) => calls.push(['update', id, values]),
      readText: () => Promise.resolve(null),
      setText: (id, text) => calls.push(['setText', id, text]),
      readStyle: () => Promise.resolve({ fill: null, stroke: null }),
      setFill: (ids, color) => calls.push(['setFill', ids, color]),
      reorder: (ids, op) => calls.push(['reorder', ids, op]),
      undo: () => calls.push(['undo']),
      redo: () => calls.push(['redo']),
      jumpHistory: (index) => calls.push(['jump', index]),
    };
    return { editor, calls };
  }

  it('文档有修改入口（引擎打开的）：微移、删除、撤销、重做都交给它，store 里的快照不动', () => {
    vi.spyOn(GlTileRenderer, 'create').mockReturnValue(stubRenderer());
    const { editor, calls } = recordingEditor();
    const { store, controller } = mount({ pages: 2, editor });
    try {
      const snapshot = store.getState().documents.doc!.snapshot;
      const onFirst = snapshot.pages[0]!.objects[0]!.id;
      const onSecond = snapshot.pages[1]!.objects[0]!.id;
      store.getState().setSelection('doc', [onFirst, onSecond]);

      expect(controller.runCommand('edit.nudgeRight')).toBe(true);
      // 两页上各有一个选中的对象：按页分开，平移在哪一页上都是同一个矩阵
      expect(calls).toHaveLength(1);
      const changes = calls[0]![1] as PageTransform[];
      expect(changes.map((change) => [change.page, change.ids])).toEqual([
        [0, [onFirst]],
        [1, [onSecond]],
      ]);
      for (const change of changes) {
        const expected = [1, 0, 0, 1, NUDGE_STEP_PT, 0];
        change.matrix.forEach((value, i) => expect(value).toBeCloseTo(expected[i]!, 9));
      }

      expect(controller.runCommand('edit.delete')).toBe(true);
      expect(controller.runCommand('edit.undo')).toBe(true);
      expect(controller.runCommand('edit.redo')).toBe(true);
      expect(calls.slice(1)).toEqual([['delete', [onFirst, onSecond]], ['undo'], ['redo']]);
      expect(store.getState().documents.doc!.snapshot).toBe(snapshot);
    } finally {
      controller.dispose();
    }
  });

  it('只能叠加内容的页上的对象：微移、删除都不交给修改入口，别的页照常', () => {
    vi.spyOn(GlTileRenderer, 'create').mockReturnValue(stubRenderer());
    const { editor, calls } = recordingEditor();
    const { store, controller } = mount({ pages: 2, editor });
    try {
      const snapshot = store.getState().documents.doc!.snapshot;
      const [first, second] = snapshot.pages;
      // 第 1 页没有通过保真校验
      store.getState().updateSnapshot('doc', {
        ...snapshot,
        pages: [{ ...first!, overlayOnly: { reason: '测试' } }, second!],
      });
      const onFirst = first!.objects[0]!.id;
      const onSecond = second!.objects[0]!.id;

      store.getState().setSelection('doc', [onFirst]);
      expect(controller.runCommand('edit.nudgeRight')).toBe(true);
      expect(controller.runCommand('edit.delete')).toBe(true);
      // 选区里混着能改的对象也一样：整个选区都不动
      store.getState().setSelection('doc', [onSecond, onFirst]);
      controller.runCommand('edit.nudgeRight');
      controller.runCommand('edit.delete');
      expect(calls).toEqual([]);

      store.getState().setSelection('doc', [onSecond]);
      controller.runCommand('edit.delete');
      expect(calls).toEqual([['delete', [onSecond]]]);
    } finally {
      controller.dispose();
    }
  });

  it('调整层级：选中的对象交给修改入口；选区碰到只能叠加内容的页就不发，新加的对象也一样', () => {
    vi.spyOn(GlTileRenderer, 'create').mockReturnValue(stubRenderer());
    const { editor, calls } = recordingEditor();
    const { store, controller } = mount({ pages: 2, editor });
    try {
      const snapshot = store.getState().documents.doc!.snapshot;
      const [first, second] = snapshot.pages;
      const onFirst = first!.objects[0]!.id;
      const onSecond = second!.objects[0]!.id;
      store.getState().setSelection('doc', [onSecond]);
      expect(controller.runCommand('object.bringToFront')).toBe(true);
      expect(controller.runCommand('object.sendBackward')).toBe(true);
      expect(calls).toEqual([
        ['reorder', [onSecond], 'front'],
        ['reorder', [onSecond], 'backward'],
      ]);

      store.getState().updateSnapshot('doc', {
        ...snapshot,
        pages: [
          {
            ...first!,
            overlayOnly: { reason: '测试' },
            objects: first!.objects.map((o, i) => (i === 0 ? { ...o, added: true } : o)),
          },
          second!,
        ],
      });
      store.getState().setSelection('doc', [onFirst]);
      controller.runCommand('object.bringForward');
      expect(calls).toHaveLength(2);
    } finally {
      controller.dispose();
    }
  });

  it('模拟文档调整层级：直接改 store 里这一页的对象顺序', () => {
    vi.spyOn(GlTileRenderer, 'create').mockReturnValue(stubRenderer());
    const { store, controller } = mount();
    try {
      const before = store.getState().documents.doc!.snapshot.pages[0]!.objects.map((o) => o.id);
      expect(before.length).toBeGreaterThan(1);
      store.getState().setSelection('doc', [before[0]!]);
      controller.runCommand('object.bringToFront');
      const after = store.getState().documents.doc!.snapshot.pages[0]!.objects.map((o) => o.id);
      expect(after).toEqual([...before.slice(1), before[0]]);
      expect(store.getState().documents.doc!.history.at(-1)).toBe(t.history.reorder.front);
    } finally {
      controller.dispose();
    }
  });

  it('文档没有修改入口（模拟文档）：照旧直接改 store 里的快照；撤销没有可做的', () => {
    vi.spyOn(GlTileRenderer, 'create').mockReturnValue(stubRenderer());
    const { store, controller } = mount();
    try {
      const before = store.getState().documents.doc!.snapshot;
      const object = before.pages[0]!.objects[0]!;
      store.getState().setSelection('doc', [object.id]);

      controller.runCommand('edit.nudgeRight');
      const moved = store.getState().documents.doc!.snapshot;
      expect(moved.pages[0]!.objects[0]!.bbox.x).toBeCloseTo(object.bbox.x + NUDGE_STEP_PT, 9);
      expect(moved.version).toBe(before.version + 1);

      // 按键算处理过了（不落到浏览器的默认行为上），但文档不变
      expect(controller.runCommand('edit.undo')).toBe(true);
      expect(store.getState().documents.doc!.snapshot).toBe(moved);

      controller.runCommand('edit.delete');
      expect(store.getState().documents.doc!.snapshot.pages[0]!.objects).not.toContainEqual(
        expect.objectContaining({ id: object.id }),
      );
    } finally {
      controller.dispose();
    }
  });

  describe('删除骑缝章的分片', () => {
    /** 两页的文档，第 1 页的第一个对象换成骑缝章的一条分片 */
    function mountSeam(editor?: DocumentEditor) {
      vi.spyOn(GlTileRenderer, 'create').mockReturnValue(stubRenderer());
      const mounted = mount({ pages: 2, ...(editor ? { editor } : {}) });
      const snapshot = mounted.store.getState().documents.doc!.snapshot;
      const [first, second] = snapshot.pages;
      const [part, other] = first!.objects;
      mounted.store.getState().updateSnapshot('doc', {
        ...snapshot,
        pages: [
          {
            ...first!,
            objects: [
              {
                ...part!,
                type: 'image',
                image: {
                  kind: 'seal',
                  name: '公章.png',
                  pixelWidth: 10,
                  pixelHeight: 10,
                  dpi: 72,
                  seam: { group: 'seam-1', index: 1, count: 2 },
                },
              },
              ...first!.objects.slice(1),
            ],
          },
          second!,
        ],
      });
      return { ...mounted, partId: part!.id, otherId: other!.id, onSecond: second!.objects[0]!.id };
    }

    it('选中的有分片：Delete 不删，记下要问的事；取消之后再按 Delete 还是问，不是没反应', () => {
      const { editor, calls } = recordingEditor();
      const { store, controller, partId } = mountSeam(editor);
      try {
        store.getState().setSelection('doc', [partId]);
        expect(controller.runCommand('edit.delete')).toBe(true);
        expect(calls).toEqual([]);
        expect(store.getState().seamDeleteQuestion).toEqual({
          documentId: 'doc',
          ids: [partId],
          parts: 1,
        });
        // 取消：问题撤掉，选区还是这一条
        store.getState().setSeamDeleteQuestion(null);
        expect(store.getState().documents.doc!.selection).toEqual([partId]);
        controller.runCommand('edit.delete');
        expect(calls).toEqual([]);
        expect(store.getState().seamDeleteQuestion).toMatchObject({ ids: [partId], parts: 1 });
      } finally {
        controller.dispose();
      }
    });

    it('分片和别的对象一起选中：整批都先不删，问的时候带着全部要删的对象', () => {
      const { editor, calls } = recordingEditor();
      const { store, controller, partId, otherId, onSecond } = mountSeam(editor);
      try {
        store.getState().setSelection('doc', [partId, otherId, onSecond]);
        controller.runCommand('edit.delete');
        expect(calls).toEqual([]);
        expect(store.getState().seamDeleteQuestion).toEqual({
          documentId: 'doc',
          ids: [partId, otherId, onSecond],
          parts: 1,
        });
      } finally {
        controller.dispose();
      }
    });

    it('选中的里没有分片：照旧马上删，不问', () => {
      const { editor, calls } = recordingEditor();
      const { store, controller, otherId } = mountSeam(editor);
      try {
        store.getState().setSelection('doc', [otherId]);
        controller.runCommand('edit.delete');
        expect(calls).toEqual([['delete', [otherId]]]);
        expect(store.getState().seamDeleteQuestion).toBeNull();
      } finally {
        controller.dispose();
      }
    });

    it('只能叠加内容的页上的原有对象不让删，也就不问', () => {
      const { editor, calls } = recordingEditor();
      const { store, controller, partId } = mountSeam(editor);
      try {
        const snapshot = store.getState().documents.doc!.snapshot;
        store.getState().updateSnapshot('doc', {
          ...snapshot,
          pages: [{ ...snapshot.pages[0]!, overlayOnly: { reason: '测试' } }, snapshot.pages[1]!],
        });
        store.getState().setSelection('doc', [partId]);
        controller.runCommand('edit.delete');
        expect(calls).toEqual([]);
        expect(store.getState().seamDeleteQuestion).toBeNull();
      } finally {
        controller.dispose();
      }
    });

    it('文档没有修改入口（模拟文档）：也问；问的时候快照不变', () => {
      const { store, controller, partId } = mountSeam();
      try {
        const before = store.getState().documents.doc!.snapshot;
        store.getState().setSelection('doc', [partId]);
        controller.runCommand('edit.delete');
        expect(store.getState().documents.doc!.snapshot).toBe(before);
        expect(store.getState().seamDeleteQuestion).toMatchObject({ ids: [partId], parts: 1 });
      } finally {
        controller.dispose();
      }
    });
  });

  describe('双击原位改字', () => {
    const info: TextInfo = { content: 'BL NO. 0042', font: 'Helvetica', size: 12, editable: true };

    function mountText(
      readText: DocumentEditor['readText'] = async () => info,
      readTextLine?: DocumentEditor['readTextLine'],
    ) {
      vi.spyOn(GlTileRenderer, 'create').mockReturnValue(stubRenderer());
      vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockReturnValue(
        new DOMRect(0, 0, 800, 600),
      );
      const { editor, calls } = recordingEditor();
      const read = vi.fn(readText);
      const readLine = readTextLine ? vi.fn(readTextLine) : undefined;
      const { controller, container, store } = mount({
        editor: {
          ...editor,
          readText: read,
          // 第三个参数有才记（老办法只改一个对象时不给）
          setText: (id, text, options) =>
            calls.push(options ? ['setText', id, text, options] : ['setText', id, text]),
          ...(readLine ? { readTextLine: readLine } : {}),
        },
      });
      const overlay = container.querySelector('.mg-canvas-overlay')!;
      const page = store.getState().documents.doc!.snapshot.pages[0]!;
      const object = page.objects.find(({ appearance }) => appearance?.kind === 'text')!;
      const doubleClick = () => {
        const view = controller.view;
        const scale = cssPxPerPt(view.zoom);
        const rect = controller.pageLayout.pageRect(0);
        const box = object.bbox;
        overlay.dispatchEvent(
          new MouseEvent('dblclick', {
            bubbles: true,
            clientX: metrics.rulerSize + (rect.x + box.x + box.width / 2 - view.x) * scale,
            clientY: metrics.rulerSize + (rect.y + box.y + box.height / 2 - view.y) * scale,
          }),
        );
      };
      const field = () => container.querySelector<HTMLInputElement>('.mg-canvas-text-edit');
      const open = async () => {
        doubleClick();
        await vi.waitFor(() => expect(field()).not.toBeNull());
        return field()!;
      };
      return { controller, store, object, read, readLine, calls, doubleClick, field, open };
    }

    function press(input: HTMLInputElement, key: string, options: KeyboardEventInit = {}) {
      input.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, ...options }));
    }

    it('在文字位置聚焦，缩放时跟随，输入法选词期间不提交也不退出', async () => {
      const { controller, store, object, read, calls, field, open } = mountText();
      try {
        const input = await open();
        expect(read).toHaveBeenCalledExactlyOnceWith(object.id);
        expect(document.activeElement).toBe(input);
        expect(input.value).toBe(info.content);
        const left = parseFloat(input.style.left);
        const page = controller.pageLayout.pageRect(0);
        const zoom = controller.view.zoom;
        expect(left + 4).toBeCloseTo(
          metrics.rulerSize + (page.x + object.bbox.x - controller.view.x) * cssPxPerPt(zoom),
        );
        controller.zoomAtPoint({ x: 0, y: 0 }, zoom * 2);
        expect(parseFloat(input.style.left)).not.toBe(left);

        input.dispatchEvent(new CompositionEvent('compositionstart'));
        input.value = '提单号 0043';
        press(input, 'Enter');
        press(input, 'Escape');
        expect(calls).toEqual([]);
        expect(field()).toBe(input);
        input.dispatchEvent(new CompositionEvent('compositionend'));
        press(input, 'Enter', { isComposing: true });
        expect(calls).toEqual([]);

        press(input, 'Enter', { ctrlKey: true });
        input.dispatchEvent(new FocusEvent('blur'));
        expect(field()).toBeNull();
        expect(calls).toEqual([['setText', object.id, '提单号 0043']]);
        expect(store.getState().documents.doc!.snapshot.version).toBe(0);
      } finally {
        controller.dispose();
      }
    });

    it('空字提示并保留输入框，Esc 放弃，点到框外时提交', async () => {
      const { controller, store, object, calls, field, open } = mountText();
      try {
        let input = await open();
        input.value = '';
        press(input, 'Enter');
        expect(input.getAttribute('aria-invalid')).toBe('true');
        expect(store.getState().statusMessage?.text).toBe(t.properties.textEmpty);
        input.value = '放弃这次修改';
        press(input, 'Escape');
        expect(field()).toBeNull();
        expect(calls).toEqual([]);

        input = await open();
        input.value = '点到框外';
        document.body.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }));
        expect(field()).toBeNull();
        expect(calls).toEqual([['setText', object.id, '点到框外']]);
      } finally {
        controller.dispose();
      }
    });

    it('先点到别处时丢弃迟到的文字详情，保真受限的对象也不读', async () => {
      let completeRead!: (value: TextInfo) => void;
      const pending = new Promise<TextInfo>((resolve) => {
        completeRead = resolve;
      });
      const { controller, store, read, doubleClick, field } = mountText(() => pending);
      try {
        doubleClick();
        expect(read).toHaveBeenCalledTimes(1);
        document.body.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }));
        completeRead(info);
        await pending;
        await Promise.resolve();
        expect(field()).toBeNull();

        const snapshot = store.getState().documents.doc!.snapshot;
        store.getState().updateSnapshot('doc', {
          ...snapshot,
          pages: [{ ...snapshot.pages[0]!, overlayOnly: { reason: '测试' } }],
        });
        doubleClick();
        expect(field()).toBeNull();
        expect(read).toHaveBeenCalledTimes(1);
        expect(store.getState().statusMessage?.text).toBe(t.canvas.textOverlayOnly);
      } finally {
        controller.dispose();
      }
    });

    describe('整行改', () => {
      /** 引擎把这一页的第一个文字对象和第二个对象认成一行 */
      function lineOf(ids: readonly string[], text = '提单号 BL NO. 0042'): TextLineInfo {
        return {
          ids,
          text,
          bounds: { x: 50, y: 60, width: 300, height: 14 },
          segments: ids.map((id, i) => ({ id, start: i * 4, end: i * 4 + 3 })),
        };
      }

      it('编辑框里是整行的字、盖住整行，光标不全选；提交按整行改，一次', async () => {
        let ids: string[] = [];
        const { controller, object, store, calls, readLine, open, field } = mountText(
          async () => info,
          async () => lineOf(ids),
        );
        try {
          const page = store.getState().documents.doc!.snapshot.pages[0]!;
          const other = page.objects.find((o) => o.id !== object.id)!;
          ids = [object.id, other.id];
          const input = await open();
          expect(readLine).toHaveBeenCalledExactlyOnceWith(object.id);
          expect(input.value).toBe('提单号 BL NO. 0042');
          expect(input.selectionStart).toBe(input.selectionEnd);
          // 盖住整行：宽 300 pt 加两边各 4 px，再留三成字号（首尾两个字的空边）
          const scale = cssPxPerPt(controller.view.zoom);
          const fontPx = Math.max(11, 12 * scale);
          expect(parseFloat(input.style.width)).toBeCloseTo(300 * scale + 8 + 0.3 * fontPx, 2);
          input.value = '提单号 BL NO. 0043';
          press(input, 'Enter');
          expect(field()).toBeNull();
          expect(calls).toEqual([['setText', object.id, '提单号 BL NO. 0043', { scope: 'line' }]]);
        } finally {
          controller.dispose();
        }
      });

      it('行里有锁定的对象：只改点到的这一个；对象已经不在页面上也一样', async () => {
        let ids: string[] = [];
        const { controller, object, store, calls, open, field } = mountText(
          async () => info,
          async () => lineOf(ids),
        );
        try {
          const page = store.getState().documents.doc!.snapshot.pages[0]!;
          const other = page.objects.find((o) => o.id !== object.id)!;
          ids = [object.id, other.id];
          store.getState().setLocked('doc', [other.id], true);
          let input = await open();
          expect(input.value).toBe(info.content);
          input.value = 'BL NO. 0043';
          press(input, 'Enter');
          expect(calls).toEqual([['setText', object.id, 'BL NO. 0043']]);

          ids = [object.id, 'p0-不存在'];
          input = await open();
          expect(input.value).toBe(info.content);
          press(input, 'Escape');
          expect(field()).toBeNull();
        } finally {
          controller.dispose();
        }
      });

      it('读一行出错（引擎不认）：退回只改点到的这一个，不提示', async () => {
        const { controller, store, calls, open, field } = mountText(
          async () => info,
          () => Promise.reject(new Error('不认识 text.line')),
        );
        try {
          const input = await open();
          expect(input.value).toBe(info.content);
          // 只改一个对象时和老办法一样：全选
          expect([input.selectionStart, input.selectionEnd]).toEqual([0, info.content.length]);
          expect(store.getState().statusMessage).toBeNull();
          input.value = '改了';
          press(input, 'Enter');
          expect(field()).toBeNull();
          expect(calls).toEqual([['setText', expect.any(String), '改了']]);
        } finally {
          controller.dispose();
        }
      });

      it('等引擎回话的时候点到别处：这次编辑取消，迟到的一行不再开框', async () => {
        let arrive!: (line: TextLineInfo) => void;
        const pending = new Promise<TextLineInfo>((resolve) => (arrive = resolve));
        const { controller, object, readLine, calls, doubleClick, field } = mountText(
          async () => info,
          () => pending,
        );
        try {
          doubleClick();
          expect(readLine).toHaveBeenCalledTimes(1);
          expect(field()).toBeNull();
          document.body.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }));
          arrive(lineOf([object.id]));
          await pending;
          await new Promise((resolve) => setTimeout(resolve, 0));
          expect(field()).toBeNull();
          expect(calls).toEqual([]);
        } finally {
          controller.dispose();
        }
      });

      it('点到的对象自己不能改：状态栏写原因，不开编辑框', async () => {
        const reason = '这段文字没有字符映射，不能直接修改，可以整体移动和缩放';
        let ids: string[] = [];
        const { controller, store, object, doubleClick, field } = mountText(
          async () => ({ ...info, editable: false, reason }),
          async () => ({ ...lineOf(ids), blocked: reason }),
        );
        try {
          ids = [object.id];
          doubleClick();
          await vi.waitFor(() => expect(store.getState().statusMessage?.text).toBe(reason));
          expect(field()).toBeNull();
        } finally {
          controller.dispose();
        }
      });
    });
  });
});

describe('拖动预览（方案 3.2）', () => {
  /** 瓦片请求先攒着，测试决定什么时候给结果。给出来的“像素”上带着是哪一层、哪一块。 */
  class ManualProvider implements TileProvider {
    readonly concurrency = 64;
    readonly requests: {
      readonly request: TileRequest;
      done: boolean;
      readonly resolve: () => void;
      readonly fail: () => void;
    }[] = [];

    constructor(readonly layers: boolean) {}

    renderTile(request: TileRequest): Promise<TileResult> {
      return new Promise((resolve, reject) => {
        const { width, height } = request.pixelRect;
        const pixels = {
          data: new Uint8Array(4),
          width,
          height,
          layer: request.layer?.mode ?? 'page',
          tile: `${request.tx}/${request.ty}`,
        } as RawPixels;
        const entry = {
          request,
          done: false,
          resolve: () => {
            entry.done = true;
            resolve({ width, height, pixels });
          },
          fail: () => {
            entry.done = true;
            reject(new Error('渲染失败'));
          },
        };
        request.signal.addEventListener('abort', () => {
          entry.done = true;
          reject(new AbortError());
        });
        this.requests.push(entry);
      });
    }

    /** 还没有结果的请求里，属于某一层的（`page` 是平常的整页瓦片） */
    pending(layer: 'page' | 'without' | 'only') {
      return this.requests.filter(
        (entry) => !entry.done && (entry.request.layer?.mode ?? 'page') === layer,
      );
    }
  }

  interface Drawn {
    readonly rect: Rect;
    readonly texture: { readonly layer: string; readonly tile: string } | null;
    /** 按平行四边形画的（旋转、斜切、翻转的预览）：两条边的向量 */
    readonly axes?: readonly [Point, Point];
  }

  /** 等瓦片结果的回调跑完。 */
  const flush = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

  /**
   * 一页 600×800 pt 的文档，上面两个对象，像引擎打开的文档那样带修订号，修改交给 `editor`。
   * 修改入口照 `EngineSession` 的做法先把包围盒挪过去；`accept` 为 false 时什么也不做（修改被拒绝）。
   */
  function mount(options: { readonly layers?: boolean; readonly accept?: boolean } = {}) {
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) => {
      frames.push(callback);
      return frames.length;
    });
    vi.stubGlobal('cancelAnimationFrame', () => undefined);
    // jsdom 没有指针捕获
    Object.assign(HTMLElement.prototype, {
      setPointerCapture: () => undefined,
      releasePointerCapture: () => undefined,
      hasPointerCapture: () => false,
    });

    const draws: Drawn[] = [];
    const deleted: unknown[] = [];
    vi.spyOn(GlTileRenderer, 'create').mockReturnValue({
      isLost: false,
      frameStats: { draws: 0, uploads: 0 },
      resize: () => undefined,
      beginFrame: () => {
        draws.length = 0;
      },
      drawQuad: (rect: Rect, texture: Drawn['texture']) => {
        draws.push({ rect, texture });
      },
      drawParallelogram: (origin: Point, axisX: Point, axisY: Point, texture: Drawn['texture']) => {
        const rect = { x: origin.x, y: origin.y, width: 0, height: 0 };
        draws.push({ rect, texture, axes: [axisX, axisY] });
      },
      endFrame: () => undefined,
      // “纹理”就是像素对象本身，上面带着层和位置的标记
      uploadTexture: (pixels: unknown) => pixels,
      deleteTexture: (texture: unknown) => {
        deleted.push(texture);
      },
      onContextLost: () => () => undefined,
      dispose: () => undefined,
    } as unknown as GlTileRenderer);

    const store = createEditorStore();
    store.getState().openDocument({
      id: 'doc',
      name: '测试.pdf',
      dirty: false,
      version: 0,
      pages: [
        {
          index: 0,
          width: 600,
          height: 800,
          revision: 1,
          objects: [
            {
              id: 'p0-1',
              type: 'path',
              name: 'a',
              bbox: { x: 100, y: 100, width: 80, height: 60 },
            },
            {
              id: 'p0-2',
              type: 'path',
              name: 'b',
              bbox: { x: 300, y: 400, width: 50, height: 50 },
            },
          ],
        },
      ],
    });
    // 这一组看的是分层预览和松手后的处理，拖多少就挪多少：吸附关掉（吸附另有测试）
    store.getState().setViewAids({ snap: false });
    const snapshot = () => store.getState().documents.doc!.snapshot;

    const edits: PageTransform[][] = [];
    const duplicates: { ids: readonly string[]; offset: { x: number; y: number } }[] = [];
    const editor: DocumentEditor = {
      copyObjects: () => undefined,
      duplicateObjects: (ids, offset) => {
        duplicates.push({ ids, offset });
      },
      transformObjects: (changes) => {
        edits.push([...changes]);
        if (options.accept === false) return;
        const current = snapshot();
        store.getState().updateSnapshot('doc', {
          ...current,
          pages: current.pages.map((page) => {
            const change = changes.find((c) => c.page === page.index);
            if (!change) return page;
            return {
              ...page,
              objects: page.objects.map((object) =>
                change.ids.includes(object.id)
                  ? { ...object, bbox: transformRect(change.matrix, object.bbox) }
                  : object,
              ),
            };
          }),
        });
      },
      deleteObjects: () => undefined,
      placeComponent: () => undefined,
      updateComponent: () => undefined,
      readText: () => Promise.resolve(null),
      setText: () => undefined,
      readStyle: () => Promise.resolve({ fill: null, stroke: null }),
      setFill: () => undefined,
      reorder: () => undefined,
      undo: () => undefined,
      redo: () => undefined,
      jumpHistory: () => undefined,
    };

    const container = document.createElement('div');
    container.getBoundingClientRect = () => new DOMRect(0, 0, 800, 600);
    document.body.append(container);
    const provider = new ManualProvider(options.layers ?? true);
    const controller = new CanvasController({
      store,
      documentId: 'doc',
      container,
      provider,
      editor,
    });
    const overlay = container.querySelector('.mg-canvas-overlay')!;

    /** 跑完等着的帧。`at` 是传给帧回调的时间，默认现在。 */
    const frame = (at = performance.now()) => {
      for (const callback of frames.splice(0)) callback(at);
    };
    /** 页面坐标里的一点在窗口里的位置（标尺占了左、上各一条） */
    const client = (x: number, y: number) => {
      const view = controller.view;
      const pageRect = controller.pageLayout.pageRect(0);
      const scale = cssPxPerPt(view.zoom);
      const ruler = 20;
      return {
        x: (pageRect.x + x - view.x) * scale + ruler,
        y: (pageRect.y + y - view.y) * scale + ruler,
      };
    };
    const pointer = (type: string, at: { x: number; y: number }, init: MouseEventInit = {}) => {
      overlay.dispatchEvent(
        new MouseEvent(type, { clientX: at.x, clientY: at.y, button: 0, bubbles: true, ...init }),
      );
    };
    /** 页面的修订号加一，像引擎推送 doc.changed 之后那样 */
    const repaint = () => {
      const current = snapshot();
      store.getState().updateSnapshot('doc', {
        ...current,
        pages: current.pages.map((page) => ({ ...page, revision: (page.revision ?? 0) + 1 })),
      });
    };
    /** 给某一层等着的请求结果，等回调跑完 */
    const deliver = async (layer: 'page' | 'without' | 'only') => {
      for (const entry of provider.pending(layer)) entry.resolve();
      await flush();
    };
    const drawn = (layer: string) => draws.filter((draw) => draw.texture?.layer === layer);

    return {
      store,
      controller,
      provider,
      edits,
      duplicates,
      deleted,
      draws,
      drawn,
      frame,
      client,
      pointer,
      repaint,
      deliver,
      snapshot,
    };
  }

  /** 页面先画出来，然后按住第一个对象拖出去 (40, 30) 个像素。 */
  async function startDrag(context: ReturnType<typeof mount>) {
    const { frame, deliver, client, pointer } = context;
    frame();
    await deliver('page');
    frame();
    const from = client(140, 130);
    pointer('pointerdown', from);
    pointer('pointermove', { x: from.x + 40, y: from.y + 30 });
    frame();
    return from;
  }

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('图层面板里隐藏的对象：整页瓦片带上 without，开关一下重新要；点不中；拖动预览的底图也不画它', async () => {
    const context = mount();
    const { store, controller, provider, frame, deliver, client, pointer } = context;
    try {
      frame();
      expect(provider.pending('page').length).toBeGreaterThan(0);
      expect(provider.pending('without')).toEqual([]);
      await deliver('page');

      store.getState().setHidden('doc', ['p0-2'], true);
      frame();
      const hiddenTiles = provider.pending('without');
      expect(hiddenTiles.length).toBeGreaterThan(0);
      for (const entry of hiddenTiles) expect(entry.request.layer?.objects).toEqual(['p0-2']);
      await deliver('without');

      // 隐藏的对象点不中
      pointer('pointerdown', client(320, 420));
      pointer('pointerup', client(320, 420));
      expect(store.getState().documents.doc!.selection).toEqual([]);

      // 拖另一个对象：底图把被拖的和隐藏的都去掉
      const from = client(140, 130);
      pointer('pointerdown', from);
      pointer('pointermove', { x: from.x + 40, y: from.y + 30 });
      frame();
      const base = provider.pending('without');
      expect(base.length).toBeGreaterThan(0);
      for (const entry of base) expect(entry.request.layer?.objects).toEqual(['p0-1', 'p0-2']);
      pointer('pointerup', { x: from.x + 40, y: from.y + 30 });

      // 再显示出来：重新要不带 layer 的整页瓦片
      store.getState().setHidden('doc', ['p0-2'], false);
      frame();
      expect(provider.pending('page').length).toBeGreaterThan(0);
    } finally {
      controller.dispose();
    }
  });

  it('旋转：在选框角外按住转 90°，松手时交给修改入口的是页面坐标里绕对象中心的旋转', async () => {
    const context = mount();
    const { store, controller, edits, frame, deliver, client, pointer } = context;
    try {
      frame();
      await deliver('page');
      store.getState().setSelection('doc', ['p0-1']);
      // 对象 (100, 100) 80×60，中心 (140, 130)；按在左上角往外 12 个像素（旋转热区）
      const corner = client(100, 100);
      const from = { x: corner.x - 12, y: corner.y - 12 };
      const center = client(140, 130);
      const to = { x: center.x - (from.y - center.y), y: center.y + (from.x - center.x) };
      pointer('pointerdown', from);
      pointer('pointermove', to);
      pointer('pointerup', to);
      expect(edits).toHaveLength(1);
      const [change] = edits[0]!;
      expect(change!.ids).toEqual(['p0-1']);
      const m = change!.matrix;
      expect(m[0]).toBeCloseTo(0, 6);
      expect(m[1]).toBeCloseTo(1, 6);
      expect(m[0] * 140 + m[2] * 130 + m[4]).toBeCloseTo(140, 4);
      expect(m[1] * 140 + m[3] * 130 + m[5]).toBeCloseTo(130, 4);
    } finally {
      controller.dispose();
    }
  });

  it('锁定、隐藏的对象：点不中，全选也跳过；画面照常（锁定的不去掉）', async () => {
    const context = mount();
    const { store, controller, provider, frame, deliver, client, pointer } = context;
    try {
      frame();
      await deliver('page');
      store.getState().setLocked('doc', ['p0-1'], true);
      frame();
      expect(provider.pending('without')).toEqual([]);
      pointer('pointerdown', client(140, 130));
      pointer('pointerup', client(140, 130));
      expect(store.getState().documents.doc!.selection).toEqual([]);
      controller.runCommand('edit.selectAll');
      expect(store.getState().documents.doc!.selection).toEqual(['p0-2']);
      store.getState().setHidden('doc', ['p0-2'], true);
      controller.runCommand('edit.selectAll');
      expect(store.getState().documents.doc!.selection).toEqual([]);
    } finally {
      controller.dispose();
    }
  });

  it('拖动一开始要两层瓦片；到齐之前照旧，到齐之后底图盖在上面、对象层跟着鼠标走', async () => {
    const context = mount();
    const { controller, provider, drawn, frame, deliver, pointer } = context;
    try {
      const from = await startDrag(context);
      // 底图：这一页在视口里的每一块；对象层：盖住对象的那一块
      const level = provider.pending('without')[0]!.request.level;
      const visible = provider.requests.filter(
        (entry) => !entry.request.layer && entry.request.level === level,
      );
      expect(provider.pending('without')).toHaveLength(visible.length);
      expect(provider.pending('only').map((entry) => entry.request.tx)).toEqual([0]);
      for (const entry of [...provider.pending('without'), ...provider.pending('only')]) {
        expect(entry.request.layer?.objects).toEqual(['p0-1']);
      }
      expect(controller.dragPreview).toMatchObject({ ready: false, held: false });
      expect(drawn('without')).toEqual([]);

      // 只到了一层：还不能用
      await deliver('without');
      frame();
      expect(controller.dragPreview?.ready).toBe(false);
      expect(drawn('without')).toEqual([]);

      await deliver('only');
      frame();
      expect(controller.dragPreview).toMatchObject({
        ready: true,
        baseTiles: visible.length,
        objectTiles: 1,
      });
      expect(controller.dragPreview?.readyMs).toBeGreaterThanOrEqual(0);
      // 画的顺序：平常的瓦片、底图、对象层
      const order = context.draws.map((draw) => draw.texture?.layer ?? 'paper');
      expect(order.lastIndexOf('page')).toBeLessThan(order.indexOf('without'));
      expect(order.lastIndexOf('without')).toBeLessThan(order.indexOf('only'));
      expect(drawn('without')).toHaveLength(visible.length);
      // 对象层那一块比它原来的位置（底图里同一块瓦片）挪了正好 (40, 30) 个像素
      const home = drawn('without').find((draw) => draw.texture?.tile === '0/0')!.rect;
      const moved = drawn('only')[0]!.rect;
      expect([moved.x - home.x, moved.y - home.y]).toEqual([40, 30]);
      expect([moved.width, moved.height]).toEqual([home.width, home.height]);

      // 接着拖：只是换个位置画，不再发任何请求
      const sent = provider.requests.length;
      pointer('pointermove', { x: from.x + 75, y: from.y - 12 });
      frame();
      const later = drawn('only')[0]!.rect;
      expect([later.x - home.x, later.y - home.y]).toEqual([75, -12]);
      expect(provider.requests).toHaveLength(sent);
    } finally {
      controller.dispose();
    }
  });

  it('按住 Alt 拖：原来的不动、底图不去掉它，松手交给复制；接着松开 Alt 归画布', async () => {
    const context = mount();
    const { controller, edits, duplicates, drawn, frame, deliver, client, pointer } = context;
    try {
      frame();
      await deliver('page');
      frame();
      const from = client(140, 130);
      const to = { x: from.x + 40, y: from.y + 30 };
      pointer('pointerdown', from, { altKey: true });
      pointer('pointermove', to, { altKey: true });
      frame();
      await deliver('without');
      await deliver('only');
      frame();
      expect(drawn('only')).toHaveLength(1);
      expect(drawn('without')).toEqual([]);

      pointer('pointerup', to, { altKey: true });
      expect(edits).toEqual([]);
      const scale = cssPxPerPt(controller.view.zoom);
      expect(duplicates).toHaveLength(1);
      expect(duplicates[0]!.ids).toEqual(['p0-1']);
      expect(duplicates[0]!.offset.x).toBeCloseTo(40 / scale, 6);
      expect(duplicates[0]!.offset.y).toBeCloseTo(30 / scale, 6);
      // 松开 Alt 的那一下拦下；之后照旧不归画布
      const release = () => new KeyboardEvent('keyup', { key: 'Alt' });
      expect(controller.handleModifiers(release())).toBe(true);
      expect(controller.handleModifiers(release())).toBe(false);
    } finally {
      controller.dispose();
    }
  });

  it('拖控制点缩放：对象层按“原来的外框 → 现在的外框”拉伸着画，松手后同样留着等新瓦片', async () => {
    const context = mount();
    const { controller, edits, drawn, frame, deliver, client, pointer } = context;
    try {
      frame();
      await deliver('page');
      frame();
      // 先点选第一个对象（页面坐标 100,100，80×60），再按住它右下角的控制点往右下拖 (40, 30) 个像素
      const center = client(140, 130);
      pointer('pointerdown', center);
      pointer('pointerup', center);
      const corner = client(180, 160);
      pointer('pointerdown', corner);
      pointer('pointermove', { x: corner.x + 40, y: corner.y + 30 });
      frame();
      await deliver('without');
      await deliver('only');
      frame();
      expect(controller.dragPreview).toMatchObject({ ready: true, objectTiles: 1 });

      // 外框的左上角不动，宽高各放大这么多倍
      const scale = cssPxPerPt(controller.view.zoom);
      const [kx, ky] = [(80 * scale + 40) / (80 * scale), (60 * scale + 30) / (60 * scale)];
      const home = drawn('without').find((draw) => draw.texture?.tile === '0/0')!.rect;
      const stretched = drawn('only')[0]!.rect;
      expect(stretched.width / home.width).toBeCloseTo(kx, 6);
      expect(stretched.height / home.height).toBeCloseTo(ky, 6);
      // 对象左上角在屏幕上的位置（去掉标尺占的 20 个像素）不变，瓦片上别的点离它的距离按比例放大。
      // 底图的瓦片对到了整数像素上，所以允许差半个像素再乘上放大倍数
      const corner0 = client(100, 100);
      const [objectX, objectY] = [corner0.x - 20, corner0.y - 20];
      expect(Math.abs(stretched.x - (objectX + (home.x - objectX) * kx))).toBeLessThan(1);
      expect(Math.abs(stretched.y - (objectY + (home.y - objectY) * ky))).toBeLessThan(1);

      pointer('pointerup', { x: corner.x + 40, y: corner.y + 30 });
      expect(edits).toHaveLength(1);
      expect(controller.dragPreview?.held).toBe(true);
      frame();
      const kept = drawn('only')[0]!.rect;
      expect(kept.width / home.width).toBeCloseTo(kx, 6);
    } finally {
      controller.dispose();
    }
  });

  it('松手之后预览留着，等这一页重画好的瓦片到齐才撤', async () => {
    const context = mount();
    const { controller, provider, edits, deleted, drawn, frame, deliver, pointer, repaint } =
      context;
    try {
      const from = await startDrag(context);
      await deliver('without');
      await deliver('only');
      frame();
      const home = drawn('without').find((draw) => draw.texture?.tile === '0/0')!.rect;

      pointer('pointerup', { x: from.x + 40, y: from.y + 30 });
      // 修改交给了修改入口，对象的包围盒已经先挪过去了
      expect(edits).toHaveLength(1);
      expect(context.snapshot().pages[0]!.objects[0]!.bbox.x).toBeGreaterThan(100);
      expect(controller.dragPreview).toMatchObject({ ready: true, held: true });

      // 引擎还没重画：预览照旧画着，对象在松手的位置上
      frame();
      const shown = drawn('only')[0]!.rect;
      expect([shown.x - home.x, shown.y - home.y]).toEqual([40, 30]);
      expect(controller.upToDate).toBe(false);

      // 引擎改完了，这一页要重画；新瓦片还在路上，预览继续盖着
      repaint();
      frame();
      expect(provider.pending('page').length).toBeGreaterThan(0);
      expect(drawn('only')).toHaveLength(1);
      expect(controller.dragPreview?.held).toBe(true);

      // 新瓦片到齐：预览撤掉，两层的纹理交还
      await deliver('page');
      frame();
      expect(controller.dragPreview).toBeNull();
      expect(controller.lastDragPreview).toMatchObject({ ready: true, objectTiles: 1 });
      expect(
        deleted.filter((texture) => (texture as { layer: string }).layer !== 'page'),
      ).toHaveLength(controller.lastDragPreview!.baseTiles + 1);
      frame();
      expect(drawn('without')).toEqual([]);
      expect(drawn('only')).toEqual([]);
      expect(controller.upToDate).toBe(true);
    } finally {
      controller.dispose();
    }
  });

  it('修改没有生效（被拒绝）：对象不在松手的位置上，预览马上撤', async () => {
    const context = mount({ accept: false });
    const { controller, edits, drawn, frame, deliver, pointer } = context;
    try {
      const from = await startDrag(context);
      await deliver('without');
      await deliver('only');
      frame();
      pointer('pointerup', { x: from.x + 40, y: from.y + 30 });
      expect(edits).toHaveLength(1);
      frame();
      expect(controller.dragPreview).toBeNull();
      frame();
      expect(drawn('only')).toEqual([]);
    } finally {
      controller.dispose();
    }
  });

  it('重画好的瓦片一直不来：过了时限也撤，不会一直盖着', async () => {
    const context = mount();
    const { controller, frame, deliver, pointer } = context;
    try {
      const from = await startDrag(context);
      await deliver('without');
      await deliver('only');
      frame();
      pointer('pointerup', { x: from.x + 40, y: from.y + 30 });
      frame();
      expect(controller.dragPreview?.held).toBe(true);
      frame(performance.now() + 60_000);
      expect(controller.dragPreview).toBeNull();
    } finally {
      controller.dispose();
    }
  });

  it('两层还没到齐就松手了：不留预览', async () => {
    const context = mount();
    const { controller, provider, edits, frame, deliver, pointer } = context;
    try {
      const from = await startDrag(context);
      await deliver('without');
      const waiting = provider.pending('only');
      pointer('pointerup', { x: from.x + 40, y: from.y + 30 });
      expect(edits).toHaveLength(1);
      expect(controller.dragPreview).toBeNull();
      // 在途的请求取消了
      expect(waiting.every((entry) => entry.request.signal.aborted)).toBe(true);
      frame();
      expect(controller.lastDragPreview).toMatchObject({ ready: false });
    } finally {
      controller.dispose();
    }
  });

  it('拖到一半取消：预览撤掉，在途的请求取消', async () => {
    const context = mount();
    const { controller, provider, edits, frame, pointer } = context;
    try {
      const from = await startDrag(context);
      const waiting = [...provider.pending('without'), ...provider.pending('only')];
      expect(waiting.length).toBeGreaterThan(1);
      pointer('pointercancel', { x: from.x + 40, y: from.y + 30 });
      frame();
      expect(controller.dragPreview).toBeNull();
      expect(waiting.every((entry) => entry.request.signal.aborted)).toBe(true);
      expect(edits).toEqual([]);
    } finally {
      controller.dispose();
    }
  });

  it('有瓦片渲染不出来：这一次拖动退回虚线框，不反复重试', async () => {
    const context = mount();
    const { controller, provider, drawn, frame, deliver, pointer } = context;
    vi.spyOn(console, 'error').mockImplementation(() => undefined);
    try {
      const from = await startDrag(context);
      await deliver('without');
      provider.pending('only')[0]!.fail();
      await flush();
      frame();
      expect(controller.dragPreview).toBeNull();
      const sent = provider.requests.length;
      pointer('pointermove', { x: from.x + 60, y: from.y + 30 });
      frame();
      pointer('pointermove', { x: from.x + 80, y: from.y + 30 });
      frame();
      expect(provider.requests).toHaveLength(sent);
      expect(drawn('only')).toEqual([]);
    } finally {
      controller.dispose();
    }
  });

  it('瓦片来源不会按层渲染：不要两层瓦片，拖动时只有虚线框', async () => {
    const context = mount({ layers: false });
    const { controller, provider, edits, pointer } = context;
    try {
      const from = await startDrag(context);
      expect(provider.requests.some((entry) => entry.request.layer)).toBe(false);
      expect(controller.dragPreview).toBeNull();
      pointer('pointerup', { x: from.x + 40, y: from.y + 30 });
      expect(edits).toHaveLength(1);
    } finally {
      controller.dispose();
    }
  });

  describe('自由变换（《交互设计》2.2）', () => {
    /** 页面画好、选中第一个对象（页面坐标 100,100，80×60），进入变换状态。 */
    async function enter(context: ReturnType<typeof mount>) {
      const { store, controller, frame, deliver } = context;
      frame();
      await deliver('page');
      store.getState().setSelection('doc', ['p0-1']);
      expect(controller.runCommand('object.freeTransform')).toBe(true);
      frame();
    }

    const pressEnter = (controller: CanvasController) =>
      controller.handleKeyDown(new KeyboardEvent('keydown', { key: 'Enter' }));

    /** 起两层瓦片、给结果、画一帧。 */
    async function ready(context: ReturnType<typeof mount>) {
      context.frame();
      await context.deliver('without');
      await context.deliver('only');
      context.frame();
    }

    const transformOf = (context: ReturnType<typeof mount>) => context.store.getState().transform;

    it('框里拖动只动预览，回车发一条命令；Esc 原样，什么也不发', async () => {
      const context = mount();
      const { controller, store, edits, frame, client, pointer } = context;
      try {
        await enter(context);
        expect(transformOf(context)?.ids).toEqual(['p0-1']);
        expect(store.getState().statusMessage?.text).toBe(t.transform.entered);

        // 按在框里（避开中间的参考点）拖 (40, 30) 个像素
        const from = client(120, 115);
        pointer('pointerdown', from);
        pointer('pointermove', { x: from.x + 40, y: from.y + 30 });
        pointer('pointerup', { x: from.x + 40, y: from.y + 30 });
        frame();
        expect(edits).toEqual([]);
        const scale = cssPxPerPt(controller.view.zoom);
        const matrix = transformOf(context)!.pose.matrix;
        expect(matrix[4]).toBeCloseTo(40 / scale, 6);
        expect(matrix[5]).toBeCloseTo(30 / scale, 6);

        expect(pressEnter(controller)).toBe(true);
        expect(transformOf(context)).toBeNull();
        expect(edits).toHaveLength(1);
        expect(edits[0]![0]!.ids).toEqual(['p0-1']);
        expect(edits[0]![0]!.matrix[4]).toBeCloseTo(40 / scale, 6);
        expect(store.getState().statusMessage?.text).toBe(t.transform.committed);
        // 退出以后回车不归画布
        expect(pressEnter(controller)).toBe(false);

        controller.runCommand('object.freeTransform');
        controller.runCommand('edit.nudgeRightLarge');
        controller.escape();
        expect(transformOf(context)).toBeNull();
        expect(edits).toHaveLength(1);
        expect(store.getState().statusMessage?.text).toBe(t.transform.cancelled);
      } finally {
        controller.dispose();
      }
    });

    it('方向键挪框、撤销一步一步退回，翻转和旋转也记一步，都不发命令', async () => {
      const context = mount();
      const { controller, edits } = context;
      try {
        await enter(context);
        controller.runCommand('edit.nudgeRight');
        controller.runCommand('edit.nudgeDownLarge');
        const moved = transformOf(context)!.pose.matrix;
        expect(moved.slice(4)).toEqual([NUDGE_STEP_PT, 10 * NUDGE_STEP_PT]);
        controller.runCommand('object.flipHorizontal');
        expect(transformOf(context)!.pose.matrix[0]).toBeCloseTo(-1, 9);
        controller.runCommand('edit.undo');
        expect(transformOf(context)!.pose.matrix).toEqual(moved);
        controller.runCommand('edit.undo');
        controller.runCommand('edit.undo');
        expect(transformOf(context)!.pose.matrix).toEqual([1, 0, 0, 1, 0, 0]);
        // 改对象的别的命令这时不做
        controller.runCommand('edit.delete');
        controller.runCommand('object.duplicate');
        expect(edits).toEqual([]);
        expect(transformOf(context)).not.toBeNull();
        // 原样确定：不发命令
        pressEnter(controller);
        expect(edits).toEqual([]);
      } finally {
        controller.dispose();
      }
    });

    it('换工具、改选区、双击框里都按“确定”算', async () => {
      const context = mount();
      const { controller, store, edits, client, pointer } = context;
      try {
        await enter(context);
        controller.runCommand('edit.nudgeRight');
        store.getState().setTool('hand');
        expect(transformOf(context)).toBeNull();
        expect(edits).toHaveLength(1);

        store.getState().setTool('select');
        controller.runCommand('object.freeTransform');
        controller.runCommand('edit.nudgeRight');
        store.getState().setSelection('doc', ['p0-2']);
        expect(edits).toHaveLength(2);
        expect(edits[1]![0]!.ids).toEqual(['p0-1']);

        store.getState().setSelection('doc', ['p0-1']);
        controller.runCommand('object.freeTransform');
        controller.runCommand('edit.nudgeDown');
        // 框中间是参考点，双击那里也算双击框里
        pointer('dblclick', client(100 + NUDGE_STEP_PT * 2 + 40, 100 + NUDGE_STEP_PT + 30));
        expect(edits).toHaveLength(3);
        expect(transformOf(context)).toBeNull();
      } finally {
        controller.dispose();
      }
    });

    it('变换中对象被别的操作改了：这次变换作废，不发命令', async () => {
      const context = mount();
      const { controller, store, edits, snapshot } = context;
      try {
        await enter(context);
        controller.runCommand('edit.nudgeRight');
        const current = snapshot();
        store.getState().updateSnapshot('doc', {
          ...current,
          pages: current.pages.map((page) => ({
            ...page,
            objects: page.objects.map((object) =>
              object.id === 'p0-1'
                ? { ...object, bbox: { ...object.bbox, x: object.bbox.x + 5 } }
                : object,
            ),
          })),
        });
        expect(transformOf(context)).toBeNull();
        expect(edits).toEqual([]);
        expect(store.getState().statusMessage?.text).toBe(t.transform.discarded);
      } finally {
        controller.dispose();
      }
    });

    it('锁定的、什么也没选时进不去，状态栏说原因', () => {
      const context = mount();
      const { controller, store, frame } = context;
      try {
        frame();
        controller.runCommand('object.freeTransform');
        expect(transformOf(context)).toBeNull();
        expect(store.getState().statusMessage?.text).toBe(t.transform.nothingSelected);
        store.getState().setLocked('doc', ['p0-1'], true);
        store.getState().setSelection('doc', ['p0-1']);
        controller.runCommand('object.freeTransform');
        expect(transformOf(context)).toBeNull();
        expect(store.getState().statusMessage?.text).toBe(t.transform.locked);
      } finally {
        controller.dispose();
      }
    });

    it('顺时针 90°：对象层按平行四边形画，确定后留着，等重画好的瓦片到齐才撤', async () => {
      const context = mount();
      const { controller, edits, drawn, deliver, frame, repaint } = context;
      try {
        await enter(context);
        controller.runCommand('object.rotateRight');
        await ready(context);
        // 原来的横边现在朝下，竖边朝左
        const [across, down] = drawn('only')[0]!.axes!;
        expect(across.x).toBeCloseTo(0, 6);
        expect(across.y).toBeGreaterThan(0);
        expect(down.x).toBeLessThan(0);
        expect(down.y).toBeCloseTo(0, 6);
        expect(edits).toEqual([]);

        pressEnter(controller);
        expect(edits).toHaveLength(1);
        const m = edits[0]![0]!.matrix;
        expect([m[0], m[1], m[2], m[3]].map((v) => Math.round(v))).toEqual([0, 1, -1, 0]);
        expect(controller.dragPreview?.held).toBe(true);
        frame();
        expect(drawn('only')[0]!.axes).toBeDefined();
        repaint();
        frame();
        expect(controller.dragPreview?.held).toBe(true);
        await deliver('page');
        frame();
        expect(controller.dragPreview).toBeNull();
      } finally {
        controller.dispose();
      }
    });

    it('转了斜角的修改被拒绝：对象还在原处，预览马上撤', async () => {
      const context = mount({ accept: false });
      const { controller, edits, frame, client, pointer } = context;
      try {
        await enter(context);
        // 框外面拖：旋转
        const from = client(220, 130);
        pointer('pointerdown', from);
        pointer('pointermove', { x: from.x - 10, y: from.y + 40 });
        pointer('pointerup', { x: from.x - 10, y: from.y + 40 });
        await ready(context);
        expect(controller.dragPreview?.ready).toBe(true);
        pressEnter(controller);
        expect(edits).toHaveLength(1);
        const [a, b] = edits[0]![0]!.matrix;
        expect(Math.abs(a)).toBeLessThan(1);
        expect(b).toBeGreaterThan(0);
        frame();
        expect(controller.dragPreview).toBeNull();
      } finally {
        controller.dispose();
      }
    });

    it('转、翻的预览：几个对象挨个画虚线框，超过 500 个只画整个选区的框', () => {
      let polygons = 0;
      const recorder = new Proxy({} as Record<string | symbol, unknown>, {
        get: (target, name) => {
          if (name in target) return target[name];
          if (name === 'measureText') return () => ({ width: 8 });
          return () => {
            if (name === 'closePath') polygons++;
          };
        },
        set: (target, name, value) => {
          target[name] = value;
          return true;
        },
      });
      vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockReturnValue(recorder as never);
      const context = mount();
      const { controller, store, frame, snapshot } = context;
      const many = Array.from({ length: 501 }, (_, i): PageObject => ({
        id: `p0-${i + 10}`,
        type: 'path',
        name: `${i}`,
        bbox: { x: 50 + (i % 25) * 20, y: 50 + Math.floor(i / 25) * 20, width: 10, height: 10 },
      }));
      try {
        frame();
        store.getState().updateSnapshot('doc', {
          ...snapshot(),
          pages: [{ ...snapshot().pages[0]!, objects: many }],
        });
        const drawnAfterTurn = (count: number) => {
          store.getState().setSelection(
            'doc',
            many.slice(0, count).map((o) => o.id),
          );
          controller.runCommand('object.freeTransform');
          controller.runCommand('object.rotateRight');
          polygons = 0;
          frame();
          const total = polygons;
          controller.cancelTransform();
          frame();
          return total;
        };
        // 框是一个多边形
        expect(drawnAfterTurn(3)).toBe(4);
        expect(drawnAfterTurn(501)).toBe(1);
      } finally {
        controller.dispose();
      }
    });

    it('选择工具在框外拖着转：对象层跟着转，松手后同样留着', async () => {
      const context = mount();
      const { controller, store, edits, drawn, deliver, frame, client, pointer } = context;
      try {
        frame();
        await deliver('page');
        store.getState().setSelection('doc', ['p0-1']);
        frame();
        // 左边线外 12 个像素
        const edge = client(100, 130);
        const from = { x: edge.x - 12, y: edge.y };
        pointer('pointerdown', from);
        pointer('pointermove', { x: from.x, y: from.y - 40 });
        await ready(context);
        expect(drawn('only')[0]!.axes).toBeDefined();
        pointer('pointerup', { x: from.x, y: from.y - 40 });
        expect(edits).toHaveLength(1);
        expect(controller.dragPreview?.held).toBe(true);
      } finally {
        controller.dispose();
      }
    });
  });
});

describe('画布上的右键菜单', () => {
  const object = (id: string, x: number): PageObject => ({
    id,
    type: 'path',
    name: id,
    bbox: { x, y: 100, width: 100, height: 100 },
  });

  function mount(objects: readonly PageObject[] = [object('a', 50), object('b', 200)]) {
    vi.stubGlobal('requestAnimationFrame', () => 1);
    vi.stubGlobal('cancelAnimationFrame', () => undefined);
    vi.spyOn(GlTileRenderer, 'create').mockReturnValue(stubRenderer());
    const store = createEditorStore();
    store.getState().openDocument({
      id: 'doc',
      name: '测试.pdf',
      dirty: false,
      version: 0,
      pages: [{ index: 0, width: 600, height: 800, objects }],
    });
    const container = document.createElement('div');
    container.getBoundingClientRect = () => new DOMRect(0, 0, 800, 600);
    document.body.append(container);
    const controller = new CanvasController({ store, documentId: 'doc', container });
    const overlay = container.querySelector('.mg-canvas-overlay')!;
    /** 页面坐标里的一点在窗口里的位置（标尺占了左、上各一条） */
    const client = (x: number, y: number) => {
      const view = controller.view;
      const pageRect = controller.pageLayout.pageRect(0);
      const scale = cssPxPerPt(view.zoom);
      return {
        clientX: (pageRect.x + x - view.x) * scale + 20,
        clientY: (pageRect.y + y - view.y) * scale + 20,
      };
    };
    /** 在窗口里的这一点右键；返回事件，菜单开在哪里看 store */
    const rightClickAt = (at: { clientX: number; clientY: number }) => {
      const event = new MouseEvent('contextmenu', { ...at, bubbles: true, cancelable: true });
      overlay.dispatchEvent(event);
      return event;
    };
    const rightClick = (x: number, y: number) => rightClickAt(client(x, y));
    const menu = () => store.getState().canvasMenu;
    const selection = () => store.getState().documents.doc!.selection;
    return { store, controller, client, overlay, rightClick, rightClickAt, menu, selection };
  }

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it('点在没选中的对象上：改选它，菜单开在点的地方；浏览器自己的菜单拦下', () => {
    const { controller, client, rightClick, menu, selection } = mount();
    try {
      const at = client(250, 150);
      expect(rightClick(250, 150).defaultPrevented).toBe(true);
      expect(selection()).toEqual(['b']);
      expect(menu()).toMatchObject({
        documentId: 'doc',
        x: at.clientX,
        y: at.clientY,
        objects: ['b'],
        blank: false,
        at: { page: 0 },
      });
      expect(menu()!.at!.point.x).toBeCloseTo(250);
      expect(menu()!.at!.point.y).toBeCloseTo(150);
    } finally {
      controller.dispose();
    }
  });

  it('叠着的对象从上到下列出；光标下已经有选中的（压在下面的）就不动选区', () => {
    const under = object('under', 180);
    const { store, controller, rightClick, menu, selection } = mount([under, object('b', 200)]);
    try {
      rightClick(250, 150);
      expect(menu()!.objects).toEqual(['b', 'under']);
      expect(selection()).toEqual(['b']);
      store.getState().setSelection('doc', ['under']);
      rightClick(250, 150);
      expect(selection()).toEqual(['under']);
      expect(menu()!.blank).toBe(false);
    } finally {
      controller.dispose();
    }
  });

  it('锁定的对象也列出来，但不会选它：只有它时是空白处的菜单', () => {
    const { controller, rightClick, menu, selection } = mount([
      { ...object('a', 50), locked: true },
    ]);
    try {
      rightClick(100, 150);
      expect(menu()).toMatchObject({ objects: ['a'], blank: true });
      expect(selection()).toEqual([]);
    } finally {
      controller.dispose();
    }
  });

  it('菜单开着时滚轮一动就收起来', () => {
    const { controller, client, overlay, rightClick, menu } = mount();
    try {
      rightClick(250, 150);
      expect(menu()).not.toBeNull();
      overlay.dispatchEvent(
        new WheelEvent('wheel', { ...client(250, 150), deltaY: 100, cancelable: true }),
      );
      expect(menu()).toBeNull();
    } finally {
      controller.dispose();
    }
  });

  it('点在选中的几个对象中的一个上：选区不变', () => {
    const { store, controller, rightClick, menu, selection } = mount();
    try {
      store.getState().setSelection('doc', ['a', 'b']);
      rightClick(100, 150);
      expect(selection()).toEqual(['a', 'b']);
      expect(menu()).not.toBeNull();
    } finally {
      controller.dispose();
    }
  });

  it('点在空白处、页面外弹空白处的菜单（页面外没有落点），标尺上什么也不弹；选区不变', () => {
    const { store, controller, rightClick, rightClickAt, menu, selection } = mount();
    try {
      store.getState().setSelection('doc', ['a']);
      // 浏览器自己的菜单照样拦下
      expect(rightClick(500, 700).defaultPrevented).toBe(true);
      expect(menu()).toMatchObject({ objects: [], blank: true, at: { page: 0 } });
      rightClick(-40, 150);
      expect(menu()).toMatchObject({ objects: [], blank: true });
      expect(menu()!.at).toBeUndefined();
      store.getState().setCanvasMenu(null);
      rightClickAt({ clientX: 5, clientY: 200 });
      expect(menu()).toBeNull();
      expect(selection()).toEqual(['a']);
    } finally {
      controller.dispose();
    }
  });

  it('藏起来的对象不列：在它原来的地方右键是空白处的菜单', () => {
    const { store, controller, rightClick, menu } = mount();
    try {
      store.getState().setHidden('doc', ['b'], true);
      rightClick(250, 150);
      expect(menu()).toMatchObject({ objects: [], blank: true });
    } finally {
      controller.dispose();
    }
  });

  it('别的工具、正在放组件、正在编号填写顺序时不弹', () => {
    const { store, controller, rightClick, menu, selection } = mount();
    try {
      store.getState().setTool('hand');
      rightClick(250, 150);
      store.getState().setTool('text');
      rightClick(250, 150);
      store.getState().setTool('select');
      store.getState().setPlacing('code128');
      rightClick(250, 150);
      store.getState().setPlacing(null);
      store.getState().setTabOrderMode('doc', true);
      rightClick(250, 150);
      expect(menu()).toBeNull();
      expect(selection()).toEqual([]);
      store.getState().setTabOrderMode('doc', false);
      rightClick(250, 150);
      expect(menu()).not.toBeNull();
    } finally {
      controller.dispose();
    }
  });
});

describe('置入组件（P0 原型）', () => {
  /** 一页 600×800 pt；`editor` 有的话修改交给它，没有就是模拟文档。 */
  function mount(editor?: DocumentEditor) {
    vi.stubGlobal('requestAnimationFrame', () => 1);
    vi.stubGlobal('cancelAnimationFrame', () => undefined);
    Object.assign(HTMLElement.prototype, {
      setPointerCapture: () => undefined,
      releasePointerCapture: () => undefined,
      hasPointerCapture: () => false,
    });
    vi.spyOn(GlTileRenderer, 'create').mockReturnValue(stubRenderer());
    const store = createEditorStore();
    store.getState().openDocument({
      id: 'doc',
      name: '测试.pdf',
      dirty: false,
      version: 0,
      pages: [{ index: 0, width: 600, height: 800, objects: [] }],
    });
    const container = document.createElement('div');
    container.getBoundingClientRect = () => new DOMRect(0, 0, 800, 600);
    document.body.append(container);
    const controller = new CanvasController({
      store,
      documentId: 'doc',
      container,
      ...(editor ? { editor } : {}),
    });
    const overlay = container.querySelector('.mg-canvas-overlay')!;
    /** 页面坐标里的一点在窗口里的位置（标尺占了左、上各一条） */
    const client = (x: number, y: number) => {
      const view = controller.view;
      const pageRect = controller.pageLayout.pageRect(0);
      const scale = cssPxPerPt(view.zoom);
      return {
        clientX: (pageRect.x + x - view.x) * scale + 20,
        clientY: (pageRect.y + y - view.y) * scale + 20,
      };
    };
    const press = (x: number, y: number, button = 0) =>
      overlay.dispatchEvent(
        new MouseEvent('pointerdown', { ...client(x, y), button, bubbles: true }),
      );
    /** jsdom 没有 DataTransfer：拖放事件上挂一个只有这几样的替身 */
    const drag = (type: 'dragover' | 'drop', x: number, y: number, kind: string, mime: string) => {
      const event = new MouseEvent(type, { ...client(x, y), bubbles: true, cancelable: true });
      Object.defineProperty(event, 'dataTransfer', {
        value: { types: [mime], getData: (t: string) => (t === mime ? kind : ''), dropEffect: '' },
      });
      overlay.dispatchEvent(event);
      return event;
    };
    return { store, controller, press, drag };
  }

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  const near = (expected: { x: number; y: number }) => ({
    x: expect.closeTo(expected.x, 6) as number,
    y: expect.closeTo(expected.y, 6) as number,
  });

  it('在组件面板里点过组件：点页面就放在那里，放完退出放置状态；点在页面外面不算', () => {
    const calls: unknown[][] = [];
    const editor: DocumentEditor = {
      transformObjects: () => undefined,
      deleteObjects: () => undefined,
      placeComponent: (page, kind, at) => calls.push([page, kind, at]),
      updateComponent: () => undefined,
      readText: () => Promise.resolve(null),
      setText: () => undefined,
      readStyle: () => Promise.resolve({ fill: null, stroke: null }),
      setFill: () => undefined,
      reorder: () => undefined,
      undo: () => undefined,
      redo: () => undefined,
      jumpHistory: () => undefined,
    };
    const { store, controller, press } = mount(editor);
    try {
      // 没在放置：点页面是选择工具的事
      press(30, 40);
      expect(calls).toEqual([]);

      store.getState().setPlacing('code128');
      press(-40, 40);
      expect(calls).toEqual([]);
      expect(store.getState().placing).toBe('code128');
      // 右键不放
      press(30, 40, 2);
      expect(calls).toEqual([]);

      press(30, 40);
      expect(calls).toEqual([[0, 'code128', near({ x: 30, y: 40 })]]);
      expect(store.getState().placing).toBeNull();
    } finally {
      controller.dispose();
    }
  });

  it('点画布时属性面板的输入框交出焦点：之后的方向键、Delete 交给画布', () => {
    const { controller, press } = mount();
    const input = document.createElement('input');
    document.body.append(input);
    try {
      input.focus();
      expect(document.activeElement).toBe(input);
      press(30, 40);
      expect(document.activeElement).not.toBe(input);
    } finally {
      controller.dispose();
    }
  });

  it('从组件面板拖到页面上：只接组件，放在松手的地方', () => {
    const calls: unknown[][] = [];
    const editor: DocumentEditor = {
      transformObjects: () => undefined,
      deleteObjects: () => undefined,
      placeComponent: (page, kind, at) => calls.push([page, kind, at]),
      updateComponent: () => undefined,
      readText: () => Promise.resolve(null),
      setText: () => undefined,
      readStyle: () => Promise.resolve({ fill: null, stroke: null }),
      setFill: () => undefined,
      reorder: () => undefined,
      undo: () => undefined,
      redo: () => undefined,
      jumpHistory: () => undefined,
    };
    const { controller, drag } = mount(editor);
    try {
      expect(drag('dragover', 50, 60, 'x', 'text/plain').defaultPrevented).toBe(false);
      expect(drag('dragover', 50, 60, 'text', COMPONENT_DRAG_TYPE).defaultPrevented).toBe(true);
      drag('drop', 50, 60, 'seal', COMPONENT_DRAG_TYPE);
      expect(calls).toEqual([]);
      drag('drop', 50, 60, 'text', COMPONENT_DRAG_TYPE);
      expect(calls).toEqual([[0, 'text', near({ x: 50, y: 60 })]]);
    } finally {
      controller.dispose();
    }
  });

  it('模拟文档：组件加进快照并选中，带着参数，标成新加的', () => {
    const { store, controller, press } = mount();
    try {
      store.getState().setPlacing('code128');
      press(30, 40);
      const doc = store.getState().documents.doc!;
      const placed = doc.snapshot.pages[0]!.objects[0]!;
      expect(placed).toMatchObject({
        type: 'component',
        added: true,
        component: { kind: 'code128', values: COMPONENT_DEFAULTS.code128 },
        bbox: { x: expect.closeTo(30, 6) as number, y: expect.closeTo(40, 6) as number },
      });
      expect(doc.selection).toEqual([placed.id]);

      store.getState().updateComponent('doc', placed.id, { content: 'BL-42', size: 20 });
      const updated = store.getState().documents.doc!.snapshot.pages[0]!.objects[0]!;
      expect(updated.component?.values).toEqual({ content: 'BL-42', size: 20 });
      expect(updated.bbox.height).toBe(20);
      expect(updated.bbox.x).toBe(placed.bbox.x);
    } finally {
      controller.dispose();
    }
  });

  it('引擎说放成了才记进组件面板的“最近使用”：点着放、拖进去、图片印章签名都算', () => {
    const placed: (() => void)[] = [];
    const editor = {
      transformObjects: () => undefined,
      readText: () => Promise.resolve(null),
      placeComponent: (...args: Parameters<DocumentEditor['placeComponent']>) => {
        if (args[5]) placed.push(args[5]);
      },
      placeImage: (...args: Parameters<NonNullable<DocumentEditor['placeImage']>>) => {
        if (args[4]) placed.push(args[4]);
      },
    } as unknown as DocumentEditor;
    const { store, controller, press, drag } = mount(editor);
    const recent = () => store.getState().recentComponents;
    try {
      store.getState().setPlacing('code128');
      press(30, 40);
      drag('drop', 50, 60, 'qr', COMPONENT_DRAG_TYPE);
      store
        .getState()
        .setPlacing({ documentId: 'doc', file: new File(['png'], '章.png'), kind: 'seal' });
      press(80, 90);
      expect(placed).toHaveLength(3);
      // 引擎还没回话：什么也没记
      expect(recent()).toEqual([]);
      placed[0]!();
      expect(recent()).toEqual(['code128']);
      // 第二个没放成（引擎拒绝了）：不记
      placed[2]!();
      expect(recent()).toEqual(['seal', 'code128']);
    } finally {
      controller.dispose();
    }
  });

  it('模拟文档：放下就记；点在页面外面没放成的不记', () => {
    const { store, controller, press } = mount();
    try {
      store.getState().setPlacing('textstamp');
      press(-40, 40);
      expect(store.getState().recentComponents).toEqual([]);
      press(30, 40);
      expect(store.getState().recentComponents).toEqual(['textstamp']);
    } finally {
      controller.dispose();
    }
  });
});

describe('切换标签页', () => {
  it('第一次适合页面；藏起来再切回来，缩放和位置不变，窗口变小了也只收回边界里', () => {
    const observers: (() => void)[] = [];
    vi.stubGlobal(
      'ResizeObserver',
      class {
        constructor(callback: () => void) {
          observers.push(callback);
        }
        observe(): void {}
        disconnect(): void {}
      },
    );
    let size = { width: 0, height: 0 };
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(
      () => ({ x: 0, y: 0, ...size }) as DOMRect,
    );
    const { store, controller } = mount({ pages: 3 });
    const resize = (width: number, height: number) => {
      size = { width, height };
      observers.forEach((notify) => notify());
    };
    try {
      resize(900, 800);
      const fitted = controller.view;
      expect(fitted.zoom).not.toBe(1);

      controller.setView({ zoom: 2, x: 60, y: 300 });
      const view = controller.view;
      expect(view).toEqual({ zoom: 2, x: 60, y: 300 });

      resize(0, 0);
      expect(controller.view).toEqual(view);
      store.setState({ showRulers: !store.getState().showRulers });
      expect(controller.view).toEqual(view);
      resize(900, 800);
      expect(controller.view).toEqual(view);

      resize(0, 0);
      resize(600, 500);
      expect(controller.view.zoom).toBe(2);
    } finally {
      controller.dispose();
      vi.unstubAllGlobals();
    }
  });
});

describe('画布告诉面板的事', () => {
  afterEach(() => {
    vi.useRealTimers();
    vi.unstubAllGlobals();
  });

  it('画布（不含标尺）的大小记在文档状态里，变了跟着改；藏起来时留着上一次的', () => {
    const observers: (() => void)[] = [];
    vi.stubGlobal(
      'ResizeObserver',
      class {
        constructor(callback: () => void) {
          observers.push(callback);
        }
        observe(): void {}
        disconnect(): void {}
      },
    );
    let size = { width: 900, height: 800 };
    vi.spyOn(HTMLElement.prototype, 'getBoundingClientRect').mockImplementation(
      () => ({ x: 0, y: 0, ...size }) as DOMRect,
    );
    const { store, controller } = mount();
    const resized = () => observers.forEach((notify) => notify());
    const published = () => store.getState().documents.doc!.viewportSize;
    try {
      expect(published()).toEqual(controller.viewport);
      size = { width: 600, height: 500 };
      resized();
      expect(published()).toEqual(controller.viewport);
      const withRulers = published()!;
      store.setState({ showRulers: !store.getState().showRulers });
      expect(published()).toEqual(controller.viewport);
      expect(published()).not.toEqual(withRulers);
      const shown = published();
      size = { width: 0, height: 0 };
      resized();
      expect(published()).toEqual(shown);
    } finally {
      controller.dispose();
    }
  });

  it('指针挪得太密、这一帧没写上的位置，停下来以后补写一次', () => {
    vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] });
    const frames: FrameRequestCallback[] = [];
    vi.stubGlobal('requestAnimationFrame', (callback: FrameRequestCallback) =>
      frames.push(callback),
    );
    vi.stubGlobal('cancelAnimationFrame', () => undefined);
    const { store, container, controller } = mount();
    const overlay = container.querySelector('.mg-canvas-overlay')!;
    /** 指针挪到 `clientX`，然后在时间 `at` 画一帧 */
    const move = (clientX: number, at: number) => {
      overlay.dispatchEvent(new MouseEvent('pointermove', { clientX, clientY: 100 }));
      for (const callback of frames.splice(0)) callback(at);
    };
    const x = () => store.getState().pointer!.x;
    try {
      move(100, 1000);
      const first = x();
      move(140, 1010);
      expect(x()).toBe(first);
      vi.advanceTimersByTime(33);
      // 100% 时 40 个 CSS 像素是 30 pt
      expect(x()).toBeCloseTo(first + 30, 6);
    } finally {
      controller.dispose();
    }
  });
});
