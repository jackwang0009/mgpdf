import { Icon } from '@magpdf/ui';
import { useEffect, useId, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent } from 'react';
import { createPortal } from 'react-dom';
import { findSystemFont, searchFonts } from '../document/fontMatch';
import { t } from '../i18n';
import { keepsTextEditProps } from './keepsTextEdit';
import type { SystemFonts } from './useSystemFonts';

/** 下拉里一行的高度（CSS 像素）和一屏看到几行。行高固定，虚拟列表按它算哪些行在眼前。 */
const ROW_HEIGHT = 24;
const VISIBLE_ROWS = 10;
/** 眼前之外上下各多画几行，滚动时不露白 */
const OVERSCAN = 3;
/** 列表至少这么宽（CSS 像素）：选项栏里的字体框窄，列表不跟着窄 */
const MIN_POPUP_WIDTH = 220;
/** 下拉的最大高度：搜索框加一屏的行。下面放不下就放到按钮上面 */
const POPUP_MAX_HEIGHT = VISIBLE_ROWS * ROW_HEIGHT + 40;

/** 列表里的一行：“自动”、一款系统字体，或者读不到系统字体时的“现在的值”。 */
interface Row {
  readonly key: string;
  /** 选中它交出去的族名；空字符串是“自动” */
  readonly value: string;
  readonly label: string;
  /** 不许嵌入的字体：置灰，不能选 */
  readonly disabled: boolean;
  /** 随程序带的字体：名字用它自己的字样，右边标“内置” */
  readonly builtin?: boolean;
  readonly title: string | undefined;
}

export interface FontPickerProps {
  /** 按钮的 `id`（属性面板里的标签指着它） */
  readonly id?: string;
  /** 现在的字体：族名（空字符串是“自动”），原有文字对不上系统字体时是 PDF 里的字体名 */
  readonly value: string;
  readonly fonts: SystemFonts;
  /** 有“自动”这一项：文本组件、新建文字有，原有文字没有 */
  readonly allowAuto: boolean;
  readonly disabled?: boolean;
  /** 置灰时说明为什么，放在按钮的提示里 */
  readonly disabledReason?: string;
  /** 窄的字体框（选项栏里） */
  readonly compact?: boolean;
  /**
   * 新建文字的编辑框开着时也要用：点字体框、下拉里的东西不算点到编辑框外面（`data-keeps-text-edit`），
   * 打了一半的字不会被提交。
   */
  readonly keepsTextEdit?: boolean;
  /** 选好或者放弃、关掉下拉之后调用（新建文字时把焦点还给编辑框）；不给的话焦点回到字体框 */
  readonly onFinish?: () => void;
  /** 无障碍名称，缺省是“字体” */
  readonly label?: string;
  readonly onChange: (family: string) => void;
}

/** 名字里含不含搜索的字，不分大小写。 */
function matches(name: string, query: string): boolean {
  return name.toLowerCase().includes(query.toLowerCase());
}

/**
 * 字体下拉：按钮上显示现在的字体，点开是搜索框加系统字体列表。列表是引擎排好的顺序（有汉字的系统字体、内置字体、
 * 别的系统字体，不再排），几百项也只画眼前的几行；按族名和别名搜索，不分大小写。每一项用界面字体显示名字（不用它
 * 自己的字体，几百款一起加载会卡），只有随程序带的几款内置字体例外：浏览器按名字找不到它们，看得见时装进页面，
 * 用自己的字样显示，右边标“内置”，搜“内置”也列出它们。许可不允许嵌入的置灰、不能选。最上面可以有一项“自动”
 * （文本组件用，空字符串）。读不到系统字体时列表里只有“自动”和现在的值，旁边提示一句。
 *
 * 键盘：按钮上回车、空格、上下键打开；搜索框里上下键换一项（跳过置灰的），回车选中，Esc 关掉。
 */
export function FontPicker({
  id,
  value,
  fonts,
  allowAuto,
  disabled = false,
  disabledReason,
  compact = false,
  keepsTextEdit = false,
  onFinish,
  label = t.fontPicker.label,
  onChange,
}: FontPickerProps) {
  const baseId = useId();
  const listId = `${baseId}-list`;
  const optionId = (index: number) => `${baseId}-option-${index}`;
  const triggerRef = useRef<HTMLButtonElement>(null);
  const popupRef = useRef<HTMLDivElement>(null);
  const searchRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [query, setQuery] = useState('');
  /** 键盘、鼠标停在哪一行（行的 key）；那一行不在列表里（搜索换了列表）时算第一个能选的行 */
  const [activeKey, setActiveKey] = useState<string | null>(null);
  const [scrollTop, setScrollTop] = useState(0);
  /** 刚打开时列表该翻到哪里（像素）：选中的那一项在眼前 */
  const openScroll = useRef(0);
  const [place, setPlace] = useState<{ left: number; top: number; width: number } | null>(null);

  const ready = fonts.status === 'ready';
  /** 现在的值对上的系统字体（按族名或别名）：下拉里标出它，按钮上显示它的族名 */
  const known = value === '' ? undefined : findSystemFont(value, fonts.fonts);
  const shown = value === '' ? (allowAuto ? t.fontPicker.auto : '—') : (known?.family ?? value);
  const notInstalled = ready && value !== '' && !known;
  const selectedValue = (known?.family ?? value).toLowerCase();
  const wanted = query.trim();

  const rows = useMemo<readonly Row[]>(() => {
    const list: Row[] = [];
    if (
      allowAuto &&
      (wanted === '' || matches(t.fontPicker.auto, wanted) || matches('auto', wanted))
    ) {
      list.push({
        key: 'auto',
        value: '',
        label: t.fontPicker.auto,
        disabled: false,
        title: t.fontPicker.autoTitle,
      });
    }
    if (ready) {
      const found = new Set(searchFonts(fonts.fonts, wanted));
      // 搜“内置”列出全部内置字体
      const tagged = wanted !== '' && matches(t.fontPicker.builtin, wanted);
      for (const font of fonts.fonts) {
        const builtin = Boolean(font.builtin);
        if (!found.has(font) && !(tagged && builtin)) continue;
        list.push({
          key: `font:${font.family}`,
          value: font.family,
          label: font.family,
          disabled: !font.embeddable,
          builtin,
          title: !font.embeddable
            ? t.fontPicker.notEmbeddable
            : builtin
              ? t.fontPicker.builtinTitle
              : undefined,
        });
      }
    } else if (value !== '' && (wanted === '' || matches(shown, wanted))) {
      // 还没读到、读不到系统字体：只有“自动”和现在的值
      list.push({ key: 'current', value, label: shown, disabled: false, title: undefined });
    }
    return list;
  }, [allowAuto, fonts.fonts, ready, shown, value, wanted]);

  const selectedIndex = rows.findIndex((row) => row.value.toLowerCase() === selectedValue);
  const firstEnabled = rows.findIndex((row) => !row.disabled);
  const keyedIndex = rows.findIndex((row) => row.key === activeKey);
  const active = keyedIndex >= 0 ? keyedIndex : firstEnabled;

  const viewport = Math.min(rows.length, VISIBLE_ROWS) * ROW_HEIGHT;
  /** 列表最多能往下滚到哪里（像素）：不满一屏时是 0 */
  const maxScroll = Math.max(0, rows.length * ROW_HEIGHT - viewport);
  /** 眼前的第一行在哪（像素）。浏览器不会滚过头，记着的位置超过了就按能滚到的算，免得上面几行没画出来 */
  const shownTop = Math.min(scrollTop, maxScroll);
  const firstRow = Math.max(0, Math.floor(shownTop / ROW_HEIGHT) - OVERSCAN);
  const lastRow = Math.min(
    rows.length,
    Math.floor(shownTop / ROW_HEIGHT) + VISIBLE_ROWS + OVERSCAN,
  );

  // 内置字体的行用自己的字样显示：看得见时才装（文件要从主进程取）
  const previewed = open
    ? rows
        .slice(firstRow, lastRow)
        .filter((row) => row.builtin)
        .map((row) => row.value)
        .join('\n')
    : '';
  const { preview } = fonts;
  useEffect(() => {
    if (!preview || previewed === '') return;
    for (const family of previewed.split('\n')) preview(family);
  }, [preview, previewed]);

  const scrollTo = (top: number) => {
    const next = Math.max(0, top);
    if (listRef.current) listRef.current.scrollTop = next;
    setScrollTop(next);
  };

  /** 从 `from` 往 `step` 方向找下一个能选的行；没有时还在原处 */
  const nextEnabled = (from: number, step: 1 | -1): number => {
    for (let i = from + step; i >= 0 && i < rows.length; i += step) {
      if (!rows[i]!.disabled) return i;
    }
    return from;
  };

  const moveTo = (index: number) => {
    const row = rows[index];
    if (!row) return;
    setActiveKey(row.key);
    const top = index * ROW_HEIGHT;
    if (top < shownTop) scrollTo(top);
    else if (top + ROW_HEIGHT > shownTop + viewport) scrollTo(top + ROW_HEIGHT - viewport);
  };

  const dismiss = () => {
    setOpen(false);
    setQuery('');
  };

  /** 关掉下拉，焦点回到该去的地方（新建文字的编辑框，或者字体框） */
  const finish = () => {
    dismiss();
    if (onFinish) onFinish();
    else triggerRef.current?.focus({ preventScroll: true });
  };

  const openPopup = () => {
    if (disabled || open) return;
    // 上一次没读到系统字体：再问一次（读到过的不会再问，会话里有缓存）
    if (fonts.status === 'failed') fonts.retry();
    const trigger = triggerRef.current;
    if (trigger) {
      const rect = trigger.getBoundingClientRect();
      const width = Math.max(rect.width, MIN_POPUP_WIDTH);
      const below = rect.bottom + 2;
      const fitsBelow =
        below + POPUP_MAX_HEIGHT <= window.innerHeight || rect.top < POPUP_MAX_HEIGHT;
      setPlace({
        left: Math.max(0, Math.min(rect.left, window.innerWidth - width)),
        top: fitsBelow ? below : rect.top - POPUP_MAX_HEIGHT - 2,
        width,
      });
    }
    // 从选中的那一项开始，选中的那一项翻到眼前；没有选中的（或者选中的是置灰的）从第一项开始
    const start =
      selectedIndex >= 0 && !rows[selectedIndex]!.disabled ? selectedIndex : firstEnabled;
    setActiveKey(start >= 0 ? rows[start]!.key : null);
    openScroll.current =
      start === selectedIndex
        ? Math.min(Math.max(0, selectedIndex - 2) * ROW_HEIGHT, maxScroll)
        : 0;
    setScrollTop(openScroll.current);
    setOpen(true);
  };

  const choose = (row: Row | undefined) => {
    if (!row || row.disabled) return;
    const unchanged = row.value.toLowerCase() === selectedValue;
    dismiss();
    if (!unchanged) onChange(row.value);
    if (onFinish) onFinish();
    else triggerRef.current?.focus({ preventScroll: true });
  };

  // 打开之后：焦点给搜索框，列表翻到选中的那一项（之后的滚动由用户或键盘接着管）
  useEffect(() => {
    if (!open) return;
    searchRef.current?.focus({ preventScroll: true });
    if (listRef.current) listRef.current.scrollTop = openScroll.current;
  }, [open]);

  // 点下拉外面、窗口缩放、别处滚动：关掉（不抢焦点）
  useEffect(() => {
    if (!open) return undefined;
    const inside = (target: EventTarget | null) =>
      target instanceof Node &&
      (popupRef.current?.contains(target) || triggerRef.current?.contains(target));
    const close = () => {
      setOpen(false);
      setQuery('');
    };
    const onPointerDown = (event: PointerEvent) => {
      if (!inside(event.target)) close();
    };
    const onScroll = (event: Event) => {
      if (!inside(event.target)) close();
    };
    window.addEventListener('pointerdown', onPointerDown, true);
    window.addEventListener('scroll', onScroll, true);
    window.addEventListener('resize', close);
    return () => {
      window.removeEventListener('pointerdown', onPointerDown, true);
      window.removeEventListener('scroll', onScroll, true);
      window.removeEventListener('resize', close);
    };
  }, [open]);

  const onSearchKeyDown = (event: KeyboardEvent<HTMLInputElement>) => {
    // 输入法选字时的回车、Esc 是输入法的
    if (event.nativeEvent.isComposing) return;
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      moveTo(nextEnabled(active, event.key === 'ArrowDown' ? 1 : -1));
    } else if (event.key === 'Enter') {
      event.preventDefault();
      choose(rows[active]);
    } else if (event.key === 'Escape') {
      event.preventDefault();
      event.stopPropagation();
      finish();
    } else if (event.key === 'Tab') {
      dismiss();
    }
  };

  const onTriggerKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      openPopup();
    }
  };

  // 新建文字的编辑框开着：点这里的东西不算点到编辑框外面，也不让编辑框失焦
  const keep = keepsTextEditProps(keepsTextEdit);
  const title = disabled
    ? disabledReason
    : fonts.status === 'failed'
      ? t.fontPicker.unavailable
      : notInstalled
        ? t.fontPicker.notInstalled
        : value === '' && allowAuto
          ? t.fontPicker.autoTitle
          : undefined;

  return (
    <span className={`mg-font-picker${compact ? ' mg-compact' : ''}`} {...keep}>
      <button
        ref={triggerRef}
        {...(id ? { id } : {})}
        type="button"
        className={`mg-input mg-font-trigger${notInstalled ? ' mg-font-unknown' : ''}`}
        aria-label={label}
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listId : undefined}
        disabled={disabled}
        title={title}
        onClick={() => (open ? finish() : openPopup())}
        onKeyDown={onTriggerKeyDown}
      >
        <span className="mg-font-name">{shown}</span>
        <Icon name="caret" size={10} />
      </button>
      {fonts.status === 'failed' && !compact ? (
        // 选项栏只有一行高，那里的说明只放在按钮的提示和下拉里
        <span className="mg-font-failed" role="status">
          {t.fontPicker.unavailable}
        </span>
      ) : null}
      {open && place
        ? createPortal(
            <div
              ref={popupRef}
              className="mg-font-popup"
              style={{ left: place.left, top: place.top, width: place.width }}
              // 点下拉里不能聚焦的地方（边上、提示字），焦点落在下拉上，按键还归下拉管
              tabIndex={-1}
              // 下拉里的按键只给下拉：不再传给外面的表单（回车会把表单里没写完的也提交了）。搜索框里的 Esc
              // 它自己处理；焦点落在下拉上时这里收
              onKeyDown={(event) => {
                event.stopPropagation();
                if (event.key === 'Escape') {
                  event.preventDefault();
                  finish();
                }
              }}
              {...keep}
            >
              <input
                ref={searchRef}
                type="text"
                className="mg-input mg-font-search"
                role="combobox"
                aria-label={t.fontPicker.search}
                aria-expanded
                aria-controls={listId}
                aria-activedescendant={rows[active] ? optionId(active) : undefined}
                aria-autocomplete="list"
                placeholder={t.fontPicker.search}
                spellCheck={false}
                autoComplete="off"
                value={query}
                onChange={(event) => {
                  setQuery(event.target.value);
                  scrollTo(0);
                }}
                onKeyDown={onSearchKeyDown}
              />
              {fonts.status !== 'ready' ? (
                <p className="mg-font-hint" role="status">
                  {fonts.status === 'loading' ? t.fontPicker.loading : t.fontPicker.unavailable}
                </p>
              ) : rows.length === 0 ? (
                <p className="mg-font-hint">{t.fontPicker.noMatch}</p>
              ) : null}
              <div
                ref={listRef}
                id={listId}
                className="mg-font-list"
                role="listbox"
                aria-label={t.fontPicker.list}
                style={{ height: viewport }}
                onScroll={(event) => setScrollTop(event.currentTarget.scrollTop)}
                // 点列表不让搜索框失焦
                onMouseDown={(event) => event.preventDefault()}
              >
                <div className="mg-font-track" style={{ height: rows.length * ROW_HEIGHT }}>
                  {rows.slice(firstRow, lastRow).map((row, offset) => {
                    const index = firstRow + offset;
                    const classes = ['mg-font-option'];
                    if (index === active) classes.push('mg-active');
                    if (index === selectedIndex) classes.push('mg-selected');
                    if (row.disabled) classes.push('mg-disabled');
                    return (
                      <div
                        key={row.key}
                        id={optionId(index)}
                        className={classes.join(' ')}
                        role="option"
                        aria-selected={index === selectedIndex}
                        aria-disabled={row.disabled || undefined}
                        aria-setsize={rows.length}
                        aria-posinset={index + 1}
                        aria-label={
                          row.builtin ? `${row.label}，${t.fontPicker.builtin}` : undefined
                        }
                        title={row.title}
                        style={{ top: index * ROW_HEIGHT, height: ROW_HEIGHT }}
                        onMouseMove={() => {
                          if (!row.disabled && index !== active) setActiveKey(row.key);
                        }}
                        onClick={() => choose(row)}
                      >
                        {row.builtin ? (
                          <>
                            <span
                              className="mg-font-option-name"
                              style={{
                                fontFamily: `${JSON.stringify(row.value)}, var(--mg-font-family)`,
                              }}
                            >
                              {row.label}
                            </span>
                            <span className="mg-font-builtin">{t.fontPicker.builtin}</span>
                          </>
                        ) : (
                          row.label
                        )}
                      </div>
                    );
                  })}
                </div>
              </div>
            </div>,
            document.body,
          )
        : null}
    </span>
  );
}
