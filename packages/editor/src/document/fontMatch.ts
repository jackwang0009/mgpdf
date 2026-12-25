import type { SystemFont } from '@magpdf/protocol';

/**
 * 字体名的比对：PDF 里的字体名（`obj.get` 的文字详情）对系统字体，字体下拉的搜索，
 * 组件参数里存的族名对系统字体。
 */

/** PDF 字体名去掉子集前缀（`ABCDEF+`，六个大写字母加加号）。 */
export function stripSubsetPrefix(name: string): string {
  return name.trim().replace(/^[A-Z]{6}\+/, '');
}

/** 比对字体名时忽略的东西：大小写、空格、连字符、下划线。 */
export function squashFontName(name: string): string {
  return name.toLowerCase().replace(/[\s_-]/g, '');
}

/** 系统字体的名字：族名和它的别名。 */
function namesOf(font: SystemFont): readonly string[] {
  return [font.family, ...font.aliases];
}

/**
 * 按名字找系统字体：族名或别名，不分大小写（和引擎认族名的办法一样）。组件参数 `extra.font` 里存的就是这种名字。
 * 找不到时为 undefined。
 */
export function findSystemFont(name: string, fonts: readonly SystemFont[]): SystemFont | undefined {
  const wanted = name.trim().toLowerCase();
  if (wanted === '') return undefined;
  return fonts.find((font) => namesOf(font).some((own) => own.toLowerCase() === wanted));
}

/** 字体下拉里搜索：族名或别名里含有输入的字（不分大小写）。输入是空的时候列表原样。 */
export function searchFonts(fonts: readonly SystemFont[], query: string): readonly SystemFont[] {
  const wanted = query.trim().toLowerCase();
  if (wanted === '') return fonts;
  return fonts.filter((font) => namesOf(font).some((own) => own.toLowerCase().includes(wanted)));
}

/** 这个族有没有粗体、斜体的字体文件。 */
export function fontHasStyle(font: SystemFont, style: 'bold' | 'italic'): boolean {
  return font[style];
}

/** PDF 字体名对上的系统字体，和名字里带的粗体、斜体。 */
export interface PdfFontMatch {
  readonly font: SystemFont;
  readonly bold: boolean;
  readonly italic: boolean;
}

/** 粗体、斜体两个开关。 */
export interface FontStyle {
  readonly bold: boolean;
  readonly italic: boolean;
}

/** 字体名末尾的样式词（去掉 `MT`、`PS` 之后）对应的粗体、斜体。 */
const STYLE_WORDS: Readonly<Record<string, FontStyle>> = {
  '': { bold: false, italic: false },
  regular: { bold: false, italic: false },
  roman: { bold: false, italic: false },
  normal: { bold: false, italic: false },
  book: { bold: false, italic: false },
  bold: { bold: true, italic: false },
  italic: { bold: false, italic: true },
  oblique: { bold: false, italic: true },
  bolditalic: { bold: true, italic: true },
  boldoblique: { bold: true, italic: true },
};

/**
 * 末尾的词是不是样式词，是的话它说的粗体、斜体；不是返回 null。样式词后面可能跟着 `MT`、`PS`、`PSMT`
 * （Windows 上 TrueType 字体的 PostScript 名字，`Arial-BoldMT`）。
 */
function styleOf(word: string): FontStyle | null {
  const key = word.toLowerCase().replace(/(psmt|mt|ps)$/, '');
  return STYLE_WORDS[key] ?? null;
}

/** 名字本身可以带的后缀：`MT`、`PS`、`PSMT`。去掉后和系统字体比。 */
function nameVariants(name: string): readonly string[] {
  const squashed = squashFontName(name);
  const variants = [squashed];
  for (const suffix of ['psmt', 'mt', 'ps']) {
    if (squashed.endsWith(suffix) && squashed.length > suffix.length) {
      variants.push(squashed.slice(0, -suffix.length));
    }
  }
  return variants;
}

/** 名字（去掉了样式）对系统字体：族名和别名都比，忽略大小写、空格、连字符。 */
function lookup(name: string, fonts: readonly SystemFont[]): SystemFont | undefined {
  const variants = nameVariants(name);
  for (const variant of variants) {
    const found = fonts.find((font) =>
      namesOf(font).some((own) => squashFontName(own) === variant),
    );
    if (found) return found;
  }
  return undefined;
}

/**
 * PDF 里的字体名对系统字体。字体名可能带子集前缀（`ABCDEF+ArialMT`），可能带样式后缀（`Arial-BoldMT`、
 * `Arial,Bold`、`TimesNewRomanPS-ItalicMT`），可能是别名（`SimSun` 对宋体）。先整个名字比；对不上再把最后
 * 一个 `-`、`,` 或空格后面的样式词（`Bold`、`Italic`、`Oblique`、`Regular`……加可能的 `MT`、`PS`）拆出来，
 * 剩下的比，粗体、斜体就按样式词推断；最后试名字末尾直接连着样式词的（`ArialBold`）。对不上返回 null，
 * 调用的人把 PDF 字体名原样显示。
 */
export function matchPdfFont(pdfName: string, fonts: readonly SystemFont[]): PdfFontMatch | null {
  const name = stripSubsetPrefix(pdfName);
  if (name === '') return null;
  const whole = lookup(name, fonts);
  if (whole) return { font: whole, bold: false, italic: false };

  const split = /^(.+?)[-,\s]+([A-Za-z]+)$/.exec(name);
  if (split) {
    const style = styleOf(split[2]!);
    const font = style ? lookup(split[1]!, fonts) : undefined;
    if (style && font) return { font, ...style };
  }

  const glued = /^(.+?)(BoldItalic|BoldOblique|Bold|Italic|Oblique)(?:PSMT|MT|PS)?$/i.exec(name);
  if (glued) {
    const style = styleOf(glued[2]!);
    const font = style ? lookup(glued[1]!, fonts) : undefined;
    if (style && font) return { font, ...style };
  }
  return null;
}

/**
 * 换字体时粗体、斜体怎么办：新字体里没有的样式要关掉（引擎不收没有的粗细）。换成“自动”、或者对不上系统字体
 * 的名字（不知道有没有）时原样留着。
 */
export function styleAfterFontChange(font: SystemFont | undefined, current: FontStyle): FontStyle {
  if (!font) return current;
  return { bold: current.bold && font.bold, italic: current.italic && font.italic };
}
