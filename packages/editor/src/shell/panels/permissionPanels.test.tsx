// @vitest-environment jsdom
// 作者不许修改、不许复制的文档在各个面板、对话框里：明确的动作先记下要做的那一步、等权限密码，输对了接着做。
import { act } from 'react';
import type { ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import type { Root } from 'react-dom/client';
import type { DocPermissions } from '@magpdf/protocol';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { COMPONENT_DEFAULTS, mockComponentObject } from '../../document/components';
import type { DocumentEditor } from '../../document/documentEditor';
import { box, ocrDone, ocrLine } from '../../document/ocrFixtures';
import type { PageObject } from '../../document/types';
import { t } from '../../i18n';
import { editorStore } from '../../store/editorStore';
import { EditorHostContext } from '../editorHost';
import type { EditorHost, StampLibrary } from '../editorHost';
import { ShellContext } from '../shellContext';
import type { ShellCommands } from '../shellContext';
import { CharacterPanel } from './CharacterPanel';
import { ColorPanel } from './ColorPanel';
import { ComponentsPanel } from './ComponentsPanel';
import { FillPanel } from './FillPanel';
import { LayersPanel } from './LayersPanel';
import { ParagraphPanel } from './ParagraphPanel';
import { PropertiesPanel } from './PropertiesPanel';
import { RecognitionPanel } from './RecognitionPanel';
import { StampExtractDialog } from './StampExtractDialog';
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

const DOC = 'perm-doc';
const NO_MODIFY: DocPermissions = { modify: false, assemble: false, copy: true, print: 'full' };
const NO_COPY: DocPermissions = { modify: true, assemble: true, copy: false, print: 'full' };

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
    state.clearPermissionRequest();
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

function open(permissions: DocPermissions, objects: readonly PageObject[] = []) {
  act(() => {
    const state = editorStore.getState();
    state.openDocument({
      id: DOC,
      name: '测试.pdf',
      dirty: false,
      version: 0,
      // 两页：骑缝章至少要两页
      pages: [0, 1].map((index) => ({
        index,
        width: 600,
        height: 800,
        objects: index === 0 ? [...objects] : [],
      })),
    });
    state.setProtection(DOC, { permissions });
  });
}

function host(patch: Partial<EditorHost> = {}, more: Partial<DocumentEditor> = {}): EditorHost {
  const editor = { insertShape: vi.fn(), placeImage: vi.fn(), placeSeamSeal: vi.fn(), ...more };
  return {
    openDocument: () => Promise.resolve(),
    tileProvider: () => undefined,
    documentEditor: () => editor as unknown as DocumentEditor,
    onNotice: () => () => undefined,
    ...patch,
  };
}

async function render(node: ReactNode, value: EditorHost) {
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

async function click(element: Element) {
  await act(async () => (element as HTMLElement).click());
  await settle();
}

const request = () => editorStore.getState().permissionRequest;

/** 权限密码输对了：限制去掉、框收起来，记着的那一步接着做（和外壳一样）。 */
async function unlock() {
  const resume = request()?.resume;
  await act(async () => {
    editorStore.getState().setProtection(DOC, {});
    editorStore.getState().clearPermissionRequest();
    resume?.();
  });
  await settle();
}

function library(read: StampLibrary['read']): StampLibrary {
  return {
    list: () =>
      Promise.resolve([
        { id: 's1', name: '公章', kind: 'seal', thumbnail: 'AAAA', protected: false },
      ]),
    read,
    import: () => Promise.reject(new Error('不该导入')),
    setPassword: () => Promise.reject(new Error('不该设密码')),
    remove: () => Promise.reject(new Error('不该删')),
  };
}

const component = (view: HTMLElement, name: string) =>
  [...view.querySelectorAll<HTMLButtonElement>('.mg-comp-item')].find(
    (button) => button.querySelector('.mg-comp-name')?.textContent === name,
  )!;

describe('不许修改、不许复制时的面板和对话框', () => {
  it('组件面板：点组件、形状、图片、骑缝章都先要权限密码，输对了接着开始', async () => {
    const chooser = vi.spyOn(HTMLInputElement.prototype, 'click').mockImplementation(() => {});
    open(NO_MODIFY);
    const view = await render(<ComponentsPanel />, host());
    const { items } = t.components;
    const cases = [
      { name: items.code128, done: () => editorStore.getState().placing === 'code128' },
      { name: items.rect, done: () => editorStore.getState().activeTool === 'shape' },
      { name: items.image, done: () => chooser.mock.calls.length > 0 },
      { name: items.seamseal, done: () => document.querySelector('dialog') !== null },
    ];
    for (const { name, done } of cases) {
      await act(async () => editorStore.getState().setProtection(DOC, { permissions: NO_MODIFY }));
      await click(component(view, name));
      expect(request()?.need, name).toBe('modify');
      expect(done(), name).toBe(false);
      await unlock();
      expect(done(), name).toBe(true);
    }
  });

  it('印章库：置入先要权限密码，输对了读图、进放置状态', async () => {
    const read = vi.fn<StampLibrary['read']>(() =>
      Promise.resolve({ name: '公章.png', mime: 'image/png', data: 'AAAA' }),
    );
    open(NO_MODIFY);
    const stamps = library(read);
    const view = await render(
      <StampLibraryDialog library={stamps} onClose={() => undefined} />,
      host({ stampLibrary: stamps }),
    );
    await settle();
    await act(async () => {
      view
        .querySelector('.mg-stamp-library-item')!
        .dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
    });
    expect(request()?.need).toBe('modify');
    expect(read).not.toHaveBeenCalled();
    await unlock();
    expect(read).toHaveBeenCalledWith('seal', 's1');
    expect(editorStore.getState().placing).toMatchObject({ documentId: DOC, kind: 'seal' });
  });

  it('提取印章：不许复制时默认从图片文件里提；选“当前文档的页面”先要权限密码', async () => {
    open(NO_COPY);
    const view = await render(
      <StampExtractDialog
        kind="seal"
        library={library(() => Promise.reject(new Error('不该读')))}
        documentId={DOC}
        onSaved={() => undefined}
        onClose={() => undefined}
      />,
      // 页面图一直不回：这里只看来源选的是哪个
      host({
        renderRegion: () => new Promise(() => {}),
        pageThumbnail: () => new Promise(() => {}),
      }),
    );
    const choice = (text: string) =>
      [...view.querySelectorAll('label')]
        .find((label) => label.textContent === text)!
        .querySelector('input')!;
    expect(choice(t.stampExtract.sourceFile).checked).toBe(true);
    await click(choice(t.stampExtract.sourcePage));
    expect(request()?.need).toBe('copy');
    expect(choice(t.stampExtract.sourcePage).checked).toBe(false);
    await unlock();
    expect(choice(t.stampExtract.sourcePage).checked).toBe(true);
  });

  it('识别面板：复制先要权限密码，输对了复制这一页的字；选中了直接复制也拦下', async () => {
    const writeText = vi.fn(() => Promise.resolve());
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    open(NO_COPY);
    act(() =>
      editorStore.getState().setOcrPage(DOC, 0, {
        status: 'done',
        language: 'mixed',
        lines: [
          {
            text: 'SHIPPER',
            quad: [
              { x: 10, y: 10 },
              { x: 90, y: 10 },
              { x: 90, y: 24 },
              { x: 10, y: 24 },
            ],
            confidence: 0.95,
            lowConfidence: false,
            chars: [],
            lowChars: [],
          },
        ],
        blocks: [{ kind: 'paragraph', lines: [0], text: 'SHIPPER' }],
        stamps: [],
        elapsedMs: 1,
        stale: false,
      }),
    );
    const view = await render(<RecognitionPanel />, host());
    const native = new Event('copy', { bubbles: true, cancelable: true });
    await act(async () => {
      view.querySelector('.mg-ocr-line-label')!.dispatchEvent(native);
    });
    expect(native.defaultPrevented).toBe(true);
    expect(editorStore.getState().statusMessage?.text).toBe(t.permission.copy);
    const copy = [...view.querySelectorAll('button')].find(
      (button) => button.textContent === t.ocr.copyPage,
    )!;
    await click(copy);
    expect(request()?.need).toBe('copy');
    expect(writeText).not.toHaveBeenCalled();
    await unlock();
    expect(writeText).toHaveBeenCalledWith('SHIPPER');
  });

  it('识别面板：复制整段、复制表格、提取印章也先要权限密码', async () => {
    const writeText = vi.fn(() => Promise.resolve());
    Object.defineProperty(navigator, 'clipboard', { value: { writeText }, configurable: true });
    open(NO_COPY);
    const lines = [ocrLine('托运人应当如实'), ocrLine('申报。'), ocrLine('品名')];
    const stamp = { quad: box(100, 100, 80, 80), shape: 'round', ink: 'red', lines: [] } as const;
    const table = {
      kind: 'table',
      quad: box(10, 40, 100, 20),
      rows: 1,
      columns: 1,
      cells: [
        {
          row: 0,
          column: 0,
          rowSpan: 1,
          columnSpan: 1,
          quad: box(10, 40, 100, 20),
          lines: [2],
          text: '品名',
        },
      ],
    } as const;
    const paragraph = { kind: 'paragraph', lines: [0, 1], text: '托运人应当如实申报。' } as const;
    act(() =>
      editorStore
        .getState()
        .setOcrPage(DOC, 0, ocrDone(lines, { blocks: [paragraph, table], stamps: [stamp] })),
    );
    const view = await render(
      <RecognitionPanel />,
      host({
        stampLibrary: library(() => Promise.reject(new Error('不该读'))),
        renderRegion: () => new Promise(() => {}),
        pageThumbnail: () => new Promise(() => {}),
      }),
    );
    const button = (name: string) =>
      [...view.querySelectorAll('button')].find((b) => b.textContent === name)!;
    for (const [name, text] of [
      [t.ocr.copyParagraph, '托运人应当如实申报。'],
      [t.ocr.copyTable, '品名'],
    ] as const) {
      await act(async () => editorStore.getState().setProtection(DOC, { permissions: NO_COPY }));
      await click(button(name));
      expect(request()?.need, name).toBe('copy');
      await unlock();
      expect(writeText).toHaveBeenLastCalledWith(text);
    }
    await act(async () => editorStore.getState().setProtection(DOC, { permissions: NO_COPY }));
    await click(button(t.ocr.extract));
    expect(request()?.need).toBe('copy');
    expect(document.querySelector('.mg-stamp-library')).toBeNull();
    await unlock();
    expect(document.querySelector('.mg-stamp-library')).not.toBeNull();
  });

  it('属性、字符、段落、填写、颜色面板：只读，写“作者不允许修改这份文档”', async () => {
    open(NO_MODIFY, [backdrop, field]);
    act(() => editorStore.getState().setSelection(DOC, ['p0-1']));
    const panels = [<PropertiesPanel />, <CharacterPanel />, <ParagraphPanel />, <FillPanel />];
    for (const panel of panels) {
      const view = await render(panel, host({}, { updateComponent: vi.fn() }));
      await settle();
      expect(
        [...view.querySelectorAll('.mg-props-readonly')].map((line) => line.textContent?.trim()),
      ).toEqual([t.permission.modify]);
      act(() => root!.unmount());
      view.remove();
      root = null;
    }
    const view = await render(<ColorPanel />, host());
    expect(view.querySelector('.mg-colors-blocked')?.textContent).toBe(t.permission.modify);
  });

  it('填写面板：不许复制时格子里的内容复制、剪切不出去', async () => {
    open(NO_COPY, [backdrop, field]);
    const view = await render(<FillPanel />, host({}, { updateComponent: vi.fn() }));
    await settle();
    const input = view.querySelector('.mg-fill-item textarea, .mg-fill-item input')!;
    for (const type of ['copy', 'cut']) {
      act(() => editorStore.getState().setStatusMessage(null));
      const event = new Event(type, { bubbles: true, cancelable: true });
      await act(async () => {
        input.dispatchEvent(event);
      });
      expect(event.defaultPrevented, type).toBe(true);
      expect(editorStore.getState().statusMessage?.text).toBe(t.permission.copy);
    }
  });

  it('图层面板：右键里的删除不灰，点了先要权限密码，输对了删那一个', async () => {
    const deleteObjects = vi.fn();
    open(NO_MODIFY, [field]);
    const view = await render(<LayersPanel />, host({}, { deleteObjects }));
    const row = [...view.querySelectorAll<HTMLLIElement>('.mg-layers li')].find((li) =>
      li.textContent?.includes('收货人'),
    )!;
    act(() => {
      row.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true, cancelable: true }));
    });
    const remove = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
      (button) => button.textContent === t.menuItems.delete,
    )!;
    expect(remove.disabled).toBe(false);
    await click(remove);
    expect(request()?.need).toBe('modify');
    expect(deleteObjects).not.toHaveBeenCalled();
    await unlock();
    expect(deleteObjects.mock.calls[0]![0]).toEqual(['p0-1']);
  });
});
