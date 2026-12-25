/**
 * 多行原位编辑框（文字工具新建文字、改“文本”组件）的 DOM 部分：一个盖在页面上的 `<textarea>`，
 * 按内容长大、不出滚动条；平常不换行，有框的文本和框一样宽、自动换行。再配一个看不见的同字体的量具，量字宽、
 * 换行后的高和第一行的基线。放在哪里、什么时候提交是控制器的事（`canvasController.ts`）。
 *
 * 有框又有首行缩进时换成只收纯文字的可编辑 `<div>`：`<textarea>` 里 `text-indent` 只缩进最前面一行
 * （Chromium 不把 `each-line` 传到它里面排字的那一层），缩进不了每一段。没有框时一行就是一段，整个文字区往右
 * 让出缩进那么宽，`<textarea>` 就够。
 */

/** 编辑框的字体：英文走 Arial（和引擎里的 Helvetica 字宽一样），中文落到后面的黑体、雅黑。 */
export const TEXT_BOX_FONT =
  'Arial, Helvetica, "Liberation Sans", SimHei, "Microsoft YaHei", sans-serif';

/** 框的边框和左右内边距（px）：文字从框左缘往里 `TEXT_BOX_INSET` 的地方起笔。 */
export const TEXT_BOX_BORDER = 1;
const PADDING = 3;
export const TEXT_BOX_INSET = TEXT_BOX_BORDER + PADDING;
/** 最长一行的右边给光标留的富余（px） */
const CARET_ROOM = 2;
/** 框里什么也没写时，字的那块地方至少有这么宽（字号的倍数） */
const MIN_CONTENT_EM = 2;
/** 零宽空格：空行放一个，量的时候空行也占一行 */
const ZERO_WIDTH_SPACE = '​';

/**
 * 引擎生成的“文本”组件，框顶在第一行基线之上多少个字号：全是 ASCII 的行用 Helvetica，框顶取大写字母的高
 * （`text_component.rs` 的 `MIN_ASCENT`，0.72）；有中文的行用黑体，字形顶比它高，Windows 自带的黑体里常用汉字
 * 的字形顶在 0.77–0.83 之间，取 0.82（量过 `simhei.ttf`）。新建文字要靠它把框的左上角放到让第一行基线对上
 * 编辑框的地方，中文行的这个数是估的，最多差 0.05 个字号。
 */
export const ENGINE_ASCENT_LATIN = 0.72;
export const ENGINE_ASCENT_CJK = 0.82;

/** 这段内容生成的“文本”组件，框顶在第一行基线之上多少个字号。第一行是空白的按 ASCII 算（引擎也一样）。 */
export function engineAscentEm(content: string): number {
  const first = content.replace(/\r\n?/g, '\n').split('\n')[0]!;
  const hasWide = [...first].some((ch) => ch.charCodeAt(0) > 0x7f);
  return hasWide && first.trim() !== '' ? ENGINE_ASCENT_CJK : ENGINE_ASCENT_LATIN;
}

/** Arial 的上升、下降（占字号的比例，hhea：1854、434，每 em 2048）。 */
const ARIAL_ASCENT = 1854 / 2048;
const ARIAL_DESCENT = 434 / 2048;

/**
 * 第一行基线离行框顶多远（CSS px），用 Arial 的度量按 Chromium 的算法估：上升、下降各取整，行高减掉两者之和的
 * 一半（向下取整）加在上面。在 Edge（WebView2）里按 8 到 64 px 的 12 个字号量过，一个不差。
 * 没有版面的环境（单元测试的 jsdom）用它；真的浏览器里直接量。
 */
export function estimateBaselineOffset(fontPx: number, linePx: number): number {
  const ascent = Math.round(ARIAL_ASCENT * fontPx);
  const descent = Math.round(ARIAL_DESCENT * fontPx);
  return Math.floor((linePx - (ascent + descent)) / 2) + ascent;
}

/** 没有版面时估一行字有多宽：ASCII 字符 0.55 em，别的 1 em。 */
function estimateWidth(line: string, fontPx: number): number {
  let em = 0;
  for (const ch of line) em += ch.charCodeAt(0) < 0x80 ? 0.55 : 1;
  return em * fontPx;
}

/**
 * 可编辑 `<div>` 里写的字。结尾的换行浏览器画不出空行，会补一个占位的换行（或者 `<br>`），读的时候去掉一个。
 * jsdom 没有 `innerText`。
 */
function richText(element: HTMLElement): string {
  const rendered = (element as { innerText?: string }).innerText ?? element.textContent ?? '';
  return rendered.replace(/\n$/, '');
}

/** 文字里第 `offset` 个字在 `element` 的哪个文字节点的哪个位置。 */
function textPosition(element: HTMLElement, offset: number): [Node, number] {
  const walker = document.createTreeWalker(element, NodeFilter.SHOW_TEXT);
  let before = 0;
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const length = node.textContent?.length ?? 0;
    if (offset <= before + length) return [node, offset - before];
    before += length;
  }
  return [element, element.childNodes.length];
}

export interface TextBoxFormat {
  /** 字号（CSS px） */
  readonly fontPx: number;
  /** 行高（CSS px） */
  readonly linePx: number;
  readonly align: 'left' | 'center' | 'right';
  /** 选的字体的族名；不给或者是空的（“自动”）用 {@link TEXT_BOX_FONT} */
  readonly family?: string;
  readonly bold?: boolean;
  readonly italic?: boolean;
  /** 文字的颜色，`#rrggbb`；不给用界面的文字颜色 */
  readonly color?: string;
  /** 字距（CSS px）：浏览器加在每个字后面，一行最后一个字后面也加 */
  readonly trackingPx?: number;
  /** 首行缩进（CSS px）：手动换行分出来的每一段的第一行右移 */
  readonly indentPx?: number;
}

/** 编辑框里 `font-family` 怎么写：选了字体的话它排第一，后面是现在的后备字体（那款字体没有的字落到后备上）。 */
export function boxFontFamily(family: string | undefined): string {
  return family ? `${JSON.stringify(family)}, ${TEXT_BOX_FONT}` : TEXT_BOX_FONT;
}

/** 这个颜色算深色：深色的字放在界面深色的输入框底上看不清，编辑框换成白底（和页面一样）。 */
export function isDarkColor(color: string): boolean {
  const match = /^#([0-9a-f]{2})([0-9a-f]{2})([0-9a-f]{2})$/i.exec(color);
  if (!match) return false;
  const channel = (index: number) => parseInt(match[index]!, 16);
  return (0.2126 * channel(1) + 0.7152 * channel(2) + 0.0722 * channel(3)) / 255 < 0.5;
}

type BoxElement = HTMLTextAreaElement | HTMLDivElement;

export class TextBoxField {
  private current: BoxElement;
  private readonly probe: HTMLDivElement;
  private format: TextBoxFormat = { fontPx: 16, linePx: 19.2, align: 'left' };
  /** 量过的基线偏移，按字体、字号和行高记着；每次移动编辑框都量一遍太费事 */
  private readonly baselines = new Map<string, number>();
  /** 有框的文本：文字区固定这么宽（CSS px），自动换行；null 是不换行、按内容定宽 */
  private readonly wrapped: boolean;
  private readonly label: string;
  /** 挂在编辑框上的监听：换成另一种元素时跟着挂过去 */
  private readonly listeners: { readonly type: string; readonly listener: EventListener }[] = [];
  /** 换元素时编辑框没有焦点：光标记在这里，下次拿回焦点时放回去 */
  private pendingSelection: readonly [number, number] | null = null;

  constructor(container: HTMLElement, label: string, value: string, wrapped = false) {
    this.wrapped = wrapped;
    this.label = label;
    this.current = this.createArea(value);
    this.probe = document.createElement('div');
    this.probe.className = 'mg-canvas-text-probe';
    this.probe.setAttribute('aria-hidden', 'true');
    this.probe.style.fontFamily = TEXT_BOX_FONT;
    container.append(this.current, this.probe);
  }

  /** 现在用来写字的元素。 */
  get element(): HTMLElement {
    return this.current;
  }

  /** 给编辑框挂监听（换成另一种元素时跟着挂过去）。 */
  listen<K extends keyof HTMLElementEventMap>(
    type: K,
    listener: (event: HTMLElementEventMap[K]) => void,
  ): void {
    const handler = listener as EventListener;
    this.current.addEventListener(type, handler);
    this.listeners.push({ type, listener: handler });
  }

  /** 框里现在的文字，换行统一成 `\n`。 */
  get value(): string {
    const element = this.current;
    const text = element instanceof HTMLTextAreaElement ? element.value : richText(element);
    return text.replace(/\r\n?/g, '\n');
  }

  /** 字体、粗体斜体、字号、行高、对齐、颜色、字距、缩进。换了之后要再 `fit`。 */
  setFormat(format: TextBoxFormat): void {
    this.format = format;
    const rich = this.wrapped && (format.indentPx ?? 0) > 0;
    if (rich === this.current instanceof HTMLTextAreaElement) this.swap(rich);
    const family = boxFontFamily(format.family);
    for (const target of [this.current, this.probe]) {
      target.style.fontFamily = family;
      target.style.fontWeight = format.bold ? 'bold' : 'normal';
      target.style.fontStyle = format.italic ? 'italic' : 'normal';
      target.style.fontSize = `${format.fontPx}px`;
      target.style.lineHeight = `${format.linePx}px`;
      target.style.letterSpacing = format.trackingPx ? `${format.trackingPx}px` : '';
      // 有框的缩进每一段的第一行；没有框的靠左内边距让出来（见 `fit`）
      target.style.textIndent = rich ? `${format.indentPx}px each-line` : '';
    }
    this.current.style.textAlign = format.align;
    this.current.style.color = format.color ?? '';
    this.current.classList.toggle(
      'mg-canvas-text-paper',
      format.color !== undefined && isDarkColor(format.color),
    );
  }

  /**
   * 页面上新装了字体（内置字体的文件到了）：按后备字体量过的基线作废，下次重新量。之后要再摆一遍编辑框。
   * 只清量过的数，不动框里的字、光标和正在选字的输入法。
   */
  fontsChanged(): void {
    this.baselines.clear();
  }

  /** 第一行的基线离框里文字区顶（边框之内）多少 CSS px。 */
  get baselineOffset(): number {
    const { fontPx, linePx, family, bold, italic } = this.format;
    const key = `${fontPx}|${linePx}|${family ?? ''}|${bold ? 'b' : ''}${italic ? 'i' : ''}`;
    const known = this.baselines.get(key);
    if (known !== undefined) return known;
    this.probe.textContent = 'H';
    const marker = document.createElement('span');
    marker.style.cssText = 'display:inline-block;width:0;height:0';
    this.probe.append(marker);
    const line = this.probe.getBoundingClientRect();
    const measured = marker.getBoundingClientRect().bottom - line.top;
    this.probe.replaceChildren();
    // 行高对得上才说明真的排过版（jsdom 里量出来都是 0，别的测试把 getBoundingClientRect 整个换了的话是别的值）
    const laidOut = Math.abs(line.height - linePx) <= 1 && measured > 0 && measured <= linePx * 2;
    const offset = laidOut ? measured : estimateBaselineOffset(fontPx, linePx);
    if (this.baselines.size > 64) this.baselines.clear();
    this.baselines.set(key, offset);
    return offset;
  }

  /**
   * 有框的文本：换行由浏览器做，换行、对齐和框一样宽（`width`，CSS px）时引擎排出来的一样；高是换行后的高，至少
   * 盖住框（`minHeight`，限高的框、原来的字）。浏览器给每个字后面都加字距（一行最后一个字后面也加），引擎最后
   * 一个字后面不加：文字区宽出一个字距。
   */
  fitWrapped(width: number, minHeight: number): void {
    const tracking = this.format.trackingPx ?? 0;
    const content = Math.max(1, width + tracking);
    const right = Math.max(0, PADDING - tracking);
    const style = this.current.style;
    style.paddingRight = tracking === 0 ? '' : `${right}px`;
    style.width = `${content + PADDING + right + 2 * TEXT_BOX_BORDER}px`;
    style.height = `${Math.max(this.wrappedHeight(content), minHeight) + 2 * TEXT_BOX_BORDER}px`;
    this.current.scrollTop = 0;
    this.current.scrollLeft = 0;
  }

  /**
   * 按内容调框的大小：高是行数乘行高，宽是最长一行的宽（空的时候也留一点），最宽到 `maxWidth`。
   * `cover` 是文字区（边框和内边距之内）至少要有多大：改已有的组件时原来的字还画在下面，框缩得比它小，
   * 内容删短以后原来的字就会从框边上露出来。
   * 内边距靠左留 3 px（首行缩进时再加缩进：没有框时一行就是一段，每一行都缩进），靠右多留一点给光标；这样
   * 居中、靠右对齐时，字在最长一行的宽度里对齐，和引擎生成的一样。负字距时最后一个字伸出去一点，右边多留出来。
   */
  fit(maxWidth: number, cover?: { readonly width: number; readonly height: number }): void {
    const { fontPx, linePx } = this.format;
    const tracking = this.format.trackingPx ?? 0;
    const indent = this.format.indentPx ?? 0;
    const lines = this.value.split('\n');
    // 原来外框的宽是引擎按最后一个字后面没有字距、缩进算在里面量的
    const content = Math.max(
      this.widest(lines),
      fontPx * MIN_CONTENT_EM,
      cover ? cover.width - indent + tracking : 0,
    );
    const overhang = Math.max(0, -tracking);
    const chrome = 2 * TEXT_BOX_BORDER + 2 * PADDING + CARET_ROOM + indent + overhang;
    const width = Math.max(chrome + fontPx, Math.min(content + chrome, maxWidth));
    const style = this.current.style;
    style.paddingLeft = indent > 0 ? `${PADDING + indent}px` : '';
    style.paddingRight = `${PADDING + CARET_ROOM + overhang}px`;
    style.width = `${width}px`;
    style.height = `${Math.max(lines.length * linePx, cover?.height ?? 0) + 2 * TEXT_BOX_BORDER}px`;
    // 框撑大之前浏览器为了让光标露出来，可能已经把里面的字滚走了；撑大之后滚回去
    this.current.scrollTop = 0;
    if (content + chrome <= maxWidth) this.current.scrollLeft = 0;
  }

  moveTo(left: number, top: number): void {
    this.current.style.left = `${left}px`;
    this.current.style.top = `${top}px`;
  }

  /** 聚焦。`atEnd` 为真时光标放在最后（刚打开时）；否则光标留在原来的地方。 */
  focus(atEnd = true): void {
    const pending = this.pendingSelection;
    this.current.focus({ preventScroll: true });
    if (atEnd) {
      const end =
        this.current instanceof HTMLTextAreaElement ? this.current.value.length : this.value.length;
      this.select([end, end]);
    } else if (pending) {
      this.select(pending);
    }
    this.pendingSelection = null;
  }

  destroy(): void {
    this.current.remove();
    this.probe.remove();
  }

  private className(): string {
    return `mg-canvas-text-edit mg-canvas-text-box${this.wrapped ? ' mg-canvas-text-wrap' : ''}`;
  }

  private createArea(value: string): HTMLTextAreaElement {
    const area = document.createElement('textarea');
    area.className = this.className();
    area.setAttribute('aria-label', this.label);
    area.setAttribute('wrap', this.wrapped ? 'soft' : 'off');
    area.spellcheck = false;
    area.rows = 1;
    area.value = value;
    area.style.fontFamily = TEXT_BOX_FONT;
    return area;
  }

  private createRich(value: string): HTMLDivElement {
    const rich = document.createElement('div');
    rich.className = this.className();
    rich.setAttribute('role', 'textbox');
    rich.setAttribute('aria-multiline', 'true');
    rich.setAttribute('aria-label', this.label);
    rich.setAttribute('contenteditable', 'plaintext-only');
    rich.setAttribute('spellcheck', 'false');
    rich.tabIndex = 0;
    // 结尾是换行时补一个占位的换行，空的那一行才画得出来（读的时候去掉）
    rich.textContent = value.endsWith('\n') ? `${value}\n` : value;
    rich.style.fontFamily = TEXT_BOX_FONT;
    // 用户自己点进来、放了光标：记着的光标不要了
    rich.addEventListener('focus', () => (this.pendingSelection = null));
    return rich;
  }

  /** 换一种编辑元素：字、光标、出错标记和监听都带过去。 */
  private swap(rich: boolean): void {
    const old = this.current;
    const value = this.value;
    const selection = this.selection();
    const focused = document.activeElement === old;
    // 先摘监听再拿走：拿走有焦点的元素会失焦，不能当成“点到外面”交掉
    for (const { type, listener } of this.listeners) old.removeEventListener(type, listener);
    const next = rich ? this.createRich(value) : this.createArea(value);
    for (const name of ['aria-invalid', 'title']) {
      const attribute = old.getAttribute(name);
      if (attribute !== null) next.setAttribute(name, attribute);
    }
    old.replaceWith(next);
    this.current = next;
    for (const { type, listener } of this.listeners) next.addEventListener(type, listener);
    if (focused) {
      next.focus({ preventScroll: true });
      this.select(selection);
    } else if (next instanceof HTMLTextAreaElement) {
      this.select(selection);
    } else {
      // 在没有焦点的可编辑元素里放光标，浏览器会把焦点抢过去（正在面板里写缩进）：等拿回焦点时再放
      this.pendingSelection = selection;
    }
  }

  /** 现在的光标（选区）从第几个字到第几个字。 */
  private selection(): readonly [number, number] {
    const element = this.current;
    if (element instanceof HTMLTextAreaElement) {
      return [element.selectionStart, element.selectionEnd];
    }
    if (this.pendingSelection) return this.pendingSelection;
    const length = this.value.length;
    const selection = window.getSelection();
    const { anchorNode, focusNode } = selection ?? {};
    if (!selection || !anchorNode || !focusNode) return [length, length];
    if (!element.contains(anchorNode) || !element.contains(focusNode)) return [length, length];
    const offset = (node: Node, at: number) => {
      const range = document.createRange();
      range.setStart(element, 0);
      range.setEnd(node, at);
      return range.toString().length;
    };
    const anchor = offset(anchorNode, selection.anchorOffset);
    const focus = offset(focusNode, selection.focusOffset);
    return [Math.min(anchor, focus), Math.max(anchor, focus)];
  }

  private select([start, end]: readonly [number, number]): void {
    const element = this.current;
    if (element instanceof HTMLTextAreaElement) {
      element.setSelectionRange(start, end);
      return;
    }
    const selection = window.getSelection();
    if (!selection) return;
    const range = document.createRange();
    range.setStart(...textPosition(element, start));
    range.setEnd(...textPosition(element, end));
    selection.removeAllRanges();
    selection.addRange(range);
  }

  /** 按 `width` 换行之后有多高（CSS px）。 */
  private wrappedHeight(width: number): number {
    const { linePx, fontPx } = this.format;
    const lines = this.value.split('\n');
    const probe = this.probe.style;
    probe.width = `${width}px`;
    this.probe.classList.add('mg-canvas-text-wrap');
    this.probe.textContent = lines
      .map((line) => (line === '' ? ZERO_WIDTH_SPACE : line))
      .join('\n');
    const height = this.probe.getBoundingClientRect().height;
    probe.width = '';
    this.probe.classList.remove('mg-canvas-text-wrap');
    this.probe.textContent = '';
    // 量得出才用（jsdom 里量出来是 0）
    if (height >= linePx - 1) return height;
    const indent = this.format.indentPx ?? 0;
    return lines.reduce(
      (sum, line) =>
        sum + Math.max(1, Math.ceil((this.estimateLine(line, fontPx) + indent) / width)) * linePx,
      0,
    );
  }

  /** 最长一行的宽（CSS px），不含缩进。 */
  private widest(lines: readonly string[]): number {
    const { fontPx, linePx } = this.format;
    this.probe.textContent = lines
      .map((line) => (line === '' ? ZERO_WIDTH_SPACE : line))
      .join('\n');
    const box = this.probe.getBoundingClientRect();
    // 行数乘行高对得上才说明真的排过版
    if (Math.abs(box.height - lines.length * linePx) <= 1 && box.width > 0) return box.width;
    return lines.reduce((widest, line) => Math.max(widest, this.estimateLine(line, fontPx)), 0);
  }

  /** 没有版面时估一行的宽，每个字后面加字距。 */
  private estimateLine(line: string, fontPx: number): number {
    return estimateWidth(line, fontPx) + [...line].length * (this.format.trackingPx ?? 0);
  }
}
