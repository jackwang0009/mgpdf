// @vitest-environment jsdom
import type { SystemFont } from '@magpdf/protocol';
import { act } from 'react';
import type { ReactElement } from 'react';
import { createRoot } from 'react-dom/client';
import type { Root } from 'react-dom/client';
import { afterEach, beforeAll, describe, expect, it, vi } from 'vitest';
import type { DocumentEditor } from '../document/documentEditor';
import { MOCK_FONTS } from '../document/mockFonts';
import { FAKE_BUILTIN_FONTS, FAKE_FONTS, FAKE_FONTS_WITH_BUILTIN } from '../engine/fakeEngine';
import { t } from '../i18n';
import { editorStore } from '../store/editorStore';
import { EditorHostContext } from './editorHost';
import type { EditorHost } from './editorHost';
import { FontPicker } from './FontPicker';
import type { FontPickerProps } from './FontPicker';
import { useSystemFonts } from './useSystemFonts';
import type { SystemFonts } from './useSystemFonts';

declare global {
  // React 要求测试环境显式声明支持 act()
  var IS_REACT_ACT_ENVIRONMENT: boolean | undefined;
}

beforeAll(() => {
  globalThis.IS_REACT_ACT_ENVIRONMENT = true;
});

let root: Root | null = null;
let container: HTMLDivElement | null = null;

afterEach(() => {
  act(() => root?.unmount());
  container?.remove();
  root = null;
  container = null;
  vi.restoreAllMocks();
});

const ready = (fonts: readonly SystemFont[] = FAKE_FONTS): SystemFonts => ({
  status: 'ready',
  fonts,
  retry: () => undefined,
});

type PickerProps = Partial<Omit<FontPickerProps, 'onChange' | 'onFinish'>>;

interface RenderOptions {
  /** 给了 onFinish（新建文字时把焦点还给编辑框）；不给的话选好之后焦点回到字体按钮 */
  readonly finish?: boolean;
  /** 套一层外壳，看按键会不会传出去 */
  readonly around?: (picker: ReactElement) => ReactElement;
}

function render(props: PickerProps = {}, options: RenderOptions = {}) {
  const changes: string[] = [];
  const finishes: number[] = [];
  container = document.createElement('div');
  document.body.append(container);
  root = createRoot(container);
  const picker = (
    <FontPicker
      value=""
      allowAuto
      fonts={ready()}
      onChange={(family) => changes.push(family)}
      {...(options.finish ? { onFinish: () => finishes.push(1) } : {})}
      {...props}
    />
  );
  act(() => root!.render(options.around ? options.around(picker) : picker));
  return { changes, finishes };
}

/** 换一份新的（上一份卸掉）。 */
function renderAgain(props: PickerProps = {}) {
  act(() => root?.unmount());
  container?.remove();
  return render(props);
}

const trigger = () =>
  container!.querySelector<HTMLButtonElement>('button[aria-haspopup="listbox"]')!;
const options = () => [...document.body.querySelectorAll<HTMLElement>('[role="option"]')];
const names = () => options().map((entry) => entry.textContent);
const option = (name: string) => options().find((entry) => entry.textContent === name)!;
const search = () => document.body.querySelector<HTMLInputElement>('input[role="combobox"]')!;
const listbox = () => document.body.querySelector<HTMLElement>('[role="listbox"]')!;
const active = () => document.body.querySelector('.mg-font-option.mg-active')?.textContent;
const open = () => act(() => trigger().click());

/** 像用户那样往搜索框里写。 */
function type(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')!.set!;
  act(() => {
    setter.call(input, value);
    input.dispatchEvent(new Event('input', { bubbles: true }));
  });
}

function press(target: HTMLElement, key: string, init: KeyboardEventInit = {}) {
  const event = new KeyboardEvent('keydown', { key, bubbles: true, cancelable: true, ...init });
  act(() => target.dispatchEvent(event));
  return event;
}

function mouseDown(target: HTMLElement) {
  const event = new MouseEvent('mousedown', { bubbles: true, cancelable: true });
  act(() => target.dispatchEvent(event));
  return event;
}

describe('字体下拉：按钮和列表', () => {
  it('按钮上是现在的字体；没选（空）的显示“自动”，没有“自动”的地方显示一个横线', () => {
    render({ value: 'Arial' });
    expect(trigger().textContent).toContain('Arial');
    expect(trigger().getAttribute('aria-label')).toBe(t.fontPicker.label);
    expect(trigger().getAttribute('aria-expanded')).toBe('false');

    renderAgain({ value: '' });
    expect(trigger().textContent).toContain(t.fontPicker.auto);
    expect(trigger().title).toBe(t.fontPicker.autoTitle);

    renderAgain({ value: '', allowAuto: false });
    expect(trigger().textContent).toContain('—');
  });

  it('值是别名（simsun）时按钮显示系统字体的族名（宋体）', () => {
    render({ value: 'simsun' });
    expect(trigger().textContent).toContain('宋体');
  });

  it('点开：先是“自动”，后面是系统字体，顺序照引擎给的；焦点在搜索框；当前的一项选中', () => {
    render({ value: 'Arial' });
    expect(options()).toHaveLength(0);
    open();
    expect(trigger().getAttribute('aria-expanded')).toBe('true');
    expect(names()).toEqual([t.fontPicker.auto, ...FAKE_FONTS.map((font) => font.family)]);
    expect(document.activeElement).toBe(search());
    expect(option('Arial').getAttribute('aria-selected')).toBe('true');
    const selected = options().filter((entry) => entry.getAttribute('aria-selected') === 'true');
    expect(selected).toHaveLength(1);
    expect(listbox().getAttribute('aria-label')).toBe(t.fontPicker.list);
    expect(search().getAttribute('aria-label')).toBe(t.fontPicker.search);
    expect(trigger().getAttribute('aria-controls')).toBe(listbox().id);
  });

  it('没有“自动”的地方（原有文字）列表里没有这一项', () => {
    render({ value: 'Arial', allowAuto: false });
    open();
    expect(names()).toEqual(FAKE_FONTS.map((font) => font.family));
  });

  it('点一款字体：交出族名，下拉关掉，焦点回到按钮；点现在这一款不交', () => {
    const { changes } = render({ value: 'Arial' });
    open();
    act(() => option('黑体').click());
    expect(changes).toEqual(['黑体']);
    expect(options()).toHaveLength(0);
    expect(document.activeElement).toBe(trigger());

    open();
    act(() => option('Arial').click());
    expect(changes).toEqual(['黑体']);
    expect(options()).toHaveLength(0);
  });

  it('选“自动”交出空字符串', () => {
    const { changes } = render({ value: 'Arial' });
    open();
    act(() => option(t.fontPicker.auto).click());
    expect(changes).toEqual(['']);
  });

  it('不许嵌入的字体置灰：悬停有说明，点它不选也不关', () => {
    const { changes } = render({ value: 'Arial' });
    open();
    const caiyun = option('华文彩云');
    expect(caiyun.getAttribute('aria-disabled')).toBe('true');
    expect(caiyun.classList.contains('mg-disabled')).toBe(true);
    expect(caiyun.title).toBe(t.fontPicker.notEmbeddable);
    expect(option('Arial').getAttribute('aria-disabled')).toBeNull();
    act(() => caiyun.click());
    expect(changes).toEqual([]);
    expect(options().length).toBeGreaterThan(0);
  });

  it('给了 onFinish（新建文字时）：选好之后调它，不再抢字体按钮的焦点', () => {
    const { changes, finishes } = render({ value: 'Arial' }, { finish: true });
    open();
    act(() => option('宋体').click());
    expect(changes).toEqual(['宋体']);
    expect(finishes).toHaveLength(1);
    expect(document.activeElement).not.toBe(trigger());
  });
});

describe('字体下拉：搜索', () => {
  it('按族名搜，也按别名搜，不分大小写', () => {
    render({ value: 'Arial' });
    open();
    type(search(), 'simhei');
    expect(names()).toEqual(['黑体']);
    type(search(), 'ARIAL');
    expect(names()).toEqual(['Arial']);
    type(search(), '雅黑');
    expect(names()).toEqual(['微软雅黑']);
    type(search(), 'new');
    expect(names()).toEqual(['Times New Roman']);
  });

  it('“自动”也能搜；搜不到时说一句没有对得上的', () => {
    render({ value: 'Arial' });
    open();
    type(search(), '自');
    expect(names()).toEqual([t.fontPicker.auto]);
    type(search(), 'zzzz');
    expect(options()).toHaveLength(0);
    expect(document.body.textContent).toContain(t.fontPicker.noMatch);
  });

  it('关掉再开，搜索框是空的', () => {
    render({ value: 'Arial' });
    open();
    type(search(), 'ari');
    press(search(), 'Escape');
    open();
    expect(search().value).toBe('');
    expect(options()).toHaveLength(FAKE_FONTS.length + 1);
  });
});

describe('字体下拉：键盘', () => {
  it('按钮上按下箭头打开；搜索框里上下箭头换一项，跳过置灰的，回车选中', () => {
    const { changes } = render({ value: '' });
    const opened = press(trigger(), 'ArrowDown');
    expect(opened.defaultPrevented).toBe(true);
    expect(options().length).toBeGreaterThan(0);
    // 一开始停在现在的一项（自动）
    expect(active()).toBe(t.fontPicker.auto);
    for (const expected of ['微软雅黑', '黑体', '宋体', 'Arial']) {
      press(search(), 'ArrowDown');
      expect(active()).toBe(expected);
    }
    press(search(), 'ArrowUp');
    expect(active()).toBe('宋体');
    press(search(), 'Enter');
    expect(changes).toEqual(['宋体']);
    expect(options()).toHaveLength(0);
  });

  it('到头了不再动；搜索之后回车选第一个能选的', () => {
    const { changes } = render({ value: '' });
    open();
    press(search(), 'ArrowUp');
    expect(active()).toBe(t.fontPicker.auto);
    // 带 e 的有微软雅黑（别名里有）、黑体、Segoe Script（置灰）……第一个能选的是微软雅黑
    type(search(), 'e');
    expect(active()).toBe('微软雅黑');
    press(search(), 'Enter');
    expect(changes).toEqual(['微软雅黑']);
  });

  it('Esc 放弃：不交，下拉关掉，焦点回到按钮', () => {
    const { changes } = render({ value: 'Arial' });
    open();
    const event = press(search(), 'Escape');
    expect(event.defaultPrevented).toBe(true);
    expect(changes).toEqual([]);
    expect(options()).toHaveLength(0);
    expect(document.activeElement).toBe(trigger());
  });

  it('点过下拉里的空白处（焦点落在下拉上）再按 Esc：照样关掉下拉，这一下不往外传', () => {
    const outside = vi.fn();
    window.addEventListener('keydown', outside);
    try {
      render({ value: 'Arial' });
      open();
      // 浏览器里点下拉里不能聚焦的地方（边上、提示字），焦点落到能聚焦的上一层：下拉本身
      const popup = document.body.querySelector<HTMLElement>('.mg-font-popup')!;
      act(() => popup.focus());
      expect(document.activeElement).toBe(popup);
      press(popup, 'Escape');
      expect(options()).toHaveLength(0);
      expect(document.activeElement).toBe(trigger());
      expect(outside).not.toHaveBeenCalled();
    } finally {
      window.removeEventListener('keydown', outside);
    }
  });

  it('下拉里的按键不传给外面的表单（表单里回车会把没写完的也提交，Esc 会关掉别的东西）', () => {
    const outside = vi.fn();
    render({ value: 'Arial' }, { around: (picker) => <div onKeyDown={outside}>{picker}</div> });
    open();
    press(search(), 'ArrowDown');
    press(search(), 'ArrowUp');
    press(search(), 'a');
    press(search(), 'Escape');
    expect(outside).not.toHaveBeenCalled();
  });

  it('输入法选字时的回车是输入法的：不选也不关', () => {
    const { changes } = render({ value: 'Arial' });
    open();
    press(search(), 'Enter', { isComposing: true });
    expect(changes).toEqual([]);
    expect(options().length).toBeGreaterThan(0);
  });

  it('Tab 把下拉关掉，焦点接着往下走', () => {
    render({ value: 'Arial' });
    open();
    press(search(), 'Tab');
    expect(options()).toHaveLength(0);
  });

  it('点下拉外面关掉，不交', () => {
    const { changes } = render({ value: 'Arial' });
    open();
    act(() => {
      document.body.dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }));
    });
    expect(options()).toHaveLength(0);
    expect(changes).toEqual([]);
  });

  it('点下拉里面不关；再点一次按钮收起', () => {
    render({ value: 'Arial' });
    open();
    act(() => {
      search().dispatchEvent(new MouseEvent('pointerdown', { bubbles: true }));
    });
    expect(options().length).toBeGreaterThan(0);
    open();
    expect(options()).toHaveLength(0);
  });
});

describe('字体下拉：几百款字体只画眼前的几行', () => {
  const many: readonly SystemFont[] = Array.from({ length: 400 }, (_, index) => ({
    family: `Font ${String(index).padStart(3, '0')}`,
    aliases: [],
    embeddable: true,
    cjk: false,
    bold: true,
    italic: true,
  }));

  it('没滚动时只有前十几行；滚下去换成后面的行；总数写在 aria-setsize 上', () => {
    render({ value: '', allowAuto: false, fonts: ready(many) });
    open();
    expect(options().length).toBeLessThan(20);
    expect(options()[0]!.textContent).toBe('Font 000');
    expect(options()[0]!.getAttribute('aria-setsize')).toBe('400');
    expect(options()[0]!.getAttribute('aria-posinset')).toBe('1');

    act(() => {
      listbox().scrollTop = 24 * 200;
      listbox().dispatchEvent(new Event('scroll', { bubbles: true }));
    });
    expect(options().length).toBeLessThan(20);
    expect(names()).toContain('Font 205');
    expect(names()).not.toContain('Font 000');
    // 列表自己在滚动不算“别处滚动”：下拉还开着
    expect(search()).not.toBeNull();
  });

  it('选中的那一项在很后面：打开时翻到眼前；键盘往下走时跟着滚', () => {
    render({ value: 'Font 300', allowAuto: false, fonts: ready(many) });
    open();
    expect(names()).toContain('Font 300');
    expect(active()).toBe('Font 300');
    for (let i = 0; i < 12; i++) press(search(), 'ArrowDown');
    expect(active()).toBe('Font 312');
    expect(names()).toContain('Font 312');
  });

  it('搜索的结果也是这样；搜到一个就一行', () => {
    render({ value: '', allowAuto: false, fonts: ready(many) });
    open();
    type(search(), 'font 39');
    expect(names()).toEqual(Array.from({ length: 10 }, (_, index) => `Font 39${index}`));
    type(search(), 'Font 123');
    expect(names()).toEqual(['Font 123']);
  });

  it('字体不多、一屏放得下，选中的在后面：打开后前面的行一行不少（浏览器不会把列表滚下去）', () => {
    // 只有 9 款加“自动”共 10 行，不满一屏：列表滚不动，前面几行不能因为“要滚到选中的”而不画
    render({ value: 'Font 008', fonts: ready(many.slice(0, 9)) });
    open();
    expect(names()).toEqual([t.fontPicker.auto, ...many.slice(0, 9).map((font) => font.family)]);
    expect(active()).toBe('Font 008');

    // 再长一点：十一行，最多只能滚出 24 像素，打开时也只滚到那里
    renderAgain({ value: 'Font 009', fonts: ready(many.slice(0, 10)) });
    open();
    expect(names()).toContain(t.fontPicker.auto);
    expect(names()).toContain('Font 009');
    expect(listbox().scrollTop).toBe(24);
  });
});

describe('字体下拉：读不到系统字体、字体不在系统里', () => {
  it('正在读：列表里只有“自动”和现在的值，并说一句正在读取', () => {
    render({ value: 'Arial', fonts: { status: 'loading', fonts: [], retry: () => undefined } });
    open();
    expect(names()).toEqual([t.fontPicker.auto, 'Arial']);
    expect(document.body.querySelector('[role="status"]')?.textContent).toBe(t.fontPicker.loading);
  });

  it('读不到：按钮旁边说读不到，列表里只有“自动”和现在的值；每次打开再问一次', () => {
    const retry = vi.fn();
    render({ value: 'Arial', fonts: { status: 'failed', fonts: [], retry } });
    expect(container!.querySelector('.mg-font-failed')?.textContent).toBe(t.fontPicker.unavailable);
    expect(trigger().title).toBe(t.fontPicker.unavailable);
    open();
    expect(retry).toHaveBeenCalledTimes(1);
    expect(names()).toEqual([t.fontPicker.auto, 'Arial']);
    expect(document.body.querySelector('[role="status"]')?.textContent).toBe(
      t.fontPicker.unavailable,
    );
  });

  it('读不到时选项栏里的窄字体框不另占一行说明，说明放在按钮的提示里', () => {
    render({
      value: 'Arial',
      compact: true,
      fonts: { status: 'failed', fonts: [], retry: () => undefined },
    });
    expect(container!.querySelector('.mg-font-failed')).toBeNull();
    expect(container!.querySelector('.mg-font-picker')?.classList.contains('mg-compact')).toBe(
      true,
    );
    expect(trigger().title).toBe(t.fontPicker.unavailable);
  });

  it('读不到时“自动”照样能选', () => {
    const { changes } = render({
      value: 'Arial',
      fonts: { status: 'failed', fonts: [], retry: () => undefined },
    });
    open();
    act(() => option(t.fontPicker.auto).click());
    expect(changes).toEqual(['']);
  });

  it('现在的字体不在系统字体里（PDF 里原有的字体名）：照原样显示，按钮标出来，列表里没有选中的', () => {
    render({ value: 'Helvetica', allowAuto: false });
    expect(trigger().textContent).toContain('Helvetica');
    expect(trigger().classList.contains('mg-font-unknown')).toBe(true);
    expect(trigger().title).toBe(t.fontPicker.notInstalled);
    open();
    expect(options().some((entry) => entry.getAttribute('aria-selected') === 'true')).toBe(false);
    expect(names()).toEqual(FAKE_FONTS.map((font) => font.family));
  });
});

describe('字体下拉：置灰、不抢新建文字编辑框的焦点', () => {
  it('置灰时点不开，悬停说原因', () => {
    render({ value: 'Arial', disabled: true, disabledReason: '这一页只能叠加内容' });
    expect(trigger().disabled).toBe(true);
    expect(trigger().title).toBe('这一页只能叠加内容');
    act(() => trigger().click());
    expect(options()).toHaveLength(0);
  });

  it('keepsTextEdit：字体框和下拉都带 data-keeps-text-edit，按下鼠标不夺走编辑框的焦点（搜索框除外）', () => {
    render({ value: 'Arial', keepsTextEdit: true });
    const picker = container!.querySelector('.mg-font-picker')!;
    expect(picker.hasAttribute('data-keeps-text-edit')).toBe(true);
    expect(mouseDown(trigger()).defaultPrevented).toBe(true);

    open();
    expect(
      document.body.querySelector('.mg-font-popup')?.hasAttribute('data-keeps-text-edit'),
    ).toBe(true);
    expect(mouseDown(search()).defaultPrevented).toBe(false);
  });

  it('不是新建文字用的：什么标记也不加，点击要让编辑框先交掉写的字', () => {
    render({ value: 'Arial' });
    const picker = container!.querySelector('.mg-font-picker')!;
    expect(picker.hasAttribute('data-keeps-text-edit')).toBe(false);
    expect(mouseDown(trigger()).defaultPrevented).toBe(false);
    open();
    expect(
      document.body.querySelector('.mg-font-popup')?.hasAttribute('data-keeps-text-edit'),
    ).toBe(false);
  });

  it('无障碍名称可以换', () => {
    render({ value: 'Arial', label: '标签字体' });
    expect(trigger().getAttribute('aria-label')).toBe('标签字体');
  });
});

describe('系统字体列表 useSystemFonts', () => {
  function Probe() {
    const fonts = useSystemFonts();
    return (
      <div>
        <output>{`${fonts.status}:${fonts.fonts.map((font) => font.family).join(',')}`}</output>
        <button type="button" onClick={fonts.retry}>
          重试
        </button>
        <button type="button" onClick={() => fonts.preview?.('MagPDF 楷体')}>
          装
        </button>
      </div>
    );
  }

  function bareEditor(listFonts?: () => Promise<readonly SystemFont[]>): DocumentEditor {
    return {
      transformObjects: () => undefined,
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
      ...(listFonts ? { listFonts } : {}),
    };
  }

  async function mount(editor: DocumentEditor | undefined) {
    editorStore.getState().openDocument({
      id: 'fonts-doc',
      name: '测试.pdf',
      dirty: false,
      version: 0,
      pages: [{ index: 0, width: 600, height: 800, objects: [] }],
    });
    const host: EditorHost = {
      openDocument: () => Promise.resolve(),
      tileProvider: () => undefined,
      documentEditor: () => editor,
      onNotice: () => () => undefined,
    };
    container = document.createElement('div');
    document.body.append(container);
    root = createRoot(container);
    await act(async () =>
      root!.render(
        <EditorHostContext.Provider value={host}>
          <Probe />
        </EditorHostContext.Provider>,
      ),
    );
  }
  const status = () => container!.querySelector('output')!.textContent;
  const mockNames = MOCK_FONTS.map((font) => font.family).join(',');
  afterEach(() => editorStore.getState().closeDocument('fonts-doc'));

  it('引擎打开的文档：读到了就是引擎给的列表，只问一次', async () => {
    const listFonts = vi.fn(() => Promise.resolve(FAKE_FONTS));
    await mount(bareEditor(listFonts));
    expect(status()).toBe(`ready:${FAKE_FONTS.map((font) => font.family).join(',')}`);
    expect(listFonts).toHaveBeenCalledTimes(1);
  });

  it('读不到：状态是 failed，列表是空的，错误写进控制台；点重试再问一次，这回读到了', async () => {
    const error = vi.spyOn(console, 'error').mockImplementation(() => undefined);
    const listFonts = vi
      .fn<() => Promise<readonly SystemFont[]>>()
      .mockRejectedValueOnce({ code: 2005, message: '读不到' })
      .mockResolvedValue(FAKE_FONTS);
    await mount(bareEditor(listFonts));
    expect(status()).toBe('failed:');
    expect(error).toHaveBeenCalledTimes(1);
    expect(listFonts).toHaveBeenCalledTimes(1);

    await act(async () => container!.querySelector('button')!.click());
    expect(listFonts).toHaveBeenCalledTimes(2);
    expect(status().startsWith('ready:')).toBe(true);
  });

  it('内置字体要用自己的字样时向修改入口要（用常规体）', async () => {
    const use = vi.fn(() => Promise.resolve(null));
    const listFonts = () => Promise.resolve(FAKE_FONTS_WITH_BUILTIN);
    await mount({ ...bareEditor(listFonts), useBuiltinFont: use });
    act(() => [...container!.querySelectorAll('button')][1]!.click());
    expect(use).toHaveBeenCalledWith('MagPDF 楷体', false);
  });

  it('模拟文档（修改入口不会问字体）：用写死的小列表', async () => {
    await mount(bareEditor());
    expect(status()).toBe(`ready:${mockNames}`);
  });

  it('没有修改入口：也用写死的小列表', async () => {
    await mount(undefined);
    expect(status()).toBe(`ready:${mockNames}`);
  });
});

describe('字体下拉：内置字体', () => {
  const builtinFonts = (preview?: (family: string) => void): SystemFonts => ({
    ...ready(FAKE_FONTS_WITH_BUILTIN),
    ...(preview ? { preview } : {}),
  });
  /** 一行的字体名（内置字体的行右边还有“内置”两个字） */
  const nameOf = (entry: Element) =>
    entry.querySelector('.mg-font-option-name')?.textContent ?? entry.textContent;
  const optionNames = () => options().map(nameOf);
  const row = (name: string) => options().find((entry) => nameOf(entry) === name)!;

  it('顺序照引擎给的；内置字体的行右边标“内置”、读屏读得出、悬停有说明，名字用它自己的字样', () => {
    render({ fonts: builtinFonts(), allowAuto: false });
    open();
    expect(optionNames()).toEqual(FAKE_FONTS_WITH_BUILTIN.map((font) => font.family));
    const kai = row('MagPDF 楷体');
    expect(kai.querySelector('.mg-font-builtin')!.textContent).toBe(t.fontPicker.builtin);
    expect(kai.getAttribute('aria-label')).toBe(`MagPDF 楷体，${t.fontPicker.builtin}`);
    expect(kai.title).toBe(t.fontPicker.builtinTitle);
    const name = kai.querySelector<HTMLElement>('.mg-font-option-name')!;
    expect(name.style.fontFamily).toContain('MagPDF 楷体');
    // 系统字体的行和以前一样：只有名字，用界面字体
    const song = row('宋体');
    expect(song.querySelector('.mg-font-builtin')).toBeNull();
    expect(song.textContent).toBe('宋体');
    expect(song.hasAttribute('aria-label')).toBe(false);
    expect(song.hasAttribute('title')).toBe(false);
    expect(song.style.fontFamily).toBe('');
  });

  it('按钮上只写名字（值是别名也一样），列表里那一行选中', () => {
    render({ value: 'MagPDF Kai', fonts: builtinFonts() });
    expect(trigger().textContent).toContain('MagPDF 楷体');
    expect(trigger().textContent).not.toContain(t.fontPicker.builtin);
    open();
    expect(row('MagPDF 楷体').getAttribute('aria-selected')).toBe('true');
  });

  it('搜“内置”列出全部内置字体（名字里没有这两个字）；族名、别名照样能搜', () => {
    render({ fonts: builtinFonts(), allowAuto: false });
    open();
    type(search(), '内置');
    expect(optionNames()).toEqual(FAKE_BUILTIN_FONTS.map((font) => font.family));
    type(search(), 'zhuque');
    expect(optionNames()).toEqual(['朱雀仿宋（预览测试版）']);
    type(search(), '黑');
    expect(optionNames()).toEqual(['微软雅黑', '黑体', 'MagPDF 黑体']);
  });

  it('看得见的内置字体才装：没打开不装，滚到哪里装到哪里', () => {
    const preview = vi.fn();
    const plain: readonly SystemFont[] = Array.from({ length: 40 }, (_, index) => ({
      family: `Font ${index}`,
      aliases: [],
      embeddable: true,
      cjk: false,
      bold: false,
      italic: false,
    }));
    const fonts: SystemFonts = { ...ready([...plain, ...FAKE_BUILTIN_FONTS]), preview };
    render({ fonts, allowAuto: false });
    expect(preview).not.toHaveBeenCalled();
    open();
    expect(preview).not.toHaveBeenCalled();
    act(() => {
      listbox().scrollTop = 24 * 40;
      listbox().dispatchEvent(new Event('scroll', { bubbles: true }));
    });
    expect(preview.mock.calls.map(([family]) => family as string)).toEqual(
      FAKE_BUILTIN_FONTS.map((font) => font.family),
    );
  });
});
