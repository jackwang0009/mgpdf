/**
 * 单行编辑框改原有文字时的“字体已替换”提示（《交互设计》3.2）：停手以后问一次引擎改上去会怎样。换字体的字下面
 * 画橙色点状下划线（输入框自己画不了，画在叠在它后面的同字体、同位置的一层上），框下面（放不下时上面）一行
 * 提示；改不了时提示写原因。提示和那一层都不抢焦点、不挡鼠标。
 */
import type { TextCheck } from '../document/documentEditor';
import { substitutedSentence } from '../document/textStyle';

/** 停手这么久（毫秒）问一次。 */
export const CHECK_DELAY = 200;

/** 提示行和编辑框隔开多少（px）。 */
const GAP = 4;

/** 这些事之后输入框可能横着滚了：镜像层跟着滚。 */
const SCROLL_EVENTS = ['scroll', 'keydown', 'keyup', 'mousemove', 'mouseup', 'select', 'focus'];

export class TextCheckHint {
  private readonly note = document.createElement('div');
  private readonly mirror = document.createElement('div');
  private timer: ReturnType<typeof setTimeout> | undefined;
  /** 最后一次问的序号：字又改了、框关了，之前问的结果都不要了 */
  private asked = 0;
  private result: TextCheck | null = null;
  private composing = false;
  private area = { width: 0, height: 0 };

  constructor(
    host: HTMLElement,
    private readonly input: HTMLInputElement,
    private readonly original: string,
    private readonly check: (text: string) => Promise<TextCheck | null>,
  ) {
    this.note.className = 'mg-canvas-text-hint';
    this.note.setAttribute('role', 'status');
    this.mirror.className = 'mg-canvas-text-mirror';
    this.mirror.setAttribute('aria-hidden', 'true');
    input.classList.add('mg-canvas-text-checked');
    // 放在输入框前面：画在它后面
    host.insertBefore(this.mirror, input);
    host.append(this.note);
    input.addEventListener('input', this.onInput);
    input.addEventListener('compositionstart', this.onCompositionStart);
    input.addEventListener('compositionend', this.onCompositionEnd);
    for (const type of SCROLL_EVENTS) input.addEventListener(type, this.follow);
  }

  /** 输入框挪了、大小变了（滚动、缩放）：镜像层和提示行跟着。`area` 是画布的大小。 */
  place(area: { readonly width: number; readonly height: number }): void {
    this.area = { width: area.width, height: area.height };
    const { left, top, width, height, fontSize, fontFamily, fontWeight } = this.input.style;
    Object.assign(this.mirror.style, {
      left,
      top,
      width,
      height,
      fontSize,
      fontFamily,
      fontWeight,
    });
    this.mirror.style.lineHeight = Math.max(0, parseFloat(height) - 2) + 'px';
    this.placeNote();
    this.follow();
  }

  destroy(): void {
    this.asked += 1;
    clearTimeout(this.timer);
    this.note.remove();
    this.mirror.remove();
  }

  private readonly onCompositionStart = () => {
    this.composing = true;
    this.asked += 1;
    clearTimeout(this.timer);
  };

  private readonly onCompositionEnd = () => {
    this.composing = false;
    this.schedule();
  };

  private readonly onInput = () => {
    // 换字体的字照上一次的结果先画着：位置跟着现在的字
    this.underline();
    // 输入法还在选字：选完了再问
    if (!this.composing) this.schedule();
  };

  private schedule(): void {
    this.asked += 1;
    clearTimeout(this.timer);
    const text = this.input.value;
    // 没改、清空了：提交时什么也不会换
    if (text === '' || text === this.original) {
      this.show(null);
      return;
    }
    const asked = this.asked;
    this.timer = setTimeout(() => {
      this.check(text).then(
        (result) => {
          if (asked === this.asked) this.show(result);
        },
        () => {
          if (asked === this.asked) this.show(null);
        },
      );
    }, CHECK_DELAY);
  }

  private show(result: TextCheck | null): void {
    this.result = result;
    const blocked = result?.blocked;
    this.note.textContent =
      blocked ?? (result?.substituted ? substitutedSentence(result.substituted, result.font) : '');
    this.note.classList.toggle('is-blocked', blocked !== undefined);
    this.underline();
    this.placeNote();
  }

  private underline(): void {
    const result = this.result;
    const missing = new Set(result && result.blocked === undefined ? result.substituted : '');
    const runs: { text: string; missing: boolean }[] = [];
    for (const char of this.input.value) {
      const is = missing.has(char);
      const last = runs.at(-1);
      if (last && last.missing === is) last.text += char;
      else runs.push({ text: char, missing: is });
    }
    this.mirror.replaceChildren(
      ...runs.map((run) => {
        if (!run.missing) return document.createTextNode(run.text);
        const span = document.createElement('span');
        span.className = 'mg-canvas-text-missing';
        span.textContent = run.text;
        return span;
      }),
    );
    this.follow();
  }

  private placeNote(): void {
    const { left, top, height } = this.input.style;
    const note = this.note;
    const boxTop = parseFloat(top) || 0;
    const below = boxTop + (parseFloat(height) || 0) + GAP;
    const above = boxTop - GAP - note.offsetHeight;
    const fits = below + note.offsetHeight <= this.area.height || above < 0;
    note.style.top = (fits ? below : above) + 'px';
    const max = Math.max(0, this.area.width - note.offsetWidth);
    note.style.left = Math.min(Math.max(0, parseFloat(left) || 0), max) + 'px';
  }

  private readonly follow = () => {
    const sync = () => {
      this.mirror.scrollLeft = this.input.scrollLeft;
    };
    sync();
    // 按键以后浏览器才滚到光标处
    requestAnimationFrame(sync);
  };
}
