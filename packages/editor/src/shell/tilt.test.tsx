// @vitest-environment jsdom
// 放倒、放歪的扫描页在界面上的几处：识别面板、文档顶部的提示条、页面菜单、页面面板右键。宿主是假的，只记叫了什么。
import { act } from 'react';
import type { ReactNode } from 'react';
import { createRoot } from 'react-dom/client';
import type { Root } from 'react-dom/client';
import { afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest';
import type { DocumentEditor } from '../document/documentEditor';
import type { OcrPageState } from '../document/ocr';
import type { PageObject } from '../document/types';
import { format, t } from '../i18n';
import { editorStore } from '../store/editorStore';
import { DocumentBanner } from './DocumentBanner';
import { EditorHostContext } from './editorHost';
import type { EditorHost } from './editorHost';
import { MenuBar } from './MenuBar';
import { PagesPanel } from './panels/PagesPanel';
import { RecognitionPanel } from './panels/RecognitionPanel';
import { ShellContext } from './shellContext';
import type { ShellCommands } from './shellContext';

declare global {
  // React 要求测试环境显式声明支持 act()
  var IS_REACT_ACT_ENVIRONMENT: boolean | undefined;
}

beforeAll(() => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
});

const ID = 'tilt-doc';
let root: Root | null = null;
let container: HTMLDivElement | null = null;
let turned: unknown[][] = [];
let deskewed: unknown[][] = [];
let ran: string[] = [];

/** 一个盖住整页的图（扫描页） */
const fullImage: PageObject = {
  id: 'img',
  type: 'image',
  name: '扫描图',
  bbox: { x: 0, y: 0, width: 600, height: 800 },
};
const smallText: PageObject = {
  id: 'txt',
  type: 'text',
  name: '文字',
  bbox: { x: 10, y: 10, width: 100, height: 20 },
};

function pages(count: number, objects: (index: number) => readonly PageObject[] = () => []) {
  return Array.from({ length: count }, (_, index) => ({
    index,
    width: 600,
    height: 800,
    objects: objects(index),
  }));
}

beforeEach(() => {
  turned = [];
  deskewed = [];
  ran = [];
  editorStore.getState().openDocument({
    id: ID,
    name: '扫描件.pdf',
    dirty: false,
    version: 0,
    pages: pages(8),
  });
});

afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  root = null;
  container = null;
  editorStore.getState().closeDocument(ID);
});

const host: EditorHost = {
  openDocument: () => Promise.resolve(),
  tileProvider: () => undefined,
  documentEditor: () => ({}) as DocumentEditor,
  onNotice: () => () => undefined,
  recognizePage: () => Promise.resolve(),
  rotatePages: () => Promise.resolve(),
  turnPages: (...args) => {
    turned.push(args);
    return Promise.resolve();
  },
  deskewPages: (...args) => {
    deskewed.push(args);
    return Promise.resolve();
  },
};

const commands = {
  run: (command: string) => {
    ran.push(command);
    return true;
  },
  controller: () => undefined,
} as unknown as ShellCommands;

async function render(node: ReactNode): Promise<HTMLDivElement> {
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <ShellContext.Provider value={commands}>
        <EditorHostContext.Provider value={host}>{node}</EditorHostContext.Provider>
      </ShellContext.Provider>,
    );
  });
  return container;
}

/** 记下几页的识别结果：放倒了多少度、歪了多少 */
function recognized(
  results: Record<number, { turn?: 90 | 180 | 270; skew?: number; stale?: boolean }>,
): void {
  act(() => {
    for (const [page, result] of Object.entries(results)) {
      const state: OcrPageState = {
        status: 'done',
        language: 'mixed',
        lines: [],
        blocks: [],
        stamps: [],
        elapsedMs: 10,
        stale: false,
        ...result,
      };
      editorStore.getState().setOcrPage(ID, Number(page), state);
    }
  });
}

function protect(permissions: { modify: boolean; assemble: boolean }): void {
  act(() => {
    editorStore
      .getState()
      .setProtection(ID, { permissions: { ...permissions, copy: true, print: 'full' } });
  });
}

/** 把几页换成“只能添加内容”（或给它们放上对象） */
function setPages(change: (page: ReturnType<typeof pages>[number]) => object): void {
  act(() => {
    const snapshot = editorStore.getState().documents[ID]!.snapshot;
    editorStore.getState().updateSnapshot(ID, {
      ...snapshot,
      pages: snapshot.pages.map((page) => ({ ...page, ...change(page) })),
    });
  });
}

function button(label: string, scope: ParentNode = container!): HTMLButtonElement | undefined {
  return [...scope.querySelectorAll('button')].find((b) => b.textContent === label);
}

describe('识别面板：当前页放倒、放歪的提示', () => {
  const bar = () => container!.querySelector('.mg-ocr-tilt');

  it('放倒了说一声，「转正」交给宿主', async () => {
    await render(<RecognitionPanel />);
    expect(bar()).toBeNull();
    recognized({ 0: { turn: 90 } });
    expect(bar()!.querySelector('span')!.textContent).toBe(t.tilt.sideways);
    act(() => button(t.tilt.turn)!.click());
    expect(turned).toEqual([[ID, [0]]]);
  });

  it('放反了、歪了各有说法；放倒又歪的只说放倒', async () => {
    await render(<RecognitionPanel />);
    recognized({ 0: { turn: 180 } });
    expect(bar()!.textContent).toContain(t.tilt.upsideDown);
    recognized({ 0: { skew: -1.4 } });
    expect(bar()!.querySelector('span')!.textContent).toBe('这一页歪了 1.4°。');
    act(() => button(t.tilt.deskew)!.click());
    expect(deskewed).toEqual([[ID, [0]]]);
    recognized({ 0: { turn: 270, skew: 2 } });
    expect(bar()!.textContent).toBe(`${t.tilt.sideways}${t.tilt.turn}`);
  });

  it('正着的、识别之后又改过的不提', async () => {
    await render(<RecognitionPanel />);
    recognized({ 0: {} });
    expect(bar()).toBeNull();
    recognized({ 0: { turn: 90, stale: true } });
    expect(bar()).toBeNull();
  });

  it('不许调整页面时「转正」灰着写原因；只能添加内容的页「纠偏」灰着、「转正」照常', async () => {
    await render(<RecognitionPanel />);
    recognized({ 0: { turn: 90 } });
    protect({ modify: false, assemble: false });
    expect(button(t.tilt.turn)!.disabled).toBe(true);
    expect(button(t.tilt.turn)!.title).toBe(t.permission.assemble);

    act(() => editorStore.getState().setProtection(ID, {}));
    setPages(() => ({ overlayOnly: { reason: '画面变了' } }));
    expect(button(t.tilt.turn)!.disabled).toBe(false);
    recognized({ 0: { skew: 1 } });
    expect(button(t.tilt.deskew)!.disabled).toBe(true);
    expect(button(t.tilt.deskew)!.title).toBe(
      format(t.tilt.onlyAddContent, { pages: format(t.tilt.pages, { pages: '1' }) }),
    );
  });
});

describe('文档顶部：认出放倒页的提示条', () => {
  const banner = () => container!.querySelector('.mg-tilt-banner');
  const text = () => banner()?.querySelector('.mg-tilt-banner-text')?.textContent;
  const spoken = () => container!.querySelector('.mg-visually-hidden')!.textContent;
  const listed = (pages: string) => format(t.tilt.banner, { pages });

  it('不超过五页列页码，再多说几页；识别中只改字，还是那一条', async () => {
    await render(<DocumentBanner documentId={ID} />);
    recognized({ 1: { skew: 1 } });
    expect(banner()).toBeNull();
    recognized({ 2: { turn: 90 } });
    const first = banner();
    expect(text()).toBe(listed('第 3 页'));
    recognized({ 4: { turn: 180 } });
    expect(banner()).toBe(first);
    expect(text()).toBe(listed('第 3、5 页'));
    recognized({ 0: { turn: 90 }, 1: { turn: 90 }, 3: { turn: 90 }, 5: { turn: 90 } });
    expect(text()).toBe(listed('有 6 页'));
  });

  it('读屏只念第一次出现时的那一句', async () => {
    await render(<DocumentBanner documentId={ID} />);
    expect(spoken()).toBe('');
    recognized({ 2: { turn: 90 } });
    expect(spoken()).toBe(listed('第 3 页'));
    recognized({ 4: { turn: 90 } });
    expect(spoken()).toBe(listed('第 3 页'));
    // 条上的字在变，它自己不当通知念
    expect(banner()!.getAttribute('role')).toBeNull();
    // 全没了又出来：不再念
    recognized({ 2: {}, 4: {} });
    expect(spoken()).toBe('');
    recognized({ 2: { turn: 90 } });
    expect(banner()).not.toBeNull();
    expect(spoken()).toBe('');
  });

  it('「全部转正」把放倒的页都交给宿主；「不用」以后不再出现', async () => {
    await render(<DocumentBanner documentId={ID} />);
    recognized({ 0: { turn: 90 }, 3: { turn: 270 } });
    act(() => button(t.tilt.turnAll)!.click());
    expect(turned).toEqual([[ID, [0, 3]]]);
    act(() => button(t.tilt.dismiss)!.click());
    expect(banner()).toBeNull();
    recognized({ 5: { turn: 90 } });
    expect(banner()).toBeNull();
    // 撤销、重新识别以后结果换过了也一样
    recognized({ 0: {} });
    recognized({ 0: { turn: 90 } });
    expect(banner()).toBeNull();
  });

  it('不许调整页面时「全部转正」灰着写原因', async () => {
    await render(<DocumentBanner documentId={ID} />);
    protect({ modify: true, assemble: false });
    recognized({ 0: { turn: 90 } });
    expect(button(t.tilt.turnAll)!.disabled).toBe(true);
    expect(button(t.tilt.turnAll)!.title).toBe(t.permission.assemble);
    expect(button(t.tilt.dismiss)!.disabled).toBe(false);
  });
});

describe('页面菜单和页面面板右键：纠偏', () => {
  const notScan = (list: string) =>
    format(t.tilt.notScan, { pages: format(t.tilt.pages, { pages: list }) });

  /** 打开“页面”菜单；返回重新打开它的函数（点过一项菜单就收起来了） */
  async function openPageMenu(): Promise<() => void> {
    await render(<MenuBar workspace="freight" showRulers showFrameStats={false} />);
    const menu = [...container!.querySelectorAll<HTMLButtonElement>('.mg-menu')].find(
      (b) => b.textContent === t.menu.page,
    )!;
    const open = () => act(() => menu.click());
    open();
    return open;
  }
  const item = () =>
    [...container!.querySelectorAll<HTMLButtonElement>('.mg-menu-popup button')].find(
      (b) => b.querySelector('.mg-menu-label')?.textContent === t.menuItems.deskewPages,
    )!;

  it('扫描页能点；选中的里面有不是扫描页的、只能添加内容的、不许修改时灰着写原因', async () => {
    setPages((page) => ({ objects: page.index === 1 ? [smallText] : [fullImage] }));
    const reopen = await openPageMenu();
    expect(item().disabled).toBe(false);
    act(() => item().click());
    expect(ran).toEqual(['page.deskew']);

    act(() => editorStore.getState().setPageSelection(ID, [0, 1]));
    reopen();
    expect(item().disabled).toBe(true);
    expect(item().title).toBe(notScan('2'));

    act(() => editorStore.getState().setPageSelection(ID, [0]));
    setPages(() => ({ overlayOnly: { reason: '画面变了' } }));
    expect(item().title).toBe(
      format(t.tilt.onlyAddContent, { pages: format(t.tilt.pages, { pages: '1' }) }),
    );
    protect({ modify: false, assemble: true });
    expect(item().title).toBe(t.permission.modify);
  });

  it('引擎认出的扫描页按扫描页算：对象的框小也能点', async () => {
    setPages(() => ({ objects: [smallText] }));
    await openPageMenu();
    expect(item().disabled).toBe(true);
    act(() => editorStore.getState().setOcrScanPages(ID, [0], true));
    expect(item().disabled).toBe(false);
  });

  it('页面面板右键：纠偏右键的这几页；做不了时灰着', async () => {
    setPages((page) => ({ objects: page.index === 2 ? [smallText] : [fullImage] }));
    await render(<PagesPanel />);
    const rows = () => [...container!.querySelectorAll<HTMLElement>('[role="option"]')];
    const open = (index: number) =>
      act(() => {
        rows()[index]!.dispatchEvent(new MouseEvent('contextmenu', { bubbles: true }));
      });
    const menu = () => document.querySelector('.mg-page-context-menu')!;

    open(2);
    expect(button(t.pages.deskew, menu())!.disabled).toBe(true);
    expect(button(t.pages.deskew, menu())!.title).toBe(notScan('3'));

    act(() => editorStore.getState().setPageSelection(ID, [0, 1]));
    open(0);
    act(() => button(format(t.pages.deskewSome, { n: 2 }), menu())!.click());
    expect(deskewed).toEqual([[ID, [0, 1]]]);
    expect(document.querySelector('.mg-page-context-menu')).toBeNull();
  });
});
