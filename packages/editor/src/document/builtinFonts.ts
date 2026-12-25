/**
 * 随程序带的字体（`SystemFont.builtin`，《方案》5.4）在界面里显示：系统里没装，浏览器自己找不到，要向主进程要字体
 * 文件，用 `FontFace` 装进页面（`document.fonts`）。用到时才要，常规体、粗体各要各的，一个文件一个会话只要一次。
 * 拿不到（浏览器里看界面、文件没了）就用后备字体显示，不报错。
 */
import type { BuiltinFont, SystemFont } from '@magpdf/protocol';
import { findSystemFont, matchPdfFont, squashFontName, stripSubsetPrefix } from './fontMatch';

/** 向宿主要内置字体文件：文件名（`fonts\` 里的，不带目录）换文件的字节。 */
export type ReadBuiltinFont = (file: string) => Promise<ArrayBuffer>;

/** 页面上要显示某段字该用的内置字体：CSS 里写的族名和粗细。 */
export interface BuiltinFontUse {
  readonly family: string;
  readonly weight: 'normal' | 'bold';
}

/** 要装进页面的一个内置字体文件。 */
export interface BuiltinFace extends BuiltinFontUse {
  readonly file: string;
  /** 这个字体叫的名字（族名和别名）：`FontFace` 每个名字建一份，CSS 里写哪一个都对得上 */
  readonly names: readonly string[];
}

/**
 * `name` 指的是哪个内置字体、该装哪个文件：族名、别名（字体下拉里选的、组件参数里存的），或者原有文字在 PDF 里的
 * 字体名（`ABCDEF+MagPDFHei-Bold`）。要粗体、有粗体文件时用粗体文件；没有的用常规体（浏览器自己加粗）。
 * 不是内置字体（系统里装了同名的也算系统的）返回 null。
 */
export function builtinFaceFor(
  name: string,
  bold: boolean,
  fonts: readonly SystemFont[],
): BuiltinFace | null {
  const found = findBuiltin(name, fonts);
  if (!found) return null;
  const { font, files } = found;
  const boldFile = (bold || found.bold) && files.bold ? files.bold : null;
  return {
    family: font.family,
    weight: boldFile ? 'bold' : 'normal',
    file: boldFile ?? files.regular,
    names: [font.family, ...font.aliases],
  };
}

interface FoundBuiltin {
  readonly font: SystemFont;
  readonly files: BuiltinFont;
  /** 名字里就带着“粗体” */
  readonly bold: boolean;
}

function findBuiltin(name: string, fonts: readonly SystemFont[]): FoundBuiltin | null {
  const known = findSystemFont(name, fonts);
  const match = known ? { font: known, bold: false } : matchPdfFont(name, fonts);
  if (match) {
    const files = match.font.builtin;
    return files ? { font: match.font, files, bold: match.bold } : null;
  }
  // PDF 里的字体名是 PostScript 名，内置字体的 PostScript 名和文件名一样。朱雀仿宋的族名是“朱雀仿宋（预览测试版）”，
  // PDF 里写的 `ZhuqueFangsong-Regular` 和族名、别名都对不上，要靠文件名认。
  const wanted = squashFontName(stripSubsetPrefix(name));
  for (const font of fonts) {
    const files = font.builtin;
    if (!files) continue;
    if (fileStem(files.regular) === wanted) return { font, files, bold: false };
    if (files.bold && fileStem(files.bold) === wanted) return { font, files, bold: true };
  }
  return null;
}

/** 文件名去掉扩展名，按字体名的比法归一。 */
function fileStem(file: string): string {
  return squashFontName(file.replace(/\.[^.]*$/, ''));
}

/** TypeScript 的 DOM 声明里 `document.fonts` 没有 `add`（浏览器里有）。 */
interface WritableFontSet {
  add(face: FontFace): void;
}

/** 把内置字体文件装进页面。一个引擎会话一个，记着装过哪些。 */
export class BuiltinFontLoader {
  /** 按文件名记着：装上了是 true，装不上是 false */
  private readonly files = new Map<string, Promise<boolean>>();

  constructor(private readonly read: ReadBuiltinFont) {}

  /** 把这个文件装进页面。装不上返回 false，不会拒绝；同一个文件只向宿主要一次。 */
  load(face: BuiltinFace): Promise<boolean> {
    let loading = this.files.get(face.file);
    if (!loading) {
      loading = this.install(face).catch((error: unknown) => {
        console.warn(`内置字体 ${face.file} 装不上，用后备字体显示`, error);
        return false;
      });
      this.files.set(face.file, loading);
    }
    return loading;
  }

  private async install({ file, names, weight }: BuiltinFace): Promise<boolean> {
    // 没有 FontFace 的环境（单元测试的 jsdom）：用后备字体
    if (typeof FontFace === 'undefined' || !document.fonts) return false;
    const data = await this.read(file);
    const faces = names.map((name) => new FontFace(name, data, { weight }));
    await Promise.all(faces.map((face) => face.load()));
    const set = document.fonts as unknown as WritableFontSet;
    for (const face of faces) set.add(face);
    return true;
  }
}
