// @vitest-environment jsdom
// 连添加内容都不行的页（`readOnly`）在各个面板、对话框里：加东西的入口不开始、说原因，说法换成引擎的原因。
import { act } from 'react';
import type { ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import type { Root } from 'react-dom/client';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { COMPONENT_DEFAULTS, mockComponentObject } from '../../document/components';
import type { DocumentEditor } from '../../document/documentEditor';
import type { PageObject, PageSnapshot } from '../../document/types';
import { format, t } from '../../i18n';
import { editorStore } from '../../store/editorStore';
import { EditorHostContext } from '../editorHost';
import type { EditorHost, StampLibrary } from '../editorHost';
import { SeamSealDialog } from '../SeamSealDialog';
import { ShellContext } from '../shellContext';
import type { ShellCommands } from '../shellContext';
import { CharacterPanel } from './CharacterPanel';
import { ComponentsPanel } from './ComponentsPanel';
import { FillPanel } from './FillPanel';
import { LayersPanel } from './LayersPanel';
import { PagesPanel } from './PagesPanel';
import { ParagraphPanel } from './ParagraphPanel';
import { PropertiesPanel } from './PropertiesPanel';
import { RecognitionPanel } from './RecognitionPanel';
import { StampLibraryDialog } from './StampLibraryDialog';

declare global {
  // React 要求测试环境显式声明支持 act()
  var IS_REACT_ACT_ENVIRONMENT: boolean | undefined;
}

beforeAll(() => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
    this.open = true;
  };
  HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
    this.open = false;
  };
});

const DOC = 'ro-doc';
const REASON = '这一页的内容组借用页面的资源，改了会变样，暂时改不了';
const BLOCKED = format(t.overlayOnly.onPages, { pages: '1', reason: REASON });

let root: Root | null = null;
let container: HTMLDivElement | null = null;

afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  root = null;
  container = null;
  document.body.replaceChildren();
  vi.restoreAllMocks();
  act(() => {
    const state = editorStore.getState();
    if (state.documents[DOC]) state.closeDocument(DOC);
    state.setPlacing(null);
    state.setStatusMessage(null);
    state.setTool('select');
    state.clearFillRequest();
  });
});

const backdrop: PageObject = {
  id: 'bg',
  type: 'image',
  name: '套打底图',
  bbox: { x: 0, y: 0, width: 600, height: 800 },
  backdrop: true,
  locked: true,
};
/** 以前加的一个文本组件，也是套打字段。 */
const field: PageObject = mockComponentObject(
  'p0-1',
  'text',
  { ...COMPONENT_DEFAULTS.text, content: '收货人', extra: { boxWidth: 150, boxHeight: 40 } },
  { x: 50, y: 50 },
);

/** 打开文档：第 1 页连添加都不行；`all` 时别的页也是。 */
function open(options: { all?: boolean; objects?: readonly PageObject[] } = {}) {
  const readOnly = { overlayOnly: { reason: REASON, readOnly: true as const } };
  const page = (index: number, patch: Partial<PageSnapshot>): PageSnapshot => ({
    index,
    width: 600,
    height: 800,
    objects: [],
    ...patch,
  });
  act(() =>
    editorStore.getState().openDocument({
      id: DOC,
      name: '测试.pdf',
      dirty: false,
      version: 0,
      pages: [
        page(0, { ...readOnly, objects: options.objects ?? [backdrop, field] }),
        page(1, options.all ? readOnly : {}),
        page(2, options.all ? readOnly : {}),
      ],
    }),
  );
}

function host(patch: Partial<EditorHost> = {}, editor: Partial<DocumentEditor> = {}): EditorHost {
  return {
    openDocument: () => Promise.resolve(),
    tileProvider: () => undefined,
    documentEditor: () => editor as DocumentEditor,
    onNotice: () => () => undefined,
    ...patch,
  };
}

async function render(node: ReactNode, value: EditorHost | null = null) {
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  const commands = { run: () => undefined } as unknown as ShellCommands;
  await act(async () =>
    root!.render(
      <EditorHostContext.Provider value={value}>
        <ShellContext.Provider value={commands}>{node}</ShellContext.Provider>
      </EditorHostContext.Provider>,
    ),
  );
  return container;
}

async function settle() {
  await act(async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

const status = () => editorStore.getState().statusMessage;
const select = (...ids: string[]) => act(() => editorStore.getState().setSelection(DOC, ids));
const lockedLines = (view: HTMLElement) =>
  [...view.querySelectorAll('.mg-props-readonly')].map((line) => line.textContent?.trim());

/** 组件面板里名字是 `name` 的第一个按钮。 */
const component = (view: HTMLElement, name: string) =>
  [...view.querySelectorAll<HTMLButtonElement>('.mg-comp-item')].find(
    (button) => button.querySelector('.mg-comp-name')?.textContent === name,
  )!;

const editorWithAdds = {
  insertShape: () => undefined,
  placeImage: () => undefined,
  placeSeamSeal: () => undefined,
};

describe('组件面板、印章库、骑缝章', () => {
  it('哪一页都加不了时，点组件、形状、图片、骑缝章都不开始，说原因', async () => {
    open({ all: true });
    const chooser = vi.spyOn(HTMLInputElement.prototype, 'click');
    const view = await render(<ComponentsPanel />, host({}, editorWithAdds));
    const { items } = t.components;
    for (const name of [items.code128, items.rect, items.image, items.seamseal]) {
      act(() => editorStore.getState().setStatusMessage(null));
      await act(async () => component(view, name).click());
      expect(status()).toMatchObject({ text: BLOCKED, tone: 'warning' });
    }
    expect(editorStore.getState().placing).toBeNull();
    expect(editorStore.getState().activeTool).toBe('select');
    expect(chooser).not.toHaveBeenCalled();
    expect(document.querySelector('dialog')).toBeNull();
  });

  it('有一页能加时照常进放置状态（放到哪一页在画布上判）', async () => {
    open();
    const view = await render(<ComponentsPanel />, host({}, editorWithAdds));
    await act(async () => component(view, t.components.items.code128).click());
    expect(editorStore.getState().placing).toBe('code128');
    expect(status()).toBeNull();
  });

  it('印章库：哪一页都盖不上时置入不读图、说原因', async () => {
    open({ all: true });
    const read = vi.fn<StampLibrary['read']>();
    const library: StampLibrary = {
      list: () =>
        Promise.resolve([
          { id: 's1', name: '公章', kind: 'seal', thumbnail: 'AAAA', protected: false },
        ]),
      read,
      import: () => Promise.reject(new Error('不该导入')),
      setPassword: () => Promise.reject(new Error('不该设密码')),
      remove: () => Promise.reject(new Error('不该删')),
    };
    const view = await render(
      <StampLibraryDialog library={library} onClose={() => undefined} />,
      host({ stampLibrary: library }, editorWithAdds),
    );
    await settle();
    const item = view.querySelector<HTMLButtonElement>('.mg-stamp-library-item')!;
    await act(async () => {
      item.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
    });
    expect(read).not.toHaveBeenCalled();
    expect(status()).toMatchObject({ text: BLOCKED, tone: 'warning' });
    expect(view.querySelector('[role="alert"]')?.textContent).toBe(BLOCKED);
    expect(editorStore.getState().placing).toBeNull();
  });

  it('骑缝章：要盖的页里有连添加都不行的，说是哪一页，一页也不盖', async () => {
    open();
    const placeSeamSeal = vi.fn();
    const png = [137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82];
    const size = [0, 0, 0, 200, 0, 0, 0, 100];
    const data = btoa(String.fromCharCode(...png, ...size));
    const library: StampLibrary = {
      list: () =>
        Promise.resolve([
          { id: 's1', name: '公章', kind: 'seal', thumbnail: 'AAAA', protected: false },
        ]),
      read: () => Promise.resolve({ name: '公章.png', mime: 'image/png', data }),
      import: () => Promise.reject(new Error('不该导入')),
      setPassword: () => Promise.reject(new Error('不该设密码')),
      remove: () => Promise.reject(new Error('不该删')),
    };
    const view = await render(
      <SeamSealDialog documentId={DOC} onClose={() => undefined} />,
      host({ stampLibrary: library }, { placeSeamSeal }),
    );
    await settle();
    await act(async () => view.querySelector<HTMLButtonElement>('.mg-seam-stamp')!.click());
    await settle();
    const confirm = view.querySelector<HTMLButtonElement>(
      '.mg-template-actions button[type="submit"]',
    )!;
    expect(confirm.disabled).toBe(false);
    await act(async () => confirm.click());
    expect(placeSeamSeal).not.toHaveBeenCalled();
    expect(status()).toMatchObject({ text: BLOCKED, tone: 'warning' });
    expect(view.querySelector('.mg-template-error')?.textContent).toBe(BLOCKED);
  });
});

describe('识别面板、页面面板、图层面板', () => {
  it('识别面板：写进文件的按钮灰着，下面写原因', async () => {
    open();
    act(() =>
      editorStore.getState().setOcrPage(DOC, 0, {
        status: 'done',
        language: 'mixed',
        lines: [
          {
            text: 'B/L NO.',
            quad: [
              { x: 10, y: 10 },
              { x: 90, y: 10 },
              { x: 90, y: 24 },
              { x: 10, y: 24 },
            ],
            confidence: 0.9,
            lowConfidence: false,
            chars: [],
            lowChars: [],
          },
        ],
        blocks: [{ kind: 'paragraph', lines: [0], text: 'B/L NO.' }],
        stamps: [],
        elapsedMs: 10,
        stale: false,
      }),
    );
    const applyOcrLayer = vi.fn(() => Promise.resolve());
    const view = await render(<RecognitionPanel />, host({ applyOcrLayer }));
    const write = view.querySelector<HTMLButtonElement>('.mg-ocr-layer button')!;
    expect(write.disabled).toBe(true);
    expect(write.title).toBe(BLOCKED);
    expect(view.querySelector('.mg-ocr-layer .mg-ocr-hint')?.textContent).toBe(BLOCKED);
    act(() => write.click());
    expect(applyOcrLayer).not.toHaveBeenCalled();
  });

  it('页面面板：角标写“只能查看”，悬停写原因', async () => {
    open();
    const view = await render(<PagesPanel />);
    const flags = [...view.querySelectorAll<HTMLElement>('.mg-page-flag[role="img"]')];
    expect(flags.map((flag) => flag.getAttribute('aria-label'))).toEqual([
      t.overlayOnly.readOnlyBadge,
    ]);
    expect(flags[0]!.title).toBe(`${t.overlayOnly.readOnlyBadge}\n${REASON}`);
  });

  it('图层面板：右键里的粘贴、删除灰着（以前加的对象也删不了）', async () => {
    open();
    const view = await render(
      <LayersPanel />,
      host({}, { pasteObjects: () => undefined, copyObjects: () => undefined }),
    );
    const row = [...view.querySelectorAll<HTMLLIElement>('.mg-layers li')].find((li) =>
      li.textContent?.includes('收货人'),
    )!;
    act(() => {
      row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    });
    const item = (label: string) =>
      [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
        (button) => button.textContent === label,
      )!;
    expect(item(t.menuItems.paste).disabled).toBe(true);
    expect(item(t.menuItems.paste).title).toBe(BLOCKED);
    expect(item(t.menuItems.delete).disabled).toBe(true);
    // 复制照常
    expect(item(t.menuItems.copy).disabled).toBe(false);
  });
});

describe('属性、字符、段落、填写面板', () => {
  it('以前加的组件也只能查看，说引擎的原因，不说“属性只能查看”“可以添加内容”', async () => {
    open();
    select('p0-1');
    for (const panel of [<PropertiesPanel />, <CharacterPanel />, <ParagraphPanel />]) {
      const view = await render(panel, host({}, { updateComponent: () => undefined }));
      await settle();
      expect(lockedLines(view)).toEqual([REASON]);
      expect(view.textContent).not.toContain(t.overlayOnly.properties);
      act(() => root!.unmount());
      view.remove();
      root = null;
    }
  });

  it('填写面板：这一页的字段改不了，写引擎的原因', async () => {
    open();
    const view = await render(<FillPanel />, host({}, { updateComponent: () => undefined }));
    await settle();
    expect(lockedLines(view)).toEqual([REASON]);
    const fieldInput = view.querySelector<HTMLTextAreaElement | HTMLInputElement>(
      '.mg-fill-item textarea, .mg-fill-item input',
    )!;
    expect(fieldInput.readOnly).toBe(true);
  });
});
