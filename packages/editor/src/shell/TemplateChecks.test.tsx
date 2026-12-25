// @vitest-environment jsdom
/** 存为模板时的检查（方案 10.3，《交互设计》6.2）：对话框开着就查、关了就停，只提示、不拦着存。 */
import { ERROR_CODE } from '@magpdf/protocol';
import { act } from 'react';
import { createRoot } from 'react-dom/client';
import type { Root } from 'react-dom/client';
import { afterEach, beforeAll, describe, expect, it } from 'vitest';
import type {
  DocumentEditor,
  PageEditability,
  PageFontList,
  PageObjectMarks,
} from '../document/documentEditor';
import { t } from '../i18n';
import { editorStore } from '../store/editorStore';
import { EditorHostContext } from './editorHost';
import type { EditorHost, TemplateEntry, TemplateHost } from './editorHost';
import { StoreTemplateDialog } from './TemplateDialogs';

declare global {
  // React 要求测试环境显式声明支持 act()
  var IS_REACT_ACT_ENVIRONMENT: boolean | undefined;
}

beforeAll(() => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
  // jsdom 没有模态对话框
  HTMLDialogElement.prototype.showModal ??= function (this: HTMLDialogElement) {
    this.open = true;
  };
  HTMLDialogElement.prototype.close ??= function (this: HTMLDialogElement) {
    this.open = false;
  };
});

let root: Root | null = null;
let container: HTMLDivElement | null = null;

function unmount(): void {
  act(() => root?.unmount());
  container?.remove();
  root = null;
  container = null;
}

afterEach(() => {
  unmount();
  for (const id of [...editorStore.getState().documentOrder]) {
    editorStore.getState().closeDocument(id);
  }
});

async function settle(): Promise<void> {
  for (let i = 0; i < 4; i++) {
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
  }
}

/** 一种按页的查询：记下问过哪几批；`release` 放行最早的一批，`fail` 让它出错。 */
function held<E>(answer: (page: number) => E) {
  const calls: number[][] = [];
  const waiting: { resolve: () => void; reject: (error: unknown) => void }[] = [];
  const next = async (settleIt: (one: (typeof waiting)[number]) => void) => {
    const one = waiting.shift();
    if (!one) throw new Error('没有在等的查询');
    await act(async () => settleIt(one));
    await settle();
  };
  return {
    calls,
    ask: (pages: readonly number[]): Promise<readonly E[]> => {
      calls.push([...pages]);
      return new Promise((resolve, reject) => {
        waiting.push({ resolve: () => resolve(pages.map(answer)), reject });
      });
    },
    release: () => next((one) => one.resolve()),
    fail: (error: unknown) => next((one) => one.reject(error)),
  };
}

const fidelity = () =>
  held<PageEditability>((page) => ({ page, editable: page === 1 ? 'addOnly' : 'full' }));
const fonts = () => held<PageFontList>((page) => ({ page, fonts: [] }));
const marks = () =>
  held<PageObjectMarks>((page) => ({ page, locked: page === 0 ? 2 : 0, textLayer: false }));

function openDocument(pages = 6): void {
  editorStore.getState().openDocument({
    id: 'engine-1',
    name: '提单.pdf',
    dirty: false,
    version: 1,
    pages: Array.from({ length: pages }, (_, index) => ({
      index,
      width: 300,
      height: 400,
      objects: [],
    })),
  });
}

function setup(editor: DocumentEditor, { recognize = true } = {}) {
  const stores: string[] = [];
  const recognized: [number, string][] = [];
  const templates: TemplateHost = {
    list: () => Promise.resolve([]),
    create: () => Promise.resolve(),
    store: (_documentId, name) => {
      stores.push(name);
      return Promise.resolve({ id: 'new', name } as TemplateEntry);
    },
  };
  const host: EditorHost = {
    openDocument: () => Promise.resolve(),
    tileProvider: () => undefined,
    documentEditor: () => editor,
    onNotice: () => () => undefined,
    templates,
    ...(recognize
      ? {
          recognizePage: (documentId, page, language) => {
            recognized.push([page, language]);
            editorStore.getState().setOcrPage(documentId, page, { status: 'running', language });
            return Promise.resolve();
          },
        }
      : {}),
  };
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  const stored: string[] = [];
  act(() =>
    root!.render(
      <EditorHostContext.Provider value={host}>
        <StoreTemplateDialog
          templates={templates}
          documentId="engine-1"
          suggestedName="提单"
          onStored={(entry) => stored.push(entry.name)}
          onClose={() => undefined}
        />
      </EditorHostContext.Provider>,
    ),
  );
  const view = container;
  const section = () => view.querySelector('.mg-template-checks');
  const item = (id: string) => view.querySelector<HTMLLIElement>(`li[data-check="${id}"]`);
  const row = (id: string) => {
    const found = item(id);
    if (!found) throw new Error(`没有这一行 ${id}`);
    return {
      state: found.dataset.state,
      lines: [...found.querySelectorAll('p')].map((p) => p.textContent),
      button: found.querySelector('button'),
    };
  };
  const button = (name: string) =>
    [...view.querySelectorAll('button')].find((b) => b.textContent === name)!;
  const name = () => view.querySelector<HTMLInputElement>('.mg-template-fields input')!;
  return { view, section, item, row, button, name, stores, stored, recognized };
}

const restart = { code: ERROR_CODE.E_ENGINE_RESTARTED, message: '引擎重启了' };

describe('存为模板时的检查', () => {
  it('对话框一打开就查；没查完也能存，查完写结果', async () => {
    openDocument();
    editorStore.getState().setOcrScanPages('engine-1', [], true);
    const [f, o, m] = [fidelity(), fonts(), marks()];
    const view = setup({ checkFidelity: f.ask, documentFonts: o.ask, objectMarks: m.ask } as never);
    await settle();
    expect(view.row('pages')).toMatchObject({
      state: 'busy',
      lines: ['正在检查页面…（0 / 6）'],
    });
    expect(view.row('fonts').state).toBe('busy');
    expect(view.row('locks').state).toBe('busy');
    // 没查完也能存
    await act(async () => view.button(t.templates.save).click());
    await settle();
    expect(view.stores).toEqual(['提单']);

    await f.release();
    await o.release();
    await m.release();
    expect(view.row('pages')).toMatchObject({
      state: 'warn',
      lines: ['第 2 页原有的内容不能改，只能往上添加'],
    });
    expect(view.row('fonts')).toMatchObject({ state: 'ok', lines: ['字体没有问题'] });
    expect(view.row('locks')).toMatchObject({
      state: 'info',
      lines: ['锁定了 2 个对象，从模板新建后它们不能被选中、修改'],
    });
    // 没有扫描页就没有那一行
    expect(view.item('scan')).toBeNull();
    expect(view.section()?.querySelector('h3')?.textContent).toBe('检查');
  });

  it('宿主没给的能力那几项不出现，一项都没有时整块不出现', async () => {
    openDocument();
    const nothing = setup({} as DocumentEditor, { recognize: false });
    await settle();
    expect(nothing.section()).toBeNull();
    unmount();

    const onlyFonts = setup({ documentFonts: fonts().ask } as never, { recognize: false });
    await settle();
    expect(
      [...onlyFonts.view.querySelectorAll<HTMLElement>('li[data-check]')].map(
        (li) => li.dataset.check,
      ),
    ).toEqual(['fonts']);
  });

  it('一次只问一小批，从当前页所在的那一批开始；查着的时候照样能打字', async () => {
    openDocument(40);
    editorStore.getState().setCurrentPage('engine-1', 20);
    const [f, o] = [fidelity(), fonts()];
    const view = setup({ checkFidelity: f.ask, documentFonts: o.ask } as never);
    await settle();
    expect(f.calls).toEqual([[16, 17, 18, 19, 20, 21, 22, 23]]);
    expect(o.calls[0]).toHaveLength(20);
    expect(o.calls[0]![0]).toBe(20);
    await f.release();
    expect(f.calls).toHaveLength(2);
    expect(view.row('pages').lines).toEqual(['正在检查页面…（8 / 40）']);
    const input = view.name();
    expect(input.disabled).toBe(false);
    const setValue = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
    act(() => {
      setValue.call(input, '箱唛');
      input.dispatchEvent(new Event('input', { bubbles: true }));
    });
    expect(input.value).toBe('箱唛');
  });

  it('查的过程不跳页、不改文档、不自己识别', async () => {
    openDocument();
    editorStore.getState().setCurrentPage('engine-1', 3);
    editorStore.getState().setOcrScanPages('engine-1', [1], true);
    const [f, o, m] = [fidelity(), fonts(), marks()];
    const before = editorStore.getState().documents['engine-1']!;
    const view = setup({ checkFidelity: f.ask, documentFonts: o.ask, objectMarks: m.ask } as never);
    await settle();
    await f.release();
    await o.release();
    await m.release();
    const doc = editorStore.getState().documents['engine-1']!;
    expect(doc.currentPage).toBe(3);
    expect(doc.snapshot).toBe(before.snapshot);
    expect(doc.history).toBe(before.history);
    expect(view.recognized).toEqual([]);
  });

  it('关了对话框就停：不再发新的一批，迟到的结果丢掉', async () => {
    openDocument(20);
    const f = fidelity();
    setup({ checkFidelity: f.ask } as never);
    await settle();
    expect(f.calls).toHaveLength(1);
    unmount();
    await f.release();
    expect(f.calls).toHaveLength(1);
  });

  it('引擎重启打断的那一行停在转圈、不报错，恢复以后重新查', async () => {
    openDocument();
    const o = fonts();
    const view = setup({ documentFonts: o.ask } as never, { recognize: false });
    await settle();
    await o.fail(restart);
    expect(view.row('fonts')).toMatchObject({ state: 'busy', lines: ['正在检查字体…'] });
    // 引擎恢复以后会话让 colorEpoch 加一
    act(() => editorStore.getState().dropNamedColors('engine-1'));
    await settle();
    expect(o.calls).toHaveLength(2);
    await o.release();
    expect(view.row('fonts').lines).toEqual(['字体没有问题']);
  });

  it('文档被关掉了停在那里，不报错', async () => {
    openDocument();
    const o = fonts();
    const view = setup({ documentFonts: o.ask } as never, { recognize: false });
    await settle();
    act(() => editorStore.getState().closeDocument('engine-1'));
    await o.fail(new Error(t.fonts.documentGone));
    expect(view.row('fonts').state).toBe('busy');
    expect(view.view.textContent).not.toContain('没查成');
  });

  it('别的原因没查成：说原因，照样能存', async () => {
    openDocument();
    const o = fonts();
    const view = setup({ documentFonts: o.ask } as never, { recognize: false });
    await settle();
    await o.fail(new Error('引擎没有回应'));
    expect(view.row('fonts')).toMatchObject({ state: 'warn', lines: ['没查成：引擎没有回应'] });
    await act(async () => view.button(t.templates.save).click());
    await settle();
    expect(view.stores).toEqual(['提单']);
  });

  it('点「识别这几页」照识别面板那样排进去，按钮换成进度；失败的写原因、按钮还在', async () => {
    openDocument();
    editorStore.getState().setOcrScanPages('engine-1', [1, 4], true);
    const view = setup({} as DocumentEditor);
    await settle();
    expect(view.row('scan').lines).toEqual([
      '第 2、5 页是扫描页，文字还没有识别，存成模板后搜不到、复制不了',
    ]);
    await act(async () => view.row('scan').button!.click());
    await settle();
    expect(view.recognized).toEqual([
      [1, 'mixed'],
      [4, 'mixed'],
    ]);
    // 按钮不提交表单
    expect(view.stores).toEqual([]);
    expect(view.row('scan')).toMatchObject({ state: 'busy', button: null });
    expect(view.row('scan').lines.at(-1)).toBe('正在识别…（0 / 2）');

    act(() => {
      const state = editorStore.getState();
      state.setOcrPage('engine-1', 1, {
        status: 'done',
        language: 'mixed',
        lines: [],
        blocks: [],
        stamps: [],
        elapsedMs: 1,
        stale: false,
      });
    });
    await settle();
    expect(view.row('scan').lines.at(-1)).toBe('正在识别…（1 / 2）');
    act(() =>
      editorStore
        .getState()
        .setOcrPage('engine-1', 4, { status: 'failed', language: 'mixed', message: '内存不够' }),
    );
    await settle();
    expect(view.row('scan').lines).toEqual([
      '第 5 页是扫描页，文字还没有识别，存成模板后搜不到、复制不了',
      '第 5 页识别失败：内存不够',
    ]);
    expect(view.row('scan').button?.textContent).toBe('识别这几页');
  });
});
