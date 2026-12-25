// @vitest-environment jsdom
// 弹出层开着时按 Esc 只收弹出层：画布上的选中、编组层级、自由变换都不动。
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import type { Root } from 'react-dom/client';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import { EngineSession } from '../engine/engineSession';
import { FakeEngine } from '../engine/fakeEngine';
import { t } from '../i18n';
import { editorStore } from '../store/editorStore';
import type { WorkspaceStorage } from '../workspace/workspaces';
import { EditorShell } from './EditorShell';

declare global {
  // React 要求测试环境显式声明支持 act()
  var IS_REACT_ACT_ENVIRONMENT: boolean | undefined;
}

/** 和 `EditorShell.test.tsx` 一样：jsdom 没有的东西给最小桩，外壳才挂得上。 */
beforeAll(() => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  class StubResizeObserver {
    observe(): void {}
    unobserve(): void {}
    disconnect(): void {}
  }
  globalThis.ResizeObserver ??= StubResizeObserver as unknown as typeof ResizeObserver;
  const original = HTMLCanvasElement.prototype.getContext;
  vi.spyOn(HTMLCanvasElement.prototype, 'getContext').mockImplementation(function (
    this: HTMLCanvasElement,
    contextId: string,
    ...rest: unknown[]
  ) {
    if (contextId === 'webgl2') return null;
    return (original as (...args: unknown[]) => unknown).call(this, contextId, ...rest);
  } as unknown as HTMLCanvasElement['getContext']);
  HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
    this.open = true;
  };
  HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
    this.open = false;
  };
});

let root: Root | null = null;
let container: HTMLDivElement | null = null;
let session: EngineSession | null = null;

const store = editorStore;

afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  root = null;
  container = null;
  act(() => {
    for (const id of [...store.getState().documentOrder]) store.getState().closeDocument(id);
    store.getState().setStatusMessage(null);
    store.getState().setCanvasMenu(null);
    store.getState().setPlacing(null);
    store.getState().setTransform(null);
  });
  session?.dispose();
  session = null;
});

function memoryStorage(): WorkspaceStorage {
  const map = new Map<string, string>();
  return {
    getItem: (key) => map.get(key) ?? null,
    setItem: (key, value) => void map.set(key, value),
    removeItem: (key) => void map.delete(key),
  };
}

async function settle() {
  await act(async () => {
    for (let i = 0; i < 8; i++) await new Promise((resolve) => setTimeout(resolve, 0));
  });
}

/** 一页，三个方块 `p0-1`、`p0-2`、`p0-3`，接的是假引擎和真的会话。 */
async function mount() {
  const engine = new FakeEngine();
  const info = engine.open('提单.pdf', [
    {
      pageId: 20,
      width: 300,
      height: 440,
      rotate: 0,
      cropBox: [0, 0, 300, 440],
      objects: [1, 2, 3].map((id) => ({
        id,
        kind: 'path' as const,
        bbox: [id * 60, 300, id * 60 + 40, 340],
      })),
    },
  ]);
  session = new EngineSession({
    transport: engine.transport,
    store,
    pickDocument: () => Promise.resolve(null),
    listDocuments: () => Promise.resolve([info]),
  });
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  await act(async () => {
    root!.render(
      <EditorShell store={store} storage={memoryStorage()} demoDocuments={false} host={session!} />,
    );
  });
  await act(async () => session!.attach());
  await settle();
  const doc = () => store.getState().documents['engine-1']!;
  const select = async (...chosen: string[]) => {
    await act(async () => store.getState().setSelection('engine-1', chosen));
    await settle();
  };
  return { engine, doc, select };
}

/** 按一个键：打给现在有焦点的元素（没有就是 body），和真的按键一样从那里往外冒泡。 */
async function press(key: string, modifiers: KeyboardEventInit = {}) {
  await act(async () => {
    (document.activeElement ?? document.body).dispatchEvent(
      new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...modifiers }),
    );
  });
  await settle();
}

const menuButton = (title: string) =>
  [...document.querySelectorAll<HTMLButtonElement>('.mg-menu')].find(
    (button) => button.textContent === title,
  )!;

const menuItem = (label: string) =>
  [...document.querySelectorAll<HTMLButtonElement>('.mg-menubar .mg-menu-item')].find(
    (button) => button.querySelector('.mg-menu-label')?.textContent === label,
  )!;

const openPopups = () => document.querySelectorAll('.mg-menubar .mg-menu-popup').length;

/** 点开菜单栏上的一个菜单；浏览器里点按钮会把焦点给它。 */
async function openMenu(title: string) {
  await act(async () => {
    menuButton(title).focus();
    menuButton(title).click();
  });
  await settle();
}

describe('菜单栏开着时按 Esc', () => {
  it('八个菜单都只收菜单，画布上选中的不动', async () => {
    const { doc, select } = await mount();
    for (const title of Object.values(t.menu)) {
      await select('p0-1', 'p0-2');
      await openMenu(title);
      expect(openPopups(), title).toBe(1);
      await press('Escape');
      expect(openPopups(), title).toBe(0);
      expect(doc().selection, title).toEqual(['p0-1', 'p0-2']);
    }
    // 八个菜单挨个开一遍，空闲时也要三秒多，机器忙时超过默认的 5 秒
  }, 30_000);

  it('进到编组里时开菜单按 Esc：不退出编组', async () => {
    const { doc, select } = await mount();
    await select('p0-1', 'p0-2');
    await press('g', { ctrlKey: true });
    const group = doc().snapshot.pages[0]!.objects.find((o) => o.id === 'p0-1')!.groups![0]!.id;
    await act(async () => {
      store.getState().setSelection('engine-1', ['p0-1']);
      store.getState().setGroupScope('engine-1', { page: 0, ids: [group] });
    });
    await settle();
    await openMenu(t.menu.object);
    await press('Escape');
    expect(openPopups()).toBe(0);
    expect(doc().groupScope).toBeDefined();
    expect(doc().selection).toEqual(['p0-1']);
    // 菜单收起来以后再按，照常退出编组
    await press('Escape');
    expect(doc().groupScope).toBeUndefined();
  });

  it('子菜单开着时先收子菜单，再按才收菜单；选中的一直不动', async () => {
    const { doc, select } = await mount();
    await select('p0-1');
    await openMenu(t.menu.object);
    const parent = menuItem(t.transform.menu);
    await act(async () => {
      parent.focus();
      parent.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }));
    });
    expect(openPopups()).toBe(2);
    expect(document.activeElement?.closest('.mg-submenu')).not.toBeNull();
    await press('Escape');
    expect(openPopups()).toBe(1);
    expect(doc().selection).toEqual(['p0-1']);
    await press('Escape');
    expect(openPopups()).toBe(0);
    expect(doc().selection).toEqual(['p0-1']);
  });

  it('自由变换中开着菜单：Esc 只收菜单，变换还在', async () => {
    const { select } = await mount();
    await select('p0-1');
    await press('t', { ctrlKey: true });
    expect(store.getState().transform).not.toBeNull();
    await openMenu(t.menu.view);
    await press('Escape');
    expect(openPopups()).toBe(0);
    expect(store.getState().transform).not.toBeNull();
    await press('Escape');
    expect(store.getState().transform).toBeNull();
  });
});

describe('画布右键菜单开着时按 Esc', () => {
  it('只收菜单，选中的不动', async () => {
    const { doc, select } = await mount();
    await select('p0-1', 'p0-2');
    await act(async () =>
      store.getState().setCanvasMenu({
        documentId: 'engine-1',
        x: 10,
        y: 10,
        objects: ['p0-1'],
        at: { page: 0, point: { x: 80, y: 120 } },
      }),
    );
    await settle();
    expect(document.querySelector('.mg-canvas-menu')).not.toBeNull();
    await press('Escape');
    expect(document.querySelector('.mg-canvas-menu')).toBeNull();
    expect(doc().selection).toEqual(['p0-1', 'p0-2']);
  });
});
