import {
  ERROR_CODE,
  EVENT,
  FIELD_NAME_MAX_CHARS,
  FONT_DOCUMENT_MAX_PAGES,
  FORM_EXPLODE_MAX_OBJECTS,
  IMAGE_CROP_MIN_MM,
  LINE_WIDTH_MAX_PT,
  LINE_WIDTH_MIN_PT,
  METHOD,
  OBJECT_NAME_MAX_CHARS,
  RENDER_REGION_DPI_MAX,
  RENDER_REGION_DPI_MIN,
  RENDER_REGION_MAX_PIXELS,
  SEAM_SEAL_MAX_PAGES,
  TAB_ORDER_MAX,
  TRANSFORM_ITEMS_MAX,
} from '@magpdf/protocol';
import type {
  BarcodeRead,
  BarcodeReadParams,
  BarcodeReadProblem,
  BarcodeSymbology,
  BlendMode,
  ClipboardCopyParams,
  ClipboardInfo,
  Color,
  ColorDocumentParams,
  ColorObjectsParams,
  ColorPickParams,
  ColorShowParams,
  ColorShown,
  CompDissolveParams,
  CompDissolveResult,
  CompPlaceImageParams,
  CompPlaceParams,
  CompPlaceResult,
  CompPlaceSeamSealParams,
  CompPlaceSeamSealResult,
  CompSetFieldParams,
  CompSetTabOrderParams,
  CompUpdateParams,
  DocChanged,
  DocInfo,
  DocPermissions,
  DocSaveParams,
  DocSaveResult,
  DocSaved,
  DocSnapshot,
  DocSnapshotParams,
  DocumentFont,
  EditCropImageParams,
  EditDeleteParams,
  EditDuplicateParams,
  EditExplodeFormParams,
  EditExplodeFormResult,
  EditGroupParams,
  EditRegroupParams,
  EditGroupResult,
  EditSetMetaParams,
  EditUngroupParams,
  EditPasteParams,
  EditPasteResult,
  EditSetClipParams,
  EditInsertShapeParams,
  EditResult,
  EditReplaceImageParams,
  EditSetStyleParams,
  EditSetTextFontParams,
  EditSetTextFontResult,
  EditSetTextParams,
  EditSetTextResult,
  EditTransformEachParams,
  EditTransformParams,
  EditZOrderParams,
  FidelityCheckParams,
  FidelityResult,
  FieldInfo,
  FontDocumentParams,
  FontDocumentResult,
  FontSystemResult,
  FontSubstitution,
  GroupInfo,
  HistoryJumpParams,
  HistoryList,
  HistoryParams,
  ImageCropInfo,
  ImageInfo,
  ImageSource,
  LineDash,
  NamedSpaceKind,
  ObjDetail,
  ObjectColors,
  ObjExportImageParams,
  ObjGetParams,
  ObjImageCropParams,
  ObjImageSourceParams,
  ObjListParams,
  ObjectKind,
  ObjectSummary,
  OcrPageKind,
  OcrPageKindsParams,
  OcrPageKindsResult,
  OcrPageParams,
  OcrPageResult,
  PageColors,
  PageDeleteParams,
  PageDeskewParams,
  PermissionNeed,
  PageInfo,
  PageInsertParams,
  PageMoveParams,
  PageRotateParams,
  PageSetCropBoxParams,
  PickedColor,
  ReadBarcode,
  RenderRegionParams,
  RenderRegionResult,
  RenderThumbnailParams,
  RenderThumbnailResult,
  RpcError,
  StyleDetail,
  Swatch,
  SystemFont,
  TextBox,
  TextCheckNumbersParams,
  TextCheckTextParams,
  TextCheckTextResult,
  TextLineParams,
  TextLineResult,
  UsedColor,
  WrongNumber,
  WrongNumbers,
} from '@magpdf/protocol';
import {
  checkComponent as validateComponent,
  COMPONENT_DEFAULTS,
  componentDefaults,
  FREIGHT_COMPONENTS,
  hasBarcode,
  isPlaceable,
  mockComponentObject,
  resolveCheckbox,
} from '../document/components';
import type { ComponentValues, PlaceableComponent } from '../document/components';
import { isZintBarcode } from '../document/barcodes';
import { isFieldKind } from '../document/fieldOrder';
import { isIdentity, isTranslation } from '../document/freeTransform';
import { awbValid, containerValid, parseAwbNo, parseContainerNo } from '../document/freight';
import { boxSettings, estimateTextBox } from '../document/textBox';
import { imageSizeOfBase64 } from '../document/imageSize';
import {
  applyMatrix,
  composeMatrix,
  displayMatrix,
  invertMatrix,
  transformRect,
  userBoxToPageRect,
} from '../document/pageSpace';
import type { Matrix } from '../document/pageSpace';
import {
  SEAM_STRIP_MIN_MM,
  SEAM_WIDTH_MAX_MM,
  SEAM_WIDTH_MIN_MM,
  seamStampHeight,
  seamStripColumns,
  seamStripIndex,
  seamStripRect,
} from '../document/seamGeometry';
import { arrangeZOrderAbove } from '../document/zOrder';
import { mmToPt, ptToMm, rectFromPoints } from '../geometry';
import { FakeTransport } from './fakeTransport';

/**
 * 测试用的假引擎：照着《接口协议》应答文档、对象和修改命令，状态都在内存里。
 * 只模拟界面会话用到的那部分行为；几何量和真引擎一样用 PDF 用户空间。不在包的出口里。
 */
export type UserBox = [number, number, number, number];

export interface FakeObject {
  readonly id: number;
  readonly kind: ObjectKind;
  /** `[left, bottom, right, top]`；null 表示引擎给不出包围盒 */
  bbox: UserBox | null;
  readonly pickable?: boolean;
  /**
   * 置入的组件。假引擎里组件都是这次会话新加的。`field` 是字段名和填写顺序，`modified` 是内容被别的软件改过
   * （`comp.update` 重新生成以后没有了），`tooNew` 是更新版本的软件做的（参数改不了）
   */
  comp?: {
    readonly type: string;
    params: ComponentValues;
    readonly field?: FieldInfo;
    readonly modified?: boolean;
    readonly tooNew?: boolean;
  };
  /** 置入的图片、图片印章、签名。和组件一样算这次会话新加的 */
  image?: ImageInfo;
  /**
   * 裁剪过的图：露出来的部分占整张图的比例 `[左, 上, 右, 下]`（左上角是原点，y 向下）。这时 `bbox` 是露出来的
   * 那一块。假引擎不算旋转：整张图的大小按 `bbox` 和这个比例反推。
   */
  crop?: ImageCropInfo['rect'] | undefined;
  /**
   * 剪切范围的外框（`edit.setClip` 剪的；测试里直接给就当文件里原来就有的）。假引擎只按外框算，不管形状。这时
   * `bbox` 仍是整个对象的外框，`obj.list` 给两个框的交集。
   */
  clip?: UserBox | undefined;
  /** 变换过的对象累起来的线性部分 `[a, b, c, d]`（条码翻没翻、斜没斜看它）；没变换过的没有 */
  linear?: readonly [number, number, number, number] | undefined;
  /** 文件里原有的图换过之后带上了图片信息：仍然不算这次新加的 */
  original?: boolean | undefined;
  /**
   * 文字对象的文字（`obj.get` 的文字详情）。`reason` 有值时不能改。`font` 是 PDF 里的字体名，可以带子集前缀
   * （`ABCDEF+SimSun`）；`embedded` 为真表示字体嵌在文档里（`font.document` 报 `embedded`），名字是空的算 Type3。
   */
  text?: {
    content: string;
    font: string;
    readonly size: number;
    readonly reason?: string;
    readonly embedded?: boolean;
  };
  /** 填充色、描边色的分量（在 `fillSpace`、`strokeSpace` 里，缺省 RGB，0–1）；没有就是不填充、不描边 */
  fill?: readonly number[] | undefined;
  stroke?: readonly number[] | undefined;
  /** 填充色、描边色写在哪个色彩空间里；RGB 没有这一项 */
  fillSpace?: FakeSpace | undefined;
  strokeSpace?: FakeSpace | undefined;
  /** 混合模式，缺省 normal */
  blendMode?: BlendMode | undefined;
  /** 路径的线宽（pt，缺省 1）、线型（缺省实线）、不透明度（缺省 1） */
  lineWidth?: number | undefined;
  dash?: LineDash | undefined;
  opacity?: number | undefined;
  /** 形状工具画的路径：和组件一样算这次新加的 */
  drawn?: boolean;
  /** 内容组（`kind` 为 `form`）里面的东西；没有这一项的内容组是空的。 */
  readonly form?: FakeForm;
  /**
   * `barcode.read` 读出来的：`found` 是读到的条码（不给时条码组件按参数给一个、别的对象一个也没有），`checks` 是
   * 条码组件的检查结果（不给是全过）。
   */
  barcode?: {
    readonly found?: readonly ReadBarcode[];
    readonly checks?: readonly BarcodeReadProblem[];
  };
  /** 解散这个组件时拆不开：只去掉组件标记，留成内容组（`comp.dissolve` 的 `keptWhole`） */
  readonly keptWhole?: boolean;
  /** MagPDF 写的 OCR 文字层：`obj.list` 报 `ocrText`，不能拆开 */
  readonly ocrText?: boolean;
  /** 所在的 PDF 图层（可选内容组）的名字：`obj.list` 报 `layer`（套打底图不给） */
  readonly layer?: string;
  /** 设为不打印（`edit.setMeta` 的 `noPrint`）：复制、拆开、解散出来的照样不打印 */
  noPrint?: boolean | undefined;
  /**
   * 套打底图：`obj.list` 报 `backdrop`、锁定、点不到；改它的命令报 `E_OBJECT_LOCKED`，别的对象调层级时
   * 最低只能到它上面一层。和真引擎一样，底图放在页面的最下面。
   */
  readonly backdrop?: boolean;
  /** 粘贴、复制对象做出来的：和组件一样算这次新加的 */
  pasted?: boolean;
  /** 用户起的名字（`edit.setMeta`） */
  name?: string | undefined;
  /** 自己锁着（`edit.setMeta`）；锁着的编组记在 `groups` 上 */
  locked?: boolean | undefined;
  /** 所在的编组，从外到内；同一页上编号一样的是同一组（名字、锁记在每个成员上） */
  groups?: readonly GroupInfo[] | undefined;
}

/** 假引擎的剪贴板（全引擎一块）：复制时照抄的对象，和复制那一页的样子（原位粘贴按显示出来的位置摆）。 */
interface FakeClipboard {
  readonly token: string;
  readonly objects: readonly FakeChild[];
  /** 复制那一页的显示矩阵（用户空间 → 页面坐标） */
  readonly display: Matrix;
  /** 露出来的外框（复制那一页的 PDF 用户空间） */
  readonly bounds: UserBox;
}

/** 内容组里的一个对象：和页面上的对象一样，只是还没有编号，拆开的时候才排。 */
export type FakeChild = Omit<FakeObject, 'id'>;

/** 颜色写在哪个色彩空间里（RGB 不用写）。`named` 的编号见 {@link FakeEngine.defineSpace}。 */
export type FakeSpace =
  { readonly space: 'cmyk' | 'gray' } | { readonly space: 'named'; readonly id: number };

/** 文件里定义的色彩空间（专色、ICC……）。 */
export interface FakeNamedSpace {
  readonly kind: NamedSpaceKind;
  /** 墨的名字（专色、DeviceN） */
  readonly colorants: readonly string[];
  /** 分量个数 */
  readonly components: number;
  /** 满墨看到的颜色（0–255） */
  readonly rgb: readonly [number, number, number];
}

export interface FakeForm {
  /**
   * 里面的对象，从下到上。包围盒已经是页面上的位置：假引擎不算内容组的矩阵，拆开时只是把它们按这个先后
   * 放到页面上内容组原来的层级位置。里面可以再有内容组，一次拆一层。
   */
  readonly children: readonly FakeChild[];
  /** 拆开会让页面走样的原因（括号里的说明）；有这一项时引擎拒绝拆开，和真引擎校验没通过一样 */
  readonly wontLookSame?: string;
}

/** `fakeWarpingForm` 的内容组拆开会走样的原因，和真引擎能看出原因时说的一样 */
export const FAKE_WARP_REASON = '用了透明组';

/**
 * 假内容组样本：里面一个底框、一条线、一段文字（从下到上），拆开之后外观不变。`id` 是内容组在页面上的编号，
 * `box` 是它在页面上的位置（`[left, bottom, right, top]`）。`wontLookSame` 有值时拆开会走样（见 {@link FakeForm}）。
 */
export function fakeForm(
  id: number,
  box: UserBox = [100, 600, 200, 660],
  wontLookSame?: string,
): FakeObject {
  const [left, bottom, right, top] = box;
  return {
    id,
    kind: 'form',
    bbox: [...box],
    form: {
      children: [
        { kind: 'path', bbox: [...box], fill: [0.9, 0.9, 0.9] },
        { kind: 'path', bbox: [left, bottom, right, bottom + 1] },
        {
          kind: 'text',
          bbox: [left + 4, top - 18, right - 4, top - 4],
          text: { content: 'SHIPPER', font: 'Helvetica', size: 12 },
        },
      ],
      ...(wontLookSame === undefined ? {} : { wontLookSame }),
    },
  };
}

/** 拆开会走样的内容组样本（用了透明组）：引擎拒绝拆开，原因跟在话后面。 */
export function fakeWarpingForm(id: number, box: UserBox = [300, 600, 400, 660]): FakeObject {
  return fakeForm(id, box, FAKE_WARP_REASON);
}

/** 假引擎改字时，写不出的字（非 ASCII）换成这个字体，和真引擎的第 3 级一样报“字体已替换”。 */
export const FAKE_REPLACEMENT_FONT = 'SimHei';

/**
 * 假引擎的系统字体（`font.system`）：有汉字的在前，各自按族名排，和真引擎一样不再排。
 * 假字体只覆盖 ASCII（有汉字的 `cjk` 款覆盖全部）；不许嵌入的两款、没有粗体或斜体的几款用来摆各种情形。
 */
export const FAKE_FONTS: readonly SystemFont[] = [
  {
    family: '微软雅黑',
    aliases: ['Microsoft YaHei', 'MicrosoftYaHei'],
    embeddable: true,
    cjk: true,
    bold: true,
    italic: false,
  },
  {
    family: '黑体',
    aliases: ['SimHei'],
    embeddable: true,
    cjk: true,
    bold: false,
    italic: false,
  },
  {
    family: '宋体',
    aliases: ['SimSun', 'NSimSun'],
    embeddable: true,
    cjk: true,
    bold: false,
    italic: false,
  },
  {
    family: '华文彩云',
    aliases: ['STCaiyun'],
    embeddable: false,
    cjk: true,
    bold: false,
    italic: false,
  },
  {
    family: 'Arial',
    aliases: [],
    embeddable: true,
    cjk: false,
    bold: true,
    italic: true,
  },
  {
    family: 'Segoe Script',
    aliases: [],
    embeddable: false,
    cjk: false,
    bold: true,
    italic: false,
  },
  {
    family: 'Times New Roman',
    aliases: [],
    embeddable: true,
    cjk: false,
    bold: true,
    italic: true,
  },
  {
    family: 'Verdana',
    aliases: [],
    embeddable: true,
    cjk: false,
    bold: true,
    italic: false,
  },
];

/** 随程序带的一族假字体：有汉字、能嵌入、没有斜体；给了粗体文件名的有粗体。 */
function fakeBuiltin(family: string, alias: string, regular: string, bold?: string): SystemFont {
  return {
    family,
    aliases: [alias],
    embeddable: true,
    cjk: true,
    bold: bold !== undefined,
    italic: false,
    builtin: bold === undefined ? { regular } : { regular, bold },
  };
}

/** 随程序带的字体，族名、文件名和 `assets/fonts/manifest.json` 一样。 */
export const FAKE_BUILTIN_FONTS: readonly SystemFont[] = [
  fakeBuiltin('MagPDF 宋体', 'MagPDF Song', 'MagPDFSong-Regular.otf', 'MagPDFSong-Bold.otf'),
  fakeBuiltin('MagPDF 楷体', 'MagPDF Kai', 'MagPDFKai-Regular.ttf'),
  fakeBuiltin('MagPDF 黑体', 'MagPDF Hei', 'MagPDFHei-Regular.otf', 'MagPDFHei-Bold.otf'),
  fakeBuiltin(
    '朱雀仿宋（预览测试版）',
    'Zhuque Fangsong (technical preview)',
    'ZhuqueFangsong-Regular.ttf',
  ),
];

/**
 * 带内置字体的 `font.system`，和真引擎一样排：有汉字的系统字体、内置字体、别的系统字体。平常用 {@link FAKE_FONTS}，
 * 要测内置字体时把 {@link FakeEngine.fonts} 换成它。
 */
export const FAKE_FONTS_WITH_BUILTIN: readonly SystemFont[] = [
  ...FAKE_FONTS.filter((font) => font.cjk),
  ...FAKE_BUILTIN_FONTS,
  ...FAKE_FONTS.filter((font) => !font.cjk),
];

/** 假引擎里字体缺字时换上去的字体的族名（`ComponentInfo.substituted.font`）。 */
export const FAKE_SUBSTITUTE_FAMILY = '黑体';

/** 假字体的 PostScript 名字（PDF 里的字体名，`obj.get` 读到的）：英文别名或族名去掉空格，粗体、斜体加后缀。 */
function postScriptName(font: SystemFont, bold: boolean, italic: boolean): string {
  const ascii = [font.family, ...font.aliases].find((name) => /^[\x20-\x7e]+$/.test(name));
  const style = bold && italic ? 'BoldItalic' : bold ? 'Bold' : italic ? 'Italic' : '';
  return `${(ascii ?? 'Font').replace(/\s/g, '')}${style ? `-${style}` : ''}`;
}

/** 按族名或别名找假字体，不分大小写。 */
function fakeFont(name: string): SystemFont | undefined {
  const wanted = name.trim().toLowerCase();
  return FAKE_FONTS.find((font) =>
    [font.family, ...font.aliases].some((own) => own.toLowerCase() === wanted),
  );
}

/** 假字体里没有的字：非 ASCII 的（空白除外），不重复，按出现的先后，最多 20 个；有汉字的假字体什么都有。 */
function missingChars(font: SystemFont, content: string): string {
  if (font.cjk) return '';
  const seen = new Set<string>();
  for (const char of content) {
    if (/^[\x20-\x7e]$/.test(char) || /\s/.test(char)) continue;
    seen.add(char);
  }
  return [...seen].slice(0, 20).join('');
}

/** 新旧两行字不一样的那一段：前面相同 `head` 个字、后面相同 `tail` 个字，中间新写进去的是 `inserted`。 */
function changedPart(oldText: string, text: string) {
  const previous = Array.from(oldText);
  const next = Array.from(text);
  let head = 0;
  while (head < previous.length && head < next.length && previous[head] === next[head]) head++;
  let tail = 0;
  while (
    tail < previous.length - head &&
    tail < next.length - head &&
    previous[previous.length - 1 - tail] === next[next.length - 1 - tail]
  ) {
    tail++;
  }
  return { head, tail, inserted: next.slice(head, next.length - tail) };
}

/** 改字换了字体的字（非 ASCII 的，空白除外，不重复）和换成的字体，和真引擎的 `substituted`、`substituteFont` 一样；没换时是空对象。 */
function replacedChars(
  text: string,
  ascii: boolean,
): { substituted?: string; substituteFont?: string } {
  if (ascii) return {};
  const chars = [
    ...new Set(Array.from(text).filter((c) => !/^[\x20-\x7e]$/.test(c) && !/\s/.test(c))),
  ];
  return chars.length === 0
    ? {}
    : { substituted: chars.join(''), substituteFont: FAKE_SUBSTITUTE_FAMILY };
}

interface FontProblem {
  readonly kind: 'notFound' | 'notEmbeddable' | 'noStyle';
  readonly message: string;
}

/** 选这款字体选不了的原因（和真引擎的 `FontProblem` 同一套说法）；能选时为 null。 */
function fontProblem(name: string, bold: boolean, italic: boolean): FontProblem | null {
  const font = fakeFont(name);
  if (!font) return { kind: 'notFound', message: `系统里没有“${name}”这款字体` };
  if (!font.embeddable) {
    return {
      kind: 'notEmbeddable',
      message: `“${font.family}”这款字体的许可不允许嵌入，换一款`,
    };
  }
  const lacks = (bold && !font.bold) || (italic && !font.italic);
  if (!lacks) return null;
  const style = bold && italic ? '粗斜体' : bold ? '粗体' : '斜体';
  return { kind: 'noStyle', message: `${font.family} 没有${style}` };
}

/** 文本组件选的字体里缺字时的 `substituted`：选了字体（不是自动）、字体里没有这些字才有。 */
function substitutionOf(comp: {
  readonly type: string;
  readonly params: ComponentValues;
}): { readonly substituted: FontSubstitution } | null {
  if (comp.type !== 'text') return null;
  const name = String(comp.params.extra?.font ?? '').trim();
  const font = name ? fakeFont(name) : undefined;
  const chars = font ? missingChars(font, comp.params.content) : '';
  return chars ? { substituted: { font: FAKE_SUBSTITUTE_FAMILY, chars } } : null;
}

type FakeComp = NonNullable<FakeObject['comp']>;

/** 有框的文本的 `box`（估的）；放大倍数按外框的宽和框宽的比算。 */
function textBoxOf(object: FakeObject): { readonly box: TextBox } | null {
  const comp = object.comp;
  if (comp?.type !== 'text') return null;
  const estimated = estimateTextBox(comp.params);
  if (!estimated) return null;
  const width = object.bbox ? object.bbox[2] - object.bbox[0] : 0;
  const scale = Math.round((width / boxSettings(comp.params)!.width) * 1e4) / 1e4 || 1;
  return { box: { size: estimated.size, overflow: estimated.overflow, scale } };
}

/**
 * `comp.update` 之后的外框：有框的文本按新的框（保持放大倍数，左上角不动），给了 `at` 的左上角挪到那里。
 */
function movedBox(
  bbox: UserBox | null,
  before: FakeComp,
  after: ComponentValues,
  at: readonly [number, number] | undefined,
): UserBox | null {
  if (!bbox) return bbox;
  const [left, bottom, right, top] = bbox;
  const x = at?.[0] ?? left;
  const y = at?.[1] ?? top;
  const old = before.type === 'text' ? boxSettings(before.params) : null;
  const next = before.type === 'text' ? estimateTextBox(after) : null;
  if (old && next) {
    const scale = (right - left) / old.width;
    return [x, y - next.height * scale, x + boxSettings(after)!.width * scale, y];
  }
  return [x, y - (top - bottom), x + (right - left), y];
}

function isFieldType(type: string): boolean {
  return isPlaceable(type) && isFieldKind(type);
}

/** 换掉字段的名字和编号；都没有的话没有 `field`。 */
function withFakeField(
  comp: FakeComp,
  name: string | undefined,
  tab: number | undefined,
): FakeComp {
  const { field: _old, ...rest } = comp;
  const field = { ...(name ? { name } : {}), ...(tab === undefined ? {} : { tab }) };
  return Object.keys(field).length > 0 ? { ...rest, field } : rest;
}

/** 假引擎认“一行”的办法：同一页上的文字对象，竖直方向重叠过半、水平方向的空隙不超过一个字高；组件、识别出来的文字层不算，不能改的对象挡住范围。 */
function lineAround(objects: readonly FakeObject[], clicked: FakeObject): FakeObject[] {
  const [, bottom, , top] = clicked.bbox ?? [0, 0, 0, 0];
  const height = Math.max(1, top - bottom);
  const candidates = objects
    .filter((o) => o.kind === 'text' && !o.comp && !o.ocrText && o.text && o.bbox)
    .filter((o) => {
      const [, b, , t] = o.bbox!;
      return Math.min(t, top) - Math.max(b, bottom) >= 0.5 * Math.min(t - b, height);
    })
    .sort((a, b) => a.bbox![0] - b.bbox![0]);
  const at = candidates.indexOf(clicked);
  if (at < 0) return [clicked];
  const gap = (a: FakeObject, b: FakeObject) => b.bbox![0] - a.bbox![2];
  let from = at;
  let to = at;
  // 不能改的对象（有 `reason`）挡住范围：左右连着的能改的对象才算
  const joins = (a: FakeObject, b: FakeObject) =>
    gap(a, b) <= height && !a.text!.reason && !b.text!.reason;
  while (from > 0 && joins(candidates[from - 1]!, candidates[from]!)) from--;
  while (to < candidates.length - 1 && joins(candidates[to]!, candidates[to + 1]!)) to++;
  return candidates.slice(from, to + 1);
}

/** 一行的字和每个对象占的区间（按码点数）：两个对象之间看着有空格（空隙超过字高的 15%）、两边都没有空白的地方补一个，补的不属于任何一段。 */
function lineLayout(line: readonly FakeObject[]): {
  readonly text: string;
  readonly spans: readonly {
    readonly object: FakeObject;
    readonly start: number;
    readonly end: number;
  }[];
} {
  let text = '';
  let length = 0;
  const spans: { object: FakeObject; start: number; end: number }[] = [];
  line.forEach((object, i) => {
    const content = object.text!.content;
    const previous = line[i - 1];
    if (previous) {
      const [, bottom, , top] = object.bbox!;
      const gap = object.bbox![0] - previous.bbox![2];
      if (gap > 0.15 * (top - bottom) && !/\s$/.test(text) && !/^\s/.test(content)) {
        text += ' ';
        length += 1;
      }
    }
    const size = Array.from(content).length;
    spans.push({ object, start: length, end: length + size });
    text += content;
    length += size;
  });
  return { text, spans };
}

export interface FakePage {
  readonly pageId: number;
  /** 显示尺寸（`page.rotate` 转 90° 时宽高对调） */
  width: number;
  height: number;
  rotate: number;
  /** 可见区域（`page.setCropBox` 改它，显示尺寸跟着变） */
  cropBox: UserBox;
  /** 整个页面；没有就是第一次裁剪之前的 `cropBox` */
  mediaBox?: UserBox;
  objects: FakeObject[];
  /** 为真时这一页通不过保真校验：修改命令被拒绝，校验的结论是“只能叠加内容” */
  overlayOnly?: boolean;
  /**
   * 为真时这一页连添加内容都不行（内容组借用页面资源又补不了、有坏页）：往它上面写的命令一律报 3004，
   * `data.readOnly`；校验结论是“只能叠加内容”加 `readOnly`。整页操作、复制照常。
   */
  readOnly?: boolean;
  /**
   * 保真校验做过没有。和真引擎一样，校验是晚一步的事：页面显示之后引擎空闲时做
   * （测试里调 `finishBackgroundCheck`），或者修改命令、`fidelity.check` 顺带做。
   */
  checked?: boolean;
  /** `ocr.pageKinds` 报的扫描页类型；没有就是普通页面 */
  kind?: OcrPageKind;
  /**
   * 扫描页的内容照哪个旋转角度看是正的：和现在的 `rotate` 不一样时 `ocr.page` 报 `turn`。和 {@link skew} 都没有
   * 的页 `ocr.page` 不认得（照没实现的方法回）
   */
  upright?: number;
  /** 扫描图歪的角度（度，顺时针歪是正的）：`page.deskew` 转过之后跟着变 */
  skew?: number;
  /** `ocr.page` 识别过的样子，再识别同一个样子算取缓存 */
  recognized?: Set<string>;
}

/** 假引擎的缩略图：不管哪一页都是这张 1×1 的白色 PNG（Base64）。 */
export const FAKE_THUMBNAIL =
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8/x8AAwMCAO+ip1sAAAAASUVORK5CYII=';

/** 假引擎给“只能叠加内容”的页报的原因。 */
export const FAKE_OVERLAY_REASON = '重新生成内容流后页面的画面变了';

/** 假引擎给连添加都不行的页（{@link FakePage.readOnly}）报的原因，同真引擎内容组借字体时那一句。 */
export const FAKE_READ_ONLY_REASON = '这一页的内容组借用页面的资源，改了会变样，暂时改不了';

/** 保真校验的结论、原因、是不是连添加都不行。 */
function fakeFidelity(page: FakePage): {
  status: 'ok' | 'overlayOnly';
  reason?: string;
  readOnly?: true;
} {
  if (page.readOnly) {
    return { status: 'overlayOnly', reason: FAKE_READ_ONLY_REASON, readOnly: true };
  }
  return page.overlayOnly
    ? { status: 'overlayOnly', reason: FAKE_OVERLAY_REASON }
    : { status: 'ok' };
}

/** 文件的权限限制：作者不许的几样，和解开它们的权限密码。 */
export interface FakeProtection {
  readonly permissions: DocPermissions;
  readonly ownerPassword: string;
}

/** 每个方法要哪种权限，和引擎的对照表一样，只列假引擎做了的；没列的不查。 */
const NEEDS = new Map<string, PermissionNeed>([
  ...[
    METHOD.EDIT_TRANSFORM,
    METHOD.EDIT_TRANSFORM_EACH,
    METHOD.EDIT_DELETE,
    METHOD.EDIT_PASTE,
    METHOD.EDIT_DUPLICATE,
    METHOD.EDIT_GROUP,
    METHOD.EDIT_UNGROUP,
    METHOD.EDIT_SET_META,
    METHOD.EDIT_EXPLODE_FORM,
    METHOD.EDIT_SET_CLIP,
    METHOD.EDIT_SET_STYLE,
    METHOD.EDIT_Z_ORDER,
    METHOD.EDIT_REGROUP,
    METHOD.EDIT_INSERT_SHAPE,
    METHOD.COMP_PLACE,
    METHOD.COMP_PLACE_IMAGE,
    METHOD.COMP_PLACE_SEAM_SEAL,
    METHOD.COMP_UPDATE,
    METHOD.COMP_SET_FIELD,
    METHOD.COMP_SET_TAB_ORDER,
    METHOD.COMP_DISSOLVE,
    METHOD.EDIT_CROP_IMAGE,
    METHOD.EDIT_REPLACE_IMAGE,
    METHOD.EDIT_SET_TEXT,
    METHOD.EDIT_SET_TEXT_FONT,
  ].map((method) => [method, 'modify'] as const),
  ...[
    METHOD.PAGE_ROTATE,
    METHOD.PAGE_SET_CROP_BOX,
    METHOD.PAGE_DELETE,
    METHOD.PAGE_MOVE,
    METHOD.PAGE_INSERT,
  ].map((method) => [method, 'assemble'] as const),
  ...[
    METHOD.CLIPBOARD_COPY,
    METHOD.OBJ_IMAGE_SOURCE,
    METHOD.OBJ_EXPORT_IMAGE,
    METHOD.RENDER_REGION,
  ].map((method) => [method, 'copy'] as const),
  [METHOD.PAGE_DESKEW, 'modify'] as const,
]);

/** 引擎拒绝时写给用户看的话（《接口协议》2006）。 */
const DENIED: Record<PermissionNeed, string> = {
  modify: '作者不允许修改这份文档',
  assemble: '作者不允许修改这份文档',
  copy: '作者不允许复制这份文档的内容',
  print: '作者不允许打印这份文档',
};

interface FakeDocument {
  readonly docId: number;
  path: string;
  /** 从自动备份恢复的（有没保存的修改） */
  unsaved?: boolean;
  version: number;
  readonly pages: FakePage[];
  /** 用过的最大页面编号：插入的页接着往下排 */
  lastPageId: number;
  /** 拆开内容组排过的最大对象编号：拆出来的对象接着往下排，撤销之后也不重用（和真引擎一样） */
  lastObjectId: number;
  /** 每一页上次告诉界面时有哪些对象（页面编号 → 对象编号）：`doc.changed` 的 `added`、`removed` 和它比出来 */
  readonly told: Map<number, readonly number[]>;
  /** 撤销栈：每一步记下受影响的页，以及怎么撤、怎么重做 */
  readonly undo: Step[];
  readonly redo: Step[];
  /** 文件里定义的色彩空间（编号 → 定义），只在这次打开期间有效 */
  readonly spaces: Map<number, FakeNamedSpace>;
  /** 文件的权限限制；没有限制时没有 */
  readonly protection: FakeProtection | undefined;
  /** 用权限密码解开过了：这次打开期间不再拦 */
  unlocked: boolean;
}

interface Step {
  /** 历史记录里的说法 */
  readonly label: string;
  readonly time?: number;
  readonly pages: readonly number[];
  /** 页面本身变了（旋转）：`doc.changed` 带 `pagesChanged` */
  readonly pagesChanged?: boolean;
  readonly forward: () => void;
  readonly backward: () => void;
}

export class FakeEngine {
  readonly transport = new FakeTransport();
  /** 修改命令的 `doc.changed` 和应答哪个先到界面：两条路没有先后保证，测试里两种都要走 */
  eventFirst = true;
  /** 测试里设了它，`font.system` 就报这个错（读不到系统字体）；设回 null 恢复正常 */
  fontSystemError: RpcError | null = null;
  /** `font.system` 返回的字体；要内置字体时换成 {@link FAKE_FONTS_WITH_BUILTIN} */
  fonts: readonly SystemFont[] = FAKE_FONTS;
  private readonly documents = new Map<number, FakeDocument>();
  private nextDocId = 1;
  private groupIds = 0;
  private clipboard: FakeClipboard | null = null;
  /** 和真引擎一样：记号在进程里不重复、每次随机起头 */
  private readonly tokenBase = Math.random().toString(36).slice(2, 8);
  private copies = 0;
  /** `obj.exportImage` 写过的原图，测试里看写到了哪里 */
  readonly exportedImages: { readonly id: number; readonly path: string }[] = [];

  constructor() {
    this.transport.handle = (method, params) => this.handle(method, params);
  }

  /** 打开一份文档，返回主进程会交给界面的 `DocInfo`。`protection` 是文件的权限限制。 */
  open(
    name: string,
    pages: readonly FakePage[],
    unsaved = false,
    protection?: FakeProtection,
  ): DocInfo {
    const docId = this.nextDocId++;
    const path = `C:\\docs\\${name}`;
    this.documents.set(docId, {
      docId,
      path,
      unsaved,
      version: 0,
      pages: pages.map((page) => ({ ...page, objects: page.objects.map((o) => ({ ...o })) })),
      lastPageId: Math.max(-1, ...pages.map((page) => page.pageId)),
      lastObjectId: Math.max(0, ...pages.flatMap((page) => page.objects.map((o) => o.id))),
      told: new Map(pages.map((page) => [page.pageId, page.objects.map((o) => o.id)])),
      undo: [],
      redo: [],
      spaces: new Map(),
      protection,
      unlocked: false,
    });
    return this.info(docId);
  }

  /**
   * 模拟主进程的 `unlock_document`：权限密码对了这份文档不再拦，返回没有 `permissions` 的 `DocInfo`；不对以
   * `E_PASSWORD_WRONG` 拒绝。
   */
  async unlock(docId: number, password: string): Promise<DocInfo> {
    const document = this.document(docId);
    if (document.protection && password !== document.protection.ownerPassword) {
      throw { code: ERROR_CODE.E_PASSWORD_WRONG, message: '密码不对' };
    }
    document.unlocked = true;
    return this.info(docId);
  }

  /** 在文档里登记一个色彩空间，返回它的编号（对象的 `fillSpace`、`strokeSpace` 用）。 */
  defineSpace(docId: number, space: FakeNamedSpace): number {
    const spaces = this.document(docId).spaces;
    const id = spaces.size + 1;
    spaces.set(id, space);
    return id;
  }

  info(docId: number): DocInfo {
    const document = this.document(docId);
    const first = document.pages[0];
    return {
      docId,
      path: document.path,
      title: document.path.split('\\').pop() ?? '',
      version: document.version,
      pageCount: document.pages.length,
      pageWidth: first?.width ?? 0,
      pageHeight: first?.height ?? 0,
      unsaved: document.unsaved ?? false,
      ...(document.protection && !document.unlocked
        ? { permissions: document.protection.permissions }
        : {}),
    };
  }

  /** 引擎被换掉了：旧文档全部作废，按原样重新打开 `keep` 里的那些（`docId` 是新的，修改和撤销记录都没了）。 */
  restart(
    keep: readonly {
      readonly name: string;
      readonly pages: readonly FakePage[];
      /** 从自动备份重新打开的（真引擎恢复文件里有备份时） */
      readonly unsaved?: boolean;
      readonly protection?: FakeProtection;
    }[],
  ): DocInfo[] {
    // 主进程记着输对过的权限密码：补开时用它，解开过的照样解开着
    const unlocked = new Set(
      [...this.documents.values()].filter((doc) => doc.unlocked).map((doc) => doc.path),
    );
    this.documents.clear();
    this.clipboard = null;
    this.nextDocId += 10;
    return keep.map(({ name, pages, unsaved, protection }) => {
      const opened = this.open(name, pages, unsaved, protection);
      const document = this.document(opened.docId);
      document.unlocked = unlocked.has(document.path);
      return this.info(opened.docId);
    });
  }

  page(docId: number, pageId: number): FakePage {
    const page = this.document(docId).pages.find((p) => p.pageId === pageId);
    if (!page) throw invalid(`页面 ${pageId} 不存在（文档 ${docId}）`);
    return page;
  }

  version(docId: number): number {
    return this.document(docId).version;
  }

  /** 文档的版本号往前走了一步，而界面没有收到 `doc.changed`。用来摆出“界面记的版本号落后”的情形。 */
  advanceVersionSilently(docId: number): void {
    this.document(docId).version += 1;
  }

  /** 引擎空闲下来，把这一页的保真校验做了（真引擎在页面显示之后自己会做），推送 `fidelity.result`。 */
  finishBackgroundCheck(docId: number, pageId: number): void {
    const page = this.page(docId, pageId);
    if (!page.checked) this.check(docId, page);
  }

  /** 校验一页并推送结论。 */
  private check(docId: number, page: FakePage): void {
    page.checked = true;
    const result: FidelityResult = { docId, pageId: page.pageId, ...fakeFidelity(page) };
    // 结论和请求的应答走的是两条路，没有先后保证
    if (this.eventFirst) this.transport.emit(EVENT.FIDELITY_RESULT, result);
    else setTimeout(() => this.transport.emit(EVENT.FIDELITY_RESULT, result), 0);
  }

  private document(docId: number): FakeDocument {
    const document = this.documents.get(docId);
    if (!document) throw invalid(`文档 ${docId} 不存在`);
    return document;
  }

  /** 这个方法要的权限有一样不许时照引擎的样子拒绝（2006，`data.need`）。 */
  private permit(method: string, params: unknown): void {
    const need = NEEDS.get(method);
    const docId = (params as { docId?: number } | null)?.docId;
    if (need === undefined || need === 'print' || docId === undefined) return;
    const document = this.documents.get(docId);
    if (!document?.protection || document.unlocked) return;
    if (document.protection.permissions[need]) return;
    throw { code: ERROR_CODE.E_PERMISSION_DENIED, message: DENIED[need], data: { need } };
  }

  private handle(method: string, params: unknown): unknown {
    this.permit(method, params);
    switch (method) {
      case METHOD.DOC_SNAPSHOT:
        return this.snapshot(params as DocSnapshotParams);
      case METHOD.OBJ_LIST:
        return this.list(params as ObjListParams);
      case METHOD.DOC_CLOSE:
        this.documents.delete((params as { docId: number }).docId);
        return null;
      case METHOD.EDIT_TRANSFORM:
        return this.transform(params as EditTransformParams);
      case METHOD.EDIT_TRANSFORM_EACH:
        return this.transformEach(params as EditTransformEachParams);
      case METHOD.PAGE_ROTATE:
        return this.rotatePages(params as PageRotateParams);
      case METHOD.PAGE_SET_CROP_BOX:
        return this.cropPages(params as PageSetCropBoxParams);
      case METHOD.PAGE_DELETE:
        return this.deletePages(params as PageDeleteParams);
      case METHOD.PAGE_MOVE:
        return this.movePages(params as PageMoveParams);
      case METHOD.PAGE_INSERT:
        return this.insertPage(params as PageInsertParams);
      case METHOD.EDIT_DELETE:
        return this.remove(params as EditDeleteParams);
      case METHOD.CLIPBOARD_COPY:
        return this.copy(params as ClipboardCopyParams);
      case METHOD.EDIT_PASTE:
        return this.paste(params as EditPasteParams);
      case METHOD.EDIT_DUPLICATE:
        return this.duplicate(params as EditDuplicateParams);
      case METHOD.EDIT_GROUP:
        return this.group(params as EditGroupParams);
      case METHOD.EDIT_UNGROUP:
        return this.ungroup(params as EditUngroupParams);
      case METHOD.EDIT_SET_META:
        return this.setMeta(params as EditSetMetaParams);
      case METHOD.EDIT_EXPLODE_FORM:
        return this.explodeForm(params as EditExplodeFormParams);
      case METHOD.EDIT_SET_CLIP:
        return this.setClip(params as EditSetClipParams);
      case METHOD.EDIT_SET_STYLE:
        return this.setStyle(params as EditSetStyleParams);
      case METHOD.EDIT_Z_ORDER:
        return this.reorder(params as EditZOrderParams);
      case METHOD.EDIT_REGROUP:
        return this.regroup(params as EditRegroupParams);
      case METHOD.DOC_SAVE:
        return this.save(params as DocSaveParams);
      case METHOD.EDIT_INSERT_SHAPE:
        return this.insertShape(params as EditInsertShapeParams);
      case METHOD.COMP_PLACE:
        return this.place(params as CompPlaceParams);
      case METHOD.COMP_PLACE_IMAGE:
        return this.placeImage(params as CompPlaceImageParams);
      case METHOD.COMP_PLACE_SEAM_SEAL:
        return this.placeSeamSeal(params as CompPlaceSeamSealParams);
      case METHOD.COMP_UPDATE:
        return this.updateComponent(params as CompUpdateParams);
      case METHOD.COMP_SET_FIELD:
        return this.setField(params as CompSetFieldParams);
      case METHOD.BARCODE_READ:
        return this.barcodeRead(params as BarcodeReadParams);
      case METHOD.TEXT_CHECK_NUMBERS:
        return this.checkNumbers(params as TextCheckNumbersParams);
      case METHOD.COMP_DISSOLVE:
        return this.dissolve(params as CompDissolveParams);
      case METHOD.COMP_SET_TAB_ORDER:
        return this.setTabOrder(params as CompSetTabOrderParams);
      case METHOD.OBJ_GET:
        return this.details(params as ObjGetParams);
      case METHOD.OBJ_IMAGE_CROP:
        return this.imageCrop(params as ObjImageCropParams);
      case METHOD.OBJ_IMAGE_SOURCE:
        return this.imageSource(params as ObjImageSourceParams);
      case METHOD.OBJ_EXPORT_IMAGE:
        return this.exportImage(params as ObjExportImageParams);
      case METHOD.EDIT_CROP_IMAGE:
        return this.cropImage(params as EditCropImageParams);
      case METHOD.EDIT_REPLACE_IMAGE:
        return this.replaceImage(params as EditReplaceImageParams);
      case METHOD.TEXT_LINE:
        return this.textLine(params as TextLineParams);
      case METHOD.TEXT_CHECK_TEXT:
        return this.checkText(params as TextCheckTextParams);
      case METHOD.EDIT_SET_TEXT:
        return this.setText(params as EditSetTextParams);
      case METHOD.EDIT_SET_TEXT_FONT:
        return this.setTextFont(params as EditSetTextFontParams);
      case METHOD.FONT_SYSTEM:
        return this.systemFonts();
      case METHOD.FONT_DOCUMENT:
        return this.documentFonts(params as FontDocumentParams);
      case METHOD.COLOR_DOCUMENT:
        return this.documentColors(params as ColorDocumentParams);
      case METHOD.COLOR_OBJECTS:
        return this.objectColors(params as ColorObjectsParams);
      case METHOD.COLOR_PICK:
        return this.pickColor(params as ColorPickParams);
      case METHOD.COLOR_SHOW:
        return this.showColor(params as ColorShowParams);
      case METHOD.HISTORY_UNDO:
        return this.history(params as HistoryParams, 'undo');
      case METHOD.HISTORY_REDO:
        return this.history(params as HistoryParams, 'redo');
      case METHOD.HISTORY_LIST:
        return this.historyList(params as HistoryParams);
      case METHOD.HISTORY_JUMP:
        return this.jump(params as HistoryJumpParams);
      case METHOD.FIDELITY_CHECK: {
        const { docId, pageIds } = params as FidelityCheckParams;
        // 先确认页都在；已经校验过的页也回一条结论
        const pages = pageIds.map((pageId) => this.page(docId, pageId));
        for (const page of pages) this.check(docId, page);
        return null;
      }
      case METHOD.RENDER_THUMBNAIL: {
        const { docId, pageId, width, height } = params as RenderThumbnailParams;
        const page = this.page(docId, pageId);
        const scale = Math.min(width / page.width, height / page.height);
        const result: RenderThumbnailResult = {
          pageId,
          width: Math.max(1, Math.round(page.width * scale)),
          height: Math.max(1, Math.round(page.height * scale)),
          png: FAKE_THUMBNAIL,
        };
        return result;
      }
      case METHOD.RENDER_REGION:
        return this.renderRegion(params as RenderRegionParams);
      case METHOD.OCR_PAGE_KINDS: {
        const { docId, pageIds } = params as OcrPageKindsParams;
        const result: OcrPageKindsResult = {
          pages: pageIds.map((pageId) => {
            const page = this.page(docId, pageId);
            // 有套打底图的页算一般页面：底图是用来对位的，不识别上面的字
            const backdrop = page.objects.some((object) => object.backdrop);
            return { pageId, kind: backdrop ? 'regular' : (page.kind ?? 'regular') };
          }),
        };
        return result;
      }
      case METHOD.OCR_PAGE:
        return this.ocrPage(params as OcrPageParams);
      case METHOD.PAGE_DESKEW:
        return this.deskewPages(params as PageDeskewParams);
      default:
        throw { code: ERROR_CODE.E_PROTOCOL, message: `假引擎没有实现 ${method}` };
    }
  }

  /**
   * `render.region`（《接口协议》6.3）：和真引擎一样，先查参数、裁到可见区域（这里就是 `cropBox`）、按显示方向算出
   * 像素宽高，超过上限在“画”之前就拒绝；画出来是一张这么大的纯白 PNG。参数不对都报 `E_INVALID_ARGUMENT`，
   * `message` 是给用户看的原因。只读：不动版本号。
   */
  private renderRegion(params: RenderRegionParams): RenderRegionResult {
    const page = this.page(params.docId, params.pageId);
    const { rect, dpi } = params;
    if (!rect.every(Number.isFinite) || !Number.isFinite(dpi)) {
      throw regionInvalid('区域和分辨率要是有限的数');
    }
    // 真引擎在解析参数时就拒绝带小数的 dpi（协议里是整数），说不出具体原因
    if (!Number.isInteger(dpi)) throw regionInvalid('参数不合法');
    if (rect[0] > rect[2] || rect[1] > rect[3]) throw regionInvalid('区域的左右或上下颠倒了');
    if (dpi < RENDER_REGION_DPI_MIN || dpi > RENDER_REGION_DPI_MAX) {
      throw regionInvalid(`分辨率要在 ${RENDER_REGION_DPI_MIN}–${RENDER_REGION_DPI_MAX} dpi 之间`);
    }
    const [left, bottom, right, top] = page.cropBox;
    const clipped: UserBox = [
      Math.max(rect[0], left),
      Math.max(rect[1], bottom),
      Math.min(rect[2], right),
      Math.min(rect[3], top),
    ];
    const userWidth = clipped[2] - clipped[0];
    const userHeight = clipped[3] - clipped[1];
    if (!(userWidth >= 1 && userHeight >= 1)) {
      throw regionInvalid('这一块在页面可见区域之外，或者宽、高不到 1 pt');
    }
    // 转了 90° 或 270° 的页：显示出来的宽是用户空间的高
    const turned = Math.abs(page.rotate % 180) === 90;
    const width = Math.max(1, Math.round(((turned ? userHeight : userWidth) * dpi) / 72));
    const height = Math.max(1, Math.round(((turned ? userWidth : userHeight) * dpi) / 72));
    if (width * height > RENDER_REGION_MAX_PIXELS)
      throw regionInvalid('这一块太大了，请调低分辨率');
    return { pageId: page.pageId, rect: clipped, width, height, png: fakeWhitePng(width, height) };
  }

  private snapshot(params: DocSnapshotParams): DocSnapshot {
    const document = this.document(params.docId);
    const brief = (page: FakePage, index: number): PageInfo => {
      const { status, reason, readOnly } = fakeFidelity(page);
      return {
        pageId: page.pageId,
        index,
        width: page.width,
        height: page.height,
        fidelity: page.checked ? status : 'pending',
        ...(page.checked && reason ? { fidelityReason: reason } : {}),
        ...(page.checked && readOnly ? { readOnly } : {}),
      };
    };
    if (!params.pageIds) {
      return { version: document.version, pages: document.pages.map(brief) };
    }
    return {
      version: document.version,
      pages: params.pageIds.map((pageId) => {
        const page = this.page(params.docId, pageId);
        return {
          ...brief(page, document.pages.indexOf(page)),
          rotate: page.rotate,
          cropBox: [...page.cropBox],
        };
      }),
    };
  }

  private list(params: ObjListParams): ObjectSummary[] {
    const page = this.page(params.docId, params.pageId);
    const limit = Math.min(params.limit ?? 2000, 2000);
    return page.objects.slice(params.offset, params.offset + limit).map((object, i) => ({
      id: object.id,
      kind: object.kind,
      // 和引擎一样：有剪切的给露出来的部分；一点都露不出来的给整个外框、点不中
      ...(object.bbox ? { bbox: [...(visibleBox(object) ?? object.bbox)] as UserBox } : {}),
      z: params.offset + i,
      locked: isLocked(object),
      ...(object.name ? { name: object.name } : {}),
      ...(object.groups?.length ? { groups: object.groups.map((group) => ({ ...group })) } : {}),
      pickable:
        object.backdrop || (object.bbox && !visibleBox(object)) ? false : (object.pickable ?? true),
      ...(object.clip || object.crop ? { clipped: true } : {}),
      ...(object.backdrop ? { backdrop: true } : {}),
      added: isAdded(object),
      ...(object.comp
        ? {
            comp: {
              type: object.comp.type,
              params: { ...object.comp.params },
              ...substitutionOf(object.comp),
              ...textBoxOf(object),
              ...(object.comp.field ? { field: { ...object.comp.field } } : {}),
              // 和引擎一样：太新的不查校验值
              ...(object.comp.modified && !object.comp.tooNew ? { modified: true } : {}),
              ...(object.comp.tooNew ? { tooNew: true } : {}),
            },
          }
        : {}),
      ...(object.image ? { image: { ...object.image } } : {}),
      ...(object.ocrText ? { ocrText: true } : {}),
      ...(object.layer && !object.backdrop ? { layer: object.layer } : {}),
      ...(object.noPrint && !object.backdrop ? { noPrint: true } : {}),
      ...(object.crop ? { cropped: true } : {}),
      // 和引擎一样：画的图形的 bbox 不含描边，另说描边伸出来多少
      ...(object.drawn && object.stroke ? { outset: object.lineWidth ?? 1 } : {}),
      ...(object.comp && isBarcodeType(object.comp.type) && object.linear && isTilted(object.linear)
        ? { tilted: true }
        : {}),
    }));
  }

  /**
   * 找到这些对象所在的页（页在文档里的序号 → 对象）。有不存在的对象，或者所在的页不让改，就报错。锁着的对象不让改；
   * `keepLocked` 是锁定不拦的命令（改组件参数、起名字、解锁），这时只拦套打底图。
   */
  private locate(
    document: FakeDocument,
    baseVersion: number,
    ids: readonly number[],
    keepLocked = false,
  ) {
    if (baseVersion !== document.version) {
      const conflict: RpcError = {
        code: ERROR_CODE.E_VERSION_CONFLICT,
        message: '文档已经被别的操作修改',
      };
      throw conflict;
    }
    const found = new Map<number, FakeObject[]>();
    for (const id of ids) {
      const index = document.pages.findIndex((page) => page.objects.some((o) => o.id === id));
      if (index < 0) throw { code: ERROR_CODE.E_OBJECT_NOT_FOUND, message: '对象不存在' };
      const page = document.pages[index]!;
      const list = found.get(index) ?? [];
      list.push(page.objects.find((o) => o.id === id)!);
      found.set(index, list);
    }
    // 套打底图、锁着的对象：改它的命令整条不做（提示和真引擎一样）
    const all = [...found.values()].flat();
    if (all.some((o) => o.backdrop)) throw lockedError('底图是锁定的，不能修改');
    if (!keepLocked && all.some(isLocked)) throw lockedError('对象已锁定，先解锁再改');
    // 动手之前先校验碰到的页（还没校验过的现在做，结论照样推送）；有一页通不过，整条命令都不做。
    // 只动了新加的组件的页不用校验（连添加都不行的页除外）
    for (const [index, objects] of found) {
      const page = document.pages[index]!;
      if (!page.readOnly && objects.every(isAdded)) continue;
      if (!page.checked) this.check(document.docId, page);
      this.writable(document, page);
      if (page.overlayOnly) {
        throw {
          code: ERROR_CODE.E_PAGE_OVERLAY_ONLY,
          message: '页面保真校验未通过，只能叠加内容',
        };
      }
    }
    return found;
  }

  /**
   * 往一页上写的命令先过这一关（同真引擎的 `writable`）：连添加都不行的页整条不做，原因写在 `message` 里。
   */
  private writable(document: FakeDocument, page: FakePage): void {
    if (!page.readOnly) return;
    const n = document.pages.indexOf(page) + 1;
    const refused: RpcError = {
      code: ERROR_CODE.E_PAGE_OVERLAY_ONLY,
      message: FAKE_READ_ONLY_REASON,
      data: { detail: `第 ${n} 页不能修改原有对象：${FAKE_READ_ONLY_REASON}`, readOnly: true },
    };
    throw refused;
  }

  private transform(params: EditTransformParams): EditResult {
    const document = this.document(params.docId);
    const found = this.locate(document, params.baseVersion, params.ids);
    const objects = [...found.values()].flat();
    const matrices = new Map(objects.map((o) => [o.id, params.matrix]));
    const verb = isTranslation(params.matrix) ? '移动' : '变换';
    return this.applyMatrices(document, found, matrices, `${verb} ${objects.length} 个对象`);
  }

  /** `edit.transformEach`：几组对象各用各的矩阵，要么全做要么全不做，算一步。单位矩阵的项跳过。 */
  private transformEach(params: EditTransformEachParams): EditResult {
    const document = this.document(params.docId);
    const { items } = params;
    if (items.length === 0 || items.some((item) => item.ids.length === 0)) {
      throw invalid('命令没有指定对象');
    }
    if (items.length > TRANSFORM_ITEMS_MAX) {
      throw argumentInvalid(`一次最多变换 ${TRANSFORM_ITEMS_MAX} 项`);
    }
    const ids = items.flatMap((item) => item.ids);
    if (new Set(ids).size !== ids.length) throw argumentInvalid('同一个对象列了两次');
    const matrices = new Map<number, readonly number[]>();
    for (const { ids: members, matrix } of items) {
      if (!isIdentity(matrix)) for (const id of members) matrices.set(id, matrix);
    }
    // 锁着、页只能叠加内容只拦要动的对象；单位矩阵的项里的对象只要在就行
    const found = this.locate(document, params.baseVersion, [...matrices.keys()]);
    const existing = new Set(document.pages.flatMap((page) => page.objects.map((o) => o.id)));
    if (!ids.every((id) => existing.has(id))) {
      throw { code: ERROR_CODE.E_OBJECT_NOT_FOUND, message: '对象不存在' };
    }
    if (matrices.size === 0) return { version: document.version };
    const moved = items.every((item) => isTranslation(item.matrix)) ? '移动' : '变换';
    const verbs = { transform: moved, align: '对齐', distribute: '分布', flip: '翻转' };
    const label = `${verbs[params.label ?? 'transform']} ${matrices.size} 个对象`;
    return this.applyMatrices(document, found, matrices, label);
  }

  /** 按各自的矩阵挪对象（剪切跟着一起变）。条码翻不了、斜不了，有一个就整条不做。 */
  private applyMatrices(
    document: FakeDocument,
    found: ReadonlyMap<number, readonly FakeObject[]>,
    matrices: ReadonlyMap<number, readonly number[]>,
    label: string,
  ): EditResult {
    const pages = [...found].filter(([, list]) => list.some((o) => matrices.has(o.id)));
    const objects = pages.flatMap(([, list]) => list.filter((o) => matrices.has(o.id)));
    for (const object of objects) {
      if (!object.comp || !isBarcodeType(object.comp.type)) continue;
      const refusal = barcodeRefusal(object.linear ?? [1, 0, 0, 1], matrices.get(object.id)!);
      if (refusal) throw distortInvalid(refusal);
    }
    const before = objects.map((o) => ({ bbox: o.bbox, clip: o.clip, linear: o.linear }));
    const after = objects.map((o) => {
      const matrix = matrices.get(o.id)!;
      return {
        bbox: o.bbox ? transformBox(matrix, o.bbox) : null,
        clip: o.clip ? transformBox(matrix, o.clip) : undefined,
        linear: transformLinear(o.linear ?? [1, 0, 0, 1], matrix),
      };
    });
    const set = (boxes: typeof before) =>
      objects.forEach((object, i) => {
        object.bbox = boxes[i]!.bbox;
        object.clip = boxes[i]!.clip;
        object.linear = boxes[i]!.linear;
      });
    return this.commit(document, {
      label,
      pages: pages.map(([index]) => index),
      forward: () => set(after),
      backward: () => set(before),
    });
  }

  /**
   * `edit.setClip`：剪切只按外框算（形状的外框就是剪切范围），对象原来有剪切的取两个框的交集。拒绝的情况和接口约定
   * 一样，和真引擎一样 `message` 是给用户看的原因。
   */
  private setClip(params: EditSetClipParams): EditResult {
    const document = this.document(params.docId);
    const { ids, shape: shapeId } = params;
    if (ids.length === 0 || new Set(ids).size !== ids.length) {
      throw clipInvalid('要剪切的对象不能是空的，也不能重复');
    }
    if (shapeId !== null && ids.includes(shapeId)) throw clipInvalid('形状不能同时被剪切');
    const all = shapeId === null ? ids : [...ids, shapeId];
    const found = this.locate(document, params.baseVersion, all);
    if (found.size !== 1) throw clipInvalid('要剪切的对象和形状要在同一页上');
    const index = [...found.keys()][0]!;
    const page = document.pages[index]!;
    const targets = ids.map((id) => page.objects.find((object) => object.id === id)!);
    if (targets.some((object) => object.comp)) {
      throw clipInvalid('条码、文本这些按参数生成的组件不能剪切');
    }
    if (shapeId === null) return this.releaseClip(document, index, targets);

    const shape = page.objects.find((object) => object.id === shapeId)!;
    if (shape.kind !== 'path' || shape.comp) throw clipInvalid('用来剪切的要是形状（路径）');
    if (shape.clip) throw clipInvalid('这个形状自己被剪切着，先去掉它的剪切');
    const area = shape.bbox;
    if (!area || area[2] - area[0] < 0.01 || area[3] - area[1] < 0.01) {
      throw clipInvalid('这个形状围不出面（直线，或者宽、高几乎是 0），不能用来剪切');
    }
    const before = targets.map((object) => object.clip);
    // 原来就有剪切的两个一起起作用；null 是两个框没有重叠
    const after = before.map((clip) => (clip ? intersectBoxes(clip, area) : area));
    const unseen = targets.some((object, i) => {
      const clip = after[i];
      return !clip || (object.bbox !== null && !intersectBoxes(object.bbox, clip));
    });
    if (unseen) throw clipInvalid('有对象剪完一点都露不出来');
    const at = page.objects.indexOf(shape);
    return this.commit(document, {
      label: `用形状剪切 ${targets.length} 个对象`,
      pages: [index],
      forward: () => {
        targets.forEach((object, i) => (object.clip = after[i]!));
        page.objects.splice(page.objects.indexOf(shape), 1);
      },
      backward: () => {
        targets.forEach((object, i) => (object.clip = before[i]));
        page.objects.splice(at, 0, shape);
      },
    });
  }

  /** 去掉剪切：没有剪切的跳过；裁剪过的图恢复整张。 */
  private releaseClip(
    document: FakeDocument,
    index: number,
    targets: readonly FakeObject[],
  ): EditResult {
    const clipped = targets.filter((object) => object.clip || object.crop);
    if (clipped.length === 0) throw clipInvalid('选中的对象没有剪切');
    const before = clipped.map(({ bbox, clip, crop }) => ({ bbox, clip, crop }));
    const after = before.map(({ bbox, crop }) => ({
      bbox: crop && bbox ? wholeImageBox(bbox, crop) : bbox,
      clip: undefined,
      crop: undefined,
    }));
    const set = (states: readonly (typeof before)[number][]) =>
      clipped.forEach((object, i) => {
        object.bbox = states[i]!.bbox;
        object.clip = states[i]!.clip;
        object.crop = states[i]!.crop;
      });
    return this.commit(document, {
      label: `去掉 ${clipped.length} 个对象的剪切`,
      pages: [index],
      forward: () => set(after),
      backward: () => set(before),
    });
  }

  /** 调整层级。假引擎里没有内容流，不会因为跨流被拒绝；顺序本来就是那样时不推送、版本号不变。 */
  private reorder(params: EditZOrderParams): EditResult {
    const document = this.document(params.docId);
    // 和真引擎一样：index 要给值
    if (params.op === 'index' && params.index === undefined)
      throw invalid('op 为 index 时要给 index');
    const found = this.locate(document, params.baseVersion, params.ids);
    const op = params.op === 'index' ? { index: params.index! } : params.op;
    const selected = new Set([...found.values()].flat());
    const before = new Map(
      [...found.keys()].map((index) => [index, [...document.pages[index]!.objects]]),
    );
    const after = new Map(
      [...before].map(([index, objects]) => [
        index,
        arrangeZOrderAbove(objects, selected, op, (object) => object.backdrop === true),
      ]),
    );
    const moved = [...after].filter(([index, objects]) =>
      objects.some((object, i) => object !== before.get(index)![i]),
    );
    if (moved.length === 0) return { version: document.version };
    return this.commit(document, {
      label: `调整层级（${params.op}）`,
      pages: moved.map(([index]) => index),
      forward: () => {
        for (const [index, objects] of moved) document.pages[index]!.objects = [...objects];
      },
      backward: () => {
        for (const [index] of moved) document.pages[index]!.objects = [...before.get(index)!];
      },
    });
  }

  /**
   * 和真引擎一样一次改一样：填充色谁都认；描边、线宽、线型、去掉填充或描边只认路径；不透明度是路径的（0–1），或者
   * 图片印章、签名的（0.3–1）。里面有不认的对象时整条不做。
   */
  private setStyle(params: EditSetStyleParams): EditResult {
    const document = this.document(params.docId);
    const given = [
      params.fill,
      params.opacity,
      params.stroke,
      params.noFill || null,
      params.noStroke || null,
      params.lineWidth,
      params.dash,
      params.blendMode,
    ].filter((value) => value != null).length;
    if (given === 0) throw invalid('没有给出要改的样式');
    if (given > 1) throw invalid('一次只能改一种样式');
    if (params.blendMode != null) {
      return this.setBlendMode(document, params.baseVersion, params.ids, params.blendMode);
    }
    if (params.opacity != null) {
      const targets = document.pages
        .flatMap((page) => page.objects)
        .filter((o) => params.ids.includes(o.id));
      if (!targets.every(isPath)) {
        return this.setOpacity(document, params.baseVersion, params.ids, params.opacity);
      }
    }
    const found = this.locate(document, params.baseVersion, params.ids);
    const objects = [...found.values()].flat();
    if (objects.some((object) => object.comp?.tooNew)) throw tooNew();
    if (params.fill == null && !objects.every(isPath)) throw styleInvalid('只能改路径的样式');
    const change = this.styleChange(document, params, objects);
    const before = objects.map(
      ({ fill, stroke, fillSpace, strokeSpace, lineWidth, dash, opacity }) => ({
        fill,
        stroke,
        fillSpace,
        strokeSpace,
        lineWidth,
        dash,
        opacity,
      }),
    );
    return this.commit(document, {
      label: `改 ${objects.length} 个对象的${change.label}`,
      pages: [...found.keys()],
      forward: () => {
        for (const object of objects) Object.assign(object, change.patch(object));
      },
      backward: () =>
        objects.forEach((object, i) => {
          Object.assign(object, before[i]);
        }),
    });
  }

  /** 混合模式：路径、文字、图像、内容组能改；本来就是这个值时什么也不做。 */
  private setBlendMode(
    document: FakeDocument,
    baseVersion: number,
    ids: readonly number[],
    blendMode: BlendMode,
  ): EditResult {
    const found = this.locate(document, baseVersion, ids);
    const objects = [...found.values()].flat();
    if (!objects.every(canBlend)) throw styleInvalid('组件、印章、签名的混合模式不能改');
    if (objects.every((object) => (object.blendMode ?? 'normal') === blendMode)) {
      return { version: document.version };
    }
    const before = objects.map((object) => object.blendMode);
    return this.commit(document, {
      label: '混合模式',
      pages: [...found.keys()],
      forward: () => {
        for (const object of objects) object.blendMode = blendMode;
      },
      backward: () =>
        objects.forEach((object, i) => {
          object.blendMode = before[i];
        }),
    });
  }

  /**
   * 这条命令往对象上改什么，历史记录里叫什么；改了之后会看不见、超出范围的不收。填充色用到不是路径的对象（文字、
   * 组件）上时换成看到的 RGB。
   */
  private styleChange(
    document: FakeDocument,
    params: EditSetStyleParams,
    objects: readonly FakeObject[],
  ): { readonly label: string; readonly patch: (object: FakeObject) => Partial<FakeObject> } {
    if (params.fill != null) {
      const color = params.fill;
      checkColor(color, document.spaces);
      const rgb: Color = {
        space: 'rgb',
        components: seenRgb(color, document.spaces).map((value) => value / 255),
      };
      return {
        label: '填充色',
        patch: (object) =>
          paintPatch('fill', isPath(object) || color.space === 'rgb' ? color : rgb),
      };
    }
    if (params.stroke != null) {
      const color = params.stroke;
      checkColor(color, document.spaces);
      return { label: '描边色', patch: () => paintPatch('stroke', color) };
    }
    if (params.noFill) {
      if (objects.some((o) => !o.stroke)) throw styleInvalid('没有描边的路径不能去掉填充');
      return { label: '填充色', patch: () => ({ fill: undefined, fillSpace: undefined }) };
    }
    if (params.noStroke) {
      if (objects.some((o) => !o.fill)) throw styleInvalid('没有填充的路径不能去掉描边');
      return { label: '描边色', patch: () => ({ stroke: undefined, strokeSpace: undefined }) };
    }
    if (params.lineWidth != null) {
      const lineWidth = params.lineWidth;
      checkLineWidth(lineWidth);
      return { label: '线宽', patch: () => ({ lineWidth }) };
    }
    if (params.dash != null) {
      const dash = params.dash;
      if (dash === 'custom') throw invalid('线型不能写 custom');
      return { label: '线型', patch: () => ({ dash }) };
    }
    const opacity = params.opacity ?? 1;
    if (opacity < 0 || opacity > 1) throw styleInvalid('不透明度应在 0%–100% 之间');
    return { label: '不透明度', patch: () => ({ opacity }) };
  }

  /**
   * 画一个形状：路径的包围盒和真引擎一样算上描边（线宽的一半）。坐标是页面显示出来的样子，这里换到 PDF 用户空间。
   * 只能叠加内容的页上也能画。
   */
  private insertShape(params: EditInsertShapeParams): CompPlaceResult {
    const document = this.document(params.docId);
    this.checkVersion(document, params.baseVersion);
    const page = this.page(params.docId, params.pageId);
    this.writable(document, page);
    const { shape, style, from, to } = params;
    const line = shape === 'line';
    if (!style.fill && !style.stroke) throw invalid('填充、描边至少要有一样');
    if (line && !style.stroke) throw invalid('直线要有描边');
    if (style.fill) checkColor(style.fill, document.spaces);
    if (style.stroke) checkColor(style.stroke, document.spaces);
    checkLineWidth(style.lineWidth);
    if (style.dash === 'custom') throw invalid('线型不能写 custom');
    if (style.opacity < 0 || style.opacity > 1) throw invalid('不透明度应在 0–1 之间');
    const inside = ([x, y]: [number, number]) =>
      x >= -0.01 && y >= -0.01 && x <= page.width + 0.01 && y <= page.height + 0.01;
    if (!inside(from) || !inside(to)) throw invalid('坐标超出页面');
    const box = rectFromPoints({ x: from[0], y: from[1] }, { x: to[0], y: to[1] });
    if (line ? box.width === 0 && box.height === 0 : box.width === 0 || box.height === 0) {
      throw invalid('形状太小');
    }
    const back = invertMatrix(displayMatrix({ cropBox: page.cropBox, rotate: page.rotate }))!;
    const user = transformRect(back, box);
    const id = Math.max(0, ...document.pages.flatMap((p) => p.objects.map((o) => o.id))) + 1;
    const object: FakeObject = {
      id,
      kind: 'path',
      bbox: [user.x, user.y, user.x + user.width, user.y + user.height],
      ...(style.fill && !line ? paintPatch('fill', style.fill) : {}),
      ...(style.stroke ? paintPatch('stroke', style.stroke) : {}),
      lineWidth: style.lineWidth,
      dash: style.dash,
      opacity: style.opacity,
      drawn: true,
    };
    const index = document.pages.indexOf(page);
    const result = this.commit(document, {
      label: '画形状',
      pages: [index],
      forward: () => page.objects.push(object),
      backward: () => {
        page.objects = page.objects.filter((o) => o !== object);
      },
    });
    return { compId: id, version: result.version, checks: [] };
  }

  /**
   * 删除。`withSeamGroup` 为真时，`ids` 里是骑缝章分片的，同一组在整份文档里的其他分片（别的页上的，界面不一定
   * 载入过）也一起删，还是一条命令；多出来的分片和 `ids` 里的一样按 `locate` 的规矩查。
   */
  private remove(params: EditDeleteParams): EditResult {
    const document = this.document(params.docId);
    const ids = params.withSeamGroup ? this.withSeamGroups(document, params.ids) : params.ids;
    const found = this.locate(document, params.baseVersion, ids);
    const before = new Map(
      [...found.keys()].map((index) => [index, [...document.pages[index]!.objects]]),
    );
    const gone = new Set(ids);
    return this.commit(document, {
      label: `删除 ${gone.size} 个对象`,
      pages: [...found.keys()],
      forward: () => {
        for (const index of found.keys()) {
          const page = document.pages[index]!;
          page.objects = page.objects.filter((o) => !gone.has(o.id));
        }
      },
      backward: () => {
        for (const [index, objects] of before) document.pages[index]!.objects = [...objects];
      },
    });
  }

  /** `ids` 加上和它们同一组的骑缝章分片（整份文档里找）；`ids` 里不是分片的、不存在的原样留着。 */
  private withSeamGroups(document: FakeDocument, ids: readonly number[]): number[] {
    const objects = document.pages.flatMap((page) => page.objects);
    const groups = new Set(
      ids.flatMap((id) => objects.find((o) => o.id === id)?.image?.seam?.group ?? []),
    );
    const members = objects
      .filter((o) => o.image?.seam !== undefined && groups.has(o.image.seam.group))
      .map((o) => o.id);
    return [...new Set([...ids, ...members])];
  }

  /**
   * 能复制的对象，按层级从下到上。照约定拒绝：空的、重复的、没有的、不在一页的、套打底图（3003）、识别出的文字层。
   */
  private copyable(document: FakeDocument, ids: readonly number[]) {
    if (ids.length === 0 || new Set(ids).size !== ids.length) {
      throw pasteInvalid('要复制的对象不能是空的，也不能重复');
    }
    const pages = ids.map((id) =>
      document.pages.find((page) => page.objects.some((o) => o.id === id)),
    );
    if (pages.some((page) => !page)) {
      throw { code: ERROR_CODE.E_OBJECT_NOT_FOUND, message: '对象不存在' };
    }
    const page = pages[0]!;
    if (pages.some((each) => each !== page)) throw pasteInvalid('要复制的对象要在同一页上');
    const wanted = new Set(ids);
    const objects = page.objects.filter((o) => wanted.has(o.id));
    if (objects.some((o) => o.backdrop)) {
      throw { code: ERROR_CODE.E_OBJECT_LOCKED, message: '套打底图不能复制' };
    }
    if (objects.some((o) => o.ocrText)) throw pasteInvalid('识别出的文字层不能复制');
    return { page, objects };
  }

  /** 新编组的编号（8 位十六进制） */
  private nextGroupId(): string {
    return (++this.groupIds).toString(16).padStart(8, '0');
  }

  /** `edit.group`：同一页上至少两个对象，里面碰到已有的组要整组带上；新组套在外面。 */
  private group(params: EditGroupParams): EditGroupResult {
    const document = this.document(params.docId);
    const { ids } = params;
    if (ids.length < 2 || new Set(ids).size !== ids.length) {
      throw groupInvalid('至少要选两个对象才能编组');
    }
    const found = this.locate(document, params.baseVersion, ids);
    if (found.size !== 1) throw groupInvalid('只能把同一页上的对象编成一组');
    const [index, objects] = [...found][0]!;
    if (objects.some((object) => object.ocrText)) throw groupInvalid('识别出来的文字层不能编组');
    const wanted = new Set(ids);
    const touched = new Set(objects.flatMap((o) => o.groups?.map((group) => group.id) ?? []));
    const rest = document.pages[index]!.objects.filter((o) => !wanted.has(o.id));
    if (rest.some((o) => o.groups?.some((group) => touched.has(group.id)))) {
      throw groupInvalid('编组里的对象要一起选上');
    }
    const group = this.nextGroupId();
    const before = objects.map((object) => object.groups);
    const result = this.commit(document, {
      label: `编组 ${objects.length} 个对象`,
      pages: [index],
      forward: () => {
        for (const object of objects) object.groups = [{ id: group }, ...(object.groups ?? [])];
      },
      backward: () => objects.forEach((object, i) => (object.groups = before[i])),
    });
    return { version: result.version, group };
  }

  /** `edit.ungroup`：去掉这些对象各自最外层的组，整组都去掉。 */
  private ungroup(params: EditUngroupParams): EditResult {
    const document = this.document(params.docId);
    const found = this.locate(document, params.baseVersion, params.ids);
    const members: FakeObject[] = [];
    const pages: number[] = [];
    for (const [index, objects] of found) {
      const outer = new Set(objects.flatMap((o) => o.groups?.[0]?.id ?? []));
      if (outer.size === 0) continue;
      const all = document.pages[index]!.objects.filter((o) => outer.has(o.groups?.[0]?.id ?? ''));
      // 整组都要改：有锁着的、原有的成员也不行
      this.locate(
        document,
        params.baseVersion,
        all.map((o) => o.id),
      );
      members.push(...all);
      pages.push(index);
    }
    if (members.length === 0) throw groupInvalid('选中的对象不在编组里');
    const before = members.map((object) => object.groups);
    return this.commit(document, {
      label: '取消编组',
      pages,
      forward: () => {
        for (const object of members) {
          const inner = object.groups!.slice(1);
          object.groups = inner.length > 0 ? inner : undefined;
        }
      },
      backward: () => members.forEach((object, i) => (object.groups = before[i])),
    });
  }

  /**
   * `edit.regroup`：把 `ids` 从组 `from` 里拿出来、放进组 `into`，同时放到第 `index` 层（《接口协议》6.5）。顺序、归属
   * 都没变时什么也不做。
   */
  private regroup(params: EditRegroupParams): EditResult {
    const document = this.document(params.docId);
    const { ids, from, into } = params;
    if (ids.length === 0 || new Set(ids).size !== ids.length) {
      throw groupInvalid('要挪的对象不能是空的，也不能重复');
    }
    const found = this.locate(document, params.baseVersion, ids);
    if (found.size !== 1) throw groupInvalid('只能挪同一页上的对象');
    const [index, objects] = [...found][0]!;
    const page = document.pages[index]!;
    const wanted = new Set(ids);
    if (objects.some((object) => object.ocrText)) throw groupInvalid('识别出来的文字层不能编组');
    const chain = (object: FakeObject) => object.groups ?? [];
    const depth = (object: FakeObject) =>
      from === null ? -1 : chain(object).findIndex((group) => group.id === from);
    if (from !== null && objects.some((object) => depth(object) < 0)) {
      throw groupInvalid('这些对象不在这一组里');
    }
    // `from` 里面的小组（`from` 是 null 时是最外层的组）整个跟着走
    const inner = new Set(
      objects.flatMap((object) => chain(object).slice(depth(object) + 1)).map((g) => g.id),
    );
    const rest = page.objects.filter((object) => !wanted.has(object.id));
    if (rest.some((object) => chain(object).some((group) => inner.has(group.id)))) {
      throw groupInvalid('编组里的对象要一起选上');
    }
    let path: NonNullable<FakeObject['groups']> = [];
    if (into !== null) {
      if (inner.has(into)) throw groupInvalid('不能把编组放进它自己里面');
      const member = page.objects.find((object) =>
        chain(object).some((group) => group.id === into),
      );
      if (!member) throw groupInvalid(`编组 ${into} 不存在`);
      path = chain(member).slice(0, chain(member).findIndex((group) => group.id === into) + 1);
    }
    const source = from === null ? [] : chain(objects[0]!).slice(0, depth(objects[0]!) + 1);
    if ([...source, ...path].some((group) => group.locked))
      throw lockedError('编组锁着，先解锁再改');
    const before = [...page.objects];
    const groupsBefore = objects.map((object) => object.groups);
    const after = objects.map((object) => {
      const next = [...path, ...chain(object).slice(depth(object) + 1)];
      return next.length > 0 ? next : undefined;
    });
    const order = arrangeZOrderAbove(
      before,
      new Set(objects),
      { index: params.index },
      (object) => object.backdrop === true,
    );
    const key = (groups: FakeObject['groups']) => (groups ?? []).map((group) => group.id).join('/');
    const same =
      order.every((object, i) => object === before[i]) &&
      after.every((groups, i) => key(groups) === key(groupsBefore[i]));
    if (same) return { version: document.version };
    return this.commit(document, {
      label: into === null && from !== null ? '移出编组' : into === from ? '调整层级' : '移进编组',
      pages: [index],
      forward: () => {
        objects.forEach((object, i) => (object.groups = after[i]));
        page.objects = [...order];
      },
      backward: () => {
        objects.forEach((object, i) => (object.groups = groupsBefore[i]));
        page.objects = [...before];
      },
    });
  }

  /** `edit.setMeta`：改对象自己的名字、锁定、打不打印，或者一个组的名字、锁定。和现在一样时版本号不变。 */
  private setMeta(params: EditSetMetaParams): EditResult {
    const document = this.document(params.docId);
    const { group } = params;
    if ((params.ids === undefined) === (group === undefined)) {
      throw groupInvalid('ids、group 要正好给一个');
    }
    if (params.name === undefined && params.locked === undefined && params.noPrint === undefined) {
      throw groupInvalid('name、locked、noPrint 至少给一个');
    }
    if (group && params.noPrint !== undefined) throw groupInvalid('noPrint 只能和 ids 一起给');
    const name = params.name?.replace(/\p{Cc}/gu, '').trim();
    if (name !== undefined && Array.from(name).length > OBJECT_NAME_MAX_CHARS) {
      throw groupInvalid(`名字最长 ${OBJECT_NAME_MAX_CHARS} 个字`);
    }
    const ids =
      params.ids ??
      this.page(params.docId, group!.pageId)
        .objects.filter((o) => o.groups?.some((each) => each.id === group!.id))
        .map((o) => o.id);
    if (ids.length === 0) throw { code: ERROR_CODE.E_OBJECT_NOT_FOUND, message: '对象不存在' };
    const found = this.locate(document, params.baseVersion, ids, true);
    if (found.size !== 1) throw groupInvalid('只能一起改同一页上的对象');
    const [index, objects] = [...found][0]!;
    if (objects.some((object) => object.ocrText)) {
      throw groupInvalid(group ? '识别出来的文字层不能改编组' : '识别出来的文字层不能改名字、锁定');
    }
    const read = (object: FakeObject) => ({
      name: object.name,
      locked: object.locked,
      noPrint: object.noPrint,
      groups: object.groups,
    });
    const before = objects.map(read);
    const after = objects.map((object) => {
      if (!group) {
        return {
          name: name === undefined ? object.name : name || undefined,
          locked: params.locked ?? object.locked,
          noPrint: params.noPrint ?? object.noPrint,
          groups: object.groups,
        };
      }
      return {
        ...read(object),
        groups: object.groups!.map((each): GroupInfo => {
          if (each.id !== group.id) return each;
          const label = name ?? each.name;
          const locked = params.locked ?? each.locked;
          return { id: each.id, ...(label ? { name: label } : {}), ...(locked ? { locked } : {}) };
        }),
      };
    });
    const same = (a: ReturnType<typeof read>, b: ReturnType<typeof read>) =>
      (a.name ?? '') === (b.name ?? '') &&
      Boolean(a.locked) === Boolean(b.locked) &&
      Boolean(a.noPrint) === Boolean(b.noPrint) &&
      JSON.stringify(a.groups ?? []) === JSON.stringify(b.groups ?? []);
    const changed = before.filter((state, i) => !same(state, after[i]!)).length;
    if (changed === 0) return { version: document.version };
    const apply = (states: readonly ReturnType<typeof read>[]) =>
      objects.forEach((object, i) => Object.assign(object, states[i]!));
    const printOnly = name === undefined && params.locked === undefined;
    return this.commit(document, {
      label: printOnly
        ? params.noPrint
          ? '设为不打印'
          : '恢复打印'
        : metaLabel(Boolean(group), name !== undefined, params.locked, changed),
      pages: [index],
      forward: () => apply(after),
      backward: () => apply(before),
    });
  }

  /** `clipboard.copy`：照抄一份放进剪贴板，不改文档。只能添加内容的页也能复制。 */
  private copy(params: ClipboardCopyParams): ClipboardInfo {
    const document = this.document(params.docId);
    const { page, objects } = this.copyable(document, params.ids);
    const bounds = unionBoxes(objects.map((o) => visibleBox(o) ?? o.bbox ?? [0, 0, 0, 0]));
    const token = `fake-${this.tokenBase}-${++this.copies}`;
    this.clipboard = {
      token,
      objects: wholeGroupsOnly(page, objects).map(copyOf),
      display: displayMatrix({ cropBox: page.cropBox, rotate: page.rotate }),
      bounds,
    };
    return { token, count: objects.length, bounds };
  }

  /** `edit.paste`：放在最上面，`at` 是外框中心；省略是原位（按显示出来的位置和方向）。 */
  private paste(params: EditPasteParams): EditPasteResult {
    const document = this.document(params.docId);
    this.checkVersion(document, params.baseVersion);
    const clipboard = this.clipboard;
    if (!clipboard || clipboard.token !== params.token) {
      throw pasteInvalid('剪贴板里的内容已经没有了，请重新复制');
    }
    const page = this.page(params.docId, params.pageId);
    this.writable(document, page);
    const display = displayMatrix({ cropBox: page.cropBox, rotate: page.rotate });
    const [left, bottom, right, top] = clipboard.bounds;
    const shown = transformRect(clipboard.display, {
      x: left,
      y: bottom,
      width: right - left,
      height: top - bottom,
    });
    let shift = { x: 0, y: 0 };
    if (params.at) {
      const at = applyMatrix(display, params.at[0], params.at[1]);
      shift = { x: at.x - shown.x - shown.width / 2, y: at.y - shown.y - shown.height / 2 };
    }
    // 复制那页的用户空间 → 显示出来的位置 → 挪 → 这一页的用户空间
    const matrix = composeMatrix(
      composeMatrix(clipboard.display, [1, 0, 0, 1, shift.x, shift.y]),
      invertMatrix(display)!,
    );
    return this.insertCopies(document, page, clipboard.objects, matrix, '粘贴');
  }

  /** `edit.duplicate`：同一页上复制一份、挪 `offset`，放在最上面，不动剪贴板。 */
  private duplicate(params: EditDuplicateParams): EditPasteResult {
    const document = this.document(params.docId);
    this.checkVersion(document, params.baseVersion);
    const { page, objects } = this.copyable(document, params.ids);
    this.writable(document, page);
    const [dx, dy] = params.offset;
    const copies = wholeGroupsOnly(page, objects).map(copyOf);
    return this.insertCopies(document, page, copies, [1, 0, 0, 1, dx, dy], '复制');
  }

  private insertCopies(
    document: FakeDocument,
    page: FakePage,
    copies: readonly FakeChild[],
    matrix: Matrix,
    verb: '粘贴' | '复制',
  ): EditPasteResult {
    const live = document.pages.flatMap((p) => p.objects.map((o) => o.id));
    const first = Math.max(document.lastObjectId, ...live) + 1;
    document.lastObjectId = first + copies.length - 1;
    // 整组粘出来的编成新的一组（换新编号，套组照套），组的锁不带
    const renamed = new Map<string, string>();
    const regroup = (group: GroupInfo): GroupInfo => {
      const id = renamed.get(group.id) ?? this.nextGroupId();
      renamed.set(group.id, id);
      return { id, ...(group.name ? { name: group.name } : {}) };
    };
    const added = copies.map((copy, i): FakeObject => ({
      ...copy,
      ...(copy.groups ? { groups: copy.groups.map(regroup) } : {}),
      id: first + i,
      bbox: copy.bbox ? transformBox(matrix, copy.bbox) : null,
      ...(copy.clip ? { clip: transformBox(matrix, copy.clip) } : {}),
    }));
    const result = this.commit(document, {
      label: `${verb} ${added.length} 个对象`,
      pages: [document.pages.indexOf(page)],
      forward: () => page.objects.push(...added),
      backward: () => {
        page.objects = page.objects.filter((o) => !added.includes(o));
      },
    });
    return { version: result.version, ids: added.map((o) => o.id) };
  }

  /**
   * 拆开内容组：它在页面上的位置换成里面的对象（原来的先后），编号接着往下排、不重用撤销掉的。撤销把内容组（编号还是
   * 原来的）放回原位，重做放回同一批对象（编号不变）。拒绝的情形、错误码和说法照《内容组拆开接口约定》；
   * 校验用 `wontLookSame` 代替（真引擎要把页面重新生成、渲染、比对）。拒绝时文档、历史记录、版本号都不变。
   */
  private explodeForm(params: EditExplodeFormParams): EditExplodeFormResult {
    const document = this.document(params.docId);
    const [index, [object]] = [...this.locate(document, params.baseVersion, [params.id])][0]!;
    if (!object) throw { code: ERROR_CODE.E_OBJECT_NOT_FOUND, message: '对象不存在' };
    const page = document.pages[index]!;
    if (object.comp) throw notExplodable('这是一个组件，请在属性面板里改它的参数');
    if (object.kind !== 'form') {
      const error: RpcError = {
        code: ERROR_CODE.E_INVALID_ARGUMENT,
        message: '这个对象不是内容组',
      };
      throw error;
    }
    if (object.ocrText) throw notExplodable('识别出来的文字层不能拆开');
    const children = object.form?.children ?? [];
    if (children.length === 0) throw notExplodable('这个内容组是空的');
    if (children.length > FORM_EXPLODE_MAX_OBJECTS) {
      throw notExplodable(`这个内容组里有 ${children.length} 个对象，太多了，不能拆开`);
    }
    const reason = object.form?.wontLookSame;
    if (reason !== undefined) {
      throw notExplodable(`拆开后外观会变，不能拆开这个内容组（${reason}）`);
    }

    const live = document.pages.flatMap((p) => p.objects.map((o) => o.id));
    const first = Math.max(document.lastObjectId, ...live) + 1;
    document.lastObjectId = first + children.length - 1;
    // 拆出来的对象还在原来内容组所在的编组里
    const exploded = children.map((child, i): FakeObject => ({
      ...child,
      ...(object.groups ? { groups: [...object.groups, ...(child.groups ?? [])] } : {}),
      ...(object.noPrint ? { noPrint: true } : {}),
      id: first + i,
    }));
    const result = this.commit(document, {
      label: '拆开内容组',
      pages: [index],
      forward: () => page.objects.splice(page.objects.indexOf(object), 1, ...exploded),
      backward: () =>
        page.objects.splice(page.objects.indexOf(exploded[0]!), exploded.length, object),
    });
    return { version: result.version, ids: exploded.map((o) => o.id) };
  }

  /**
   * `comp.dissolve`：去掉组件标记。单个文字对象的组件（日期等）只去掉标记，编号不变；别的拆成两个对象（条和字）
   * 编成一组，组带上原来的名字；`keptWhole` 的留成内容组。不是组件的不动；一个组件都没有报 3005。一步撤销。
   */
  private dissolve({ docId, baseVersion, ids }: CompDissolveParams): CompDissolveResult {
    const document = this.document(docId);
    const found = this.locate(document, baseVersion, ids);
    // 从下到上
    const targets = [...found.keys()]
      .sort((a, b) => a - b)
      .flatMap((index) =>
        document.pages[index]!.objects.filter((o) => o.comp && ids.includes(o.id)).map(
          (object) => ({ index, object }),
        ),
      );
    if (targets.length === 0) throw argumentInvalid('选中的对象里没有组件');
    let last = Math.max(
      document.lastObjectId,
      ...document.pages.flatMap((p) => p.objects.map((o) => o.id)),
    );
    let keptWhole = 0;
    const replaced = targets.map(({ index, object }) => {
      const { comp, name, ...rest } = object;
      let parts: FakeObject[];
      if (object.kind === 'text' || object.keptWhole) {
        if (object.keptWhole) keptWhole++;
        const text = object.kind === 'text' && {
          content: comp!.params.content,
          font: 'Helvetica',
          size: comp!.params.size,
        };
        parts = [{ ...rest, ...(name ? { name } : {}), ...(text ? { text } : {}), pasted: true }];
      } else {
        const [left, bottom, right, top] = object.bbox ?? [0, 0, 0, 0];
        const groups = [
          ...(object.groups ?? []),
          { id: this.nextGroupId(), ...(name ? { name } : {}) },
        ];
        const split = bottom + (top - bottom) / 4;
        const hiddenInPrint = object.noPrint ? { noPrint: true } : {};
        const bars: FakeObject = {
          id: ++last,
          kind: 'path',
          bbox: [left, split, right, top],
          fill: [0, 0, 0],
          groups,
          pasted: true,
          ...hiddenInPrint,
        };
        const words: FakeObject = {
          id: ++last,
          kind: 'text',
          bbox: [left, bottom, right, split],
          text: { content: comp!.params.content, font: 'Helvetica', size: 10 },
          groups,
          pasted: true,
          ...hiddenInPrint,
        };
        parts = [bars, words];
      }
      return { index, object, parts };
    });
    const result = this.commit(document, {
      label: '解散组件',
      pages: [...new Set(targets.map((target) => target.index))],
      forward: () => {
        for (const { index, object, parts } of replaced) {
          const objects = document.pages[index]!.objects;
          objects.splice(objects.indexOf(object), 1, ...parts);
        }
      },
      backward: () => {
        for (const { index, object, parts } of replaced) {
          const objects = document.pages[index]!.objects;
          objects.splice(objects.indexOf(parts[0]!), parts.length, object);
        }
      },
    });
    document.lastObjectId = last;
    return {
      version: result.version,
      dissolved: targets.length,
      keptWhole,
      ids: replaced.flatMap(({ parts }) => parts.map((part) => part.id)),
    };
  }

  /** `barcode.read`：和真引擎一样，条码组件给出读到的和检查结果，别的对象只给读到的。只读。 */
  private barcodeRead({ docId, id, hidden }: BarcodeReadParams): BarcodeRead {
    const document = this.document(docId);
    const object = document.pages.flatMap((page) => page.objects).find((o) => o.id === id);
    if (!object) throw { code: ERROR_CODE.E_OBJECT_NOT_FOUND, message: '对象不存在' };
    // 隐藏的对象画的时候去掉了，什么也读不出来
    const shown = !hidden?.includes(id);
    const comp = object.comp;
    if (comp && isPlaceable(comp.type) && hasBarcode(comp.type, comp.params)) {
      const found = object.barcode?.found ?? (shown ? [fakeBarcode(comp.type, comp.params)] : []);
      const checks = object.barcode?.checks ?? (shown ? [] : [{ kind: 'unreadable' as const }]);
      return { version: document.version, barcodes: [...found], checks: [...checks] };
    }
    return { version: document.version, barcodes: shown ? [...(object.barcode?.found ?? [])] : [] };
  }

  /**
   * `text.checkNumbers`：认页上普通文字对象里校验位不对的箱号、空运单号（组件、识别出的文字层、隐藏的不查）。认法
   * 是真引擎的简化版：只在一个对象的文字里找，空运单号只认前面带 AWB、运单字样的；框是整个对象的。
   */
  private checkNumbers({ docId, pageId, hidden }: TextCheckNumbersParams): WrongNumbers {
    const document = this.document(docId);
    const page = this.page(docId, pageId);
    const display = displayMatrix({ cropBox: page.cropBox, rotate: page.rotate });
    const numbers = page.objects.flatMap((object): WrongNumber[] => {
      const skipped = object.comp || object.ocrText || hidden?.includes(object.id);
      if (skipped || !object.text || !object.bbox) return [];
      const { x, y, width, height } = userBoxToPageRect(display, object.bbox);
      const quad: WrongNumber['quad'] = [
        [x, y],
        [x + width, y],
        [x + width, y + height],
        [x, y + height],
      ];
      return wrongNumbers(object.text.content).map((found) => ({ ...found, quad }));
    });
    return { version: document.version, numbers };
  }

  /** 旋转页面：显示宽高按转的圈数对调，`rotate` 跟着变；转整圈什么也不做（和真引擎一样）。 */
  private rotatePages(params: PageRotateParams): EditResult {
    const document = this.document(params.docId);
    this.checkVersion(document, params.baseVersion);
    if (params.angle % 90 !== 0 || params.pageIds.length === 0) {
      throw invalid('angle 要是 90 的倍数，pageIds 不能是空的');
    }
    const indices = [...new Set(params.pageIds)].map((pageId) => {
      const index = document.pages.findIndex((page) => page.pageId === pageId);
      if (index < 0) throw invalid(`页面 ${pageId} 不存在`);
      return index;
    });
    const turns = (((params.angle / 90) % 4) + 4) % 4;
    if (turns === 0) return { version: document.version };
    const turn = (by: number) => {
      for (const index of indices) {
        const page = document.pages[index]!;
        page.rotate = (page.rotate + by * 90 + 360) % 360;
        if (by % 2 !== 0) [page.width, page.height] = [page.height, page.width];
      }
    };
    return this.commit(document, {
      label: indices.length === 1 ? `旋转第 ${indices[0]! + 1} 页` : `旋转 ${indices.length} 页`,
      pages: indices,
      pagesChanged: true,
      forward: () => turn(turns),
      backward: () => turn(-turns),
    });
  }

  /**
   * `ocr.page`：只认得摆了方向（{@link FakePage.upright}、{@link FakePage.skew}）的扫描页，认出一行字，照现在的
   * 样子说要转多少度、还歪多少。
   */
  private ocrPage({ docId, pageId, language }: OcrPageParams): OcrPageResult {
    const document = this.document(docId);
    const page = this.page(docId, pageId);
    if (page.upright === undefined && page.skew === undefined) {
      throw { code: ERROR_CODE.E_PROTOCOL, message: `假引擎没有实现 ${METHOD.OCR_PAGE}` };
    }
    const turn = ((((page.upright ?? page.rotate) - page.rotate) % 360) + 360) % 360;
    const skew = page.skew ?? 0;
    const shape = `${page.rotate}:${skew}`;
    page.recognized ??= new Set();
    const cached = page.recognized.has(shape);
    page.recognized.add(shape);
    return {
      docId,
      pageId,
      version: document.version,
      language,
      lines: [
        {
          text: '扫描件',
          quad: [
            [10, 10],
            [100, 10],
            [100, 24],
            [10, 24],
          ],
          confidence: 0.99,
          lowConfidence: false,
          chars: [],
          lowChars: [],
        },
      ],
      blocks: [{ kind: 'paragraph', lines: [0], text: '扫描件' }],
      stamps: [],
      cached,
      ...(turn !== 0 ? { turn } : {}),
      ...(Math.abs(skew) >= 0.3 && Math.abs(skew) <= 15 ? { skew } : {}),
    };
  }

  /**
   * `page.deskew`：扫描页上的图转 `angle` 度（歪的角度跟着变），几页一步撤销，页面大小不变。参数不对、不是扫描页、
   * 只能叠加内容的页整条不做（和真引擎一样）。
   */
  private deskewPages(params: PageDeskewParams): EditResult {
    const document = this.document(params.docId);
    this.checkVersion(document, params.baseVersion);
    if (params.pages.length === 0) throw invalid('pages 不能是空的');
    const seen = new Set<number>();
    const targets = params.pages.map(({ pageId, angle }) => {
      if (angle === 0 || !(Math.abs(angle) <= 15)) {
        throw invalid('angle 要在 -15 到 15 度之间，不能是 0');
      }
      if (seen.has(pageId)) throw invalid('同一页不能写两次');
      seen.add(pageId);
      const index = document.pages.findIndex((page) => page.pageId === pageId);
      const page = document.pages[index];
      if (!page) throw invalid(`页面 ${pageId} 不存在`);
      this.writable(document, page);
      if (!page.checked) this.check(document.docId, page);
      if (page.overlayOnly) {
        throw { code: ERROR_CODE.E_PAGE_OVERLAY_ONLY, message: '页面保真校验未通过，只能叠加内容' };
      }
      const scanned = page.kind === 'scan' || page.kind === 'scanWithText';
      if (!scanned && page.skew === undefined) {
        throw invalid(`第 ${index + 1} 页不是扫描页，不能纠偏`);
      }
      return { page, index, angle };
    });
    const turn = (sign: 1 | -1) => {
      for (const { page, angle } of targets) {
        page.skew = Math.round(((page.skew ?? 0) + sign * angle) * 100) / 100;
      }
    };
    return this.commit(document, {
      label: '纠偏',
      pages: targets.map(({ index }) => index),
      forward: () => turn(1),
      backward: () => turn(-1),
    });
  }

  /**
   * 裁剪：可见区域换成 `rect` 和整个页面的交集（null 是整个页面），显示尺寸跟着变；和现在一样的页跳过，太小的
   * 报错（和真引擎一样）。
   */
  private cropPages(params: PageSetCropBoxParams): EditResult {
    const document = this.document(params.docId);
    this.checkVersion(document, params.baseVersion);
    if (params.pageIds.length === 0) throw invalid('pageIds 不能是空的');
    const changes: { page: FakePage; before: UserBox; after: UserBox }[] = [];
    for (const pageId of new Set(params.pageIds)) {
      const page = document.pages.find((p) => p.pageId === pageId);
      if (!page) throw invalid(`页面 ${pageId} 不存在`);
      const media = page.mediaBox ?? page.cropBox;
      const r = params.rect;
      const after: UserBox = r
        ? [
            Math.max(Math.min(r[0], r[2]), media[0]),
            Math.max(Math.min(r[1], r[3]), media[1]),
            Math.min(Math.max(r[0], r[2]), media[2]),
            Math.min(Math.max(r[1], r[3]), media[3]),
          ]
        : [...media];
      if (after[2] - after[0] < 3 || after[3] - after[1] < 3) throw invalid('裁剪后太小了');
      if (after.every((v, i) => Math.abs(v - page.cropBox[i]!) < 0.01)) continue;
      page.mediaBox = media;
      changes.push({ page, before: page.cropBox, after });
    }
    if (changes.length === 0) return { version: document.version };
    const set = (pick: 'before' | 'after') => {
      for (const change of changes) {
        const { page } = change;
        page.cropBox = change[pick];
        const [l, b, r, t] = page.cropBox;
        const turned = page.rotate % 180 !== 0;
        page.width = turned ? t - b : r - l;
        page.height = turned ? r - l : t - b;
      }
    };
    const verb = params.rect ? '裁剪' : '取消裁剪';
    const first = document.pages.indexOf(changes[0]!.page);
    return this.commit(document, {
      label: changes.length === 1 ? `${verb}第 ${first + 1} 页` : `${verb} ${changes.length} 页`,
      pages: changes.map((change) => document.pages.indexOf(change.page)),
      pagesChanged: true,
      forward: () => set('after'),
      backward: () => set('before'),
    });
  }

  /** 删页：从页面列表里拿掉，撤销时放回原处；不能删掉全部页面（和真引擎一样）。 */
  private deletePages(params: PageDeleteParams): EditResult {
    const document = this.document(params.docId);
    this.checkVersion(document, params.baseVersion);
    const gone = new Set(params.pageIds);
    if (
      gone.size === 0 ||
      params.pageIds.some((id) => !document.pages.some((p) => p.pageId === id))
    ) {
      throw invalid('pageIds 里有不存在的页');
    }
    const before = [...document.pages];
    const after = before.filter((page) => !gone.has(page.pageId));
    if (after.length === 0) throw invalid('不能删掉全部页面');
    const set = (pages: FakePage[]) => document.pages.splice(0, document.pages.length, ...pages);
    return this.commit(document, {
      label: gone.size === 1 ? '删除 1 页' : `删除 ${gone.size} 页`,
      pages: [],
      pagesChanged: true,
      forward: () => set(after),
      backward: () => set(before),
    });
  }

  /** 插入空白页：页面编号接着最大的往下排（和真引擎一样不重用删掉的页的编号）。 */
  private insertPage(params: PageInsertParams): EditResult {
    const document = this.document(params.docId);
    this.checkVersion(document, params.baseVersion);
    if (!('blank' in params.source)) throw invalid('模拟引擎不读文件');
    const { width, height } = params.source.blank;
    if (params.at > document.pages.length || width < 3 || height < 3) {
      throw invalid('插不到那里，或者页面尺寸不对');
    }
    const page: FakePage = {
      pageId: ++document.lastPageId,
      width,
      height,
      rotate: 0,
      cropBox: [0, 0, width, height],
      objects: [],
    };
    return this.commit(document, {
      label: '插入空白页',
      pages: [],
      pagesChanged: true,
      forward: () => document.pages.splice(params.at, 0, page),
      backward: () => document.pages.splice(document.pages.indexOf(page), 1),
    });
  }

  /** 挪页：挪过去之后挨着、按原来的先后，第一页在第 `to` 页；位置没变什么也不做（和真引擎一样）。 */
  private movePages(params: PageMoveParams): EditResult {
    const document = this.document(params.docId);
    this.checkVersion(document, params.baseVersion);
    const moving = new Set(params.pageIds);
    const before = [...document.pages];
    const moved = before.filter((page) => moving.has(page.pageId));
    const after = before.filter((page) => !moving.has(page.pageId));
    if (moved.length !== moving.size || params.to > after.length) {
      throw invalid('pageIds 里有不存在的页，或者挪不到那么远');
    }
    after.splice(params.to, 0, ...moved);
    if (after.every((page, i) => page === before[i])) return { version: document.version };
    const set = (pages: FakePage[]) => document.pages.splice(0, document.pages.length, ...pages);
    return this.commit(document, {
      label: `移动 ${moved.length} 页`,
      pages: [],
      pagesChanged: true,
      forward: () => set(after),
      backward: () => set(before),
    });
  }

  /** 下一次保存报这个错（测试用）。 */
  saveError: RpcError | null = null;

  /**
   * 保存：记下存的是第几版，另存为时换路径；先推 `doc.saved` 再应答，和真引擎一样。要增量就是增量，
   * 不指定时按完整重写（假引擎没有签名的文档）。
   */
  save(params: DocSaveParams): DocSaveResult {
    const document = this.document(params.docId);
    if (this.saveError) {
      const error = this.saveError;
      this.saveError = null;
      throw error;
    }
    const path = params.path ?? document.path;
    document.path = path;
    const title = path.split('\\').pop() ?? '';
    const mode = params.mode ?? 'full';
    const saved: DocSaved = {
      docId: document.docId,
      path,
      title,
      mode,
      version: document.version,
    };
    this.transport.emit(EVENT.DOC_SAVED, saved);
    return { path, title, bytes: 1000, dropped: 0, mode };
  }

  private setOpacity(
    document: FakeDocument,
    baseVersion: number,
    ids: readonly number[],
    opacity: number,
  ): EditResult {
    const found = this.locate(document, baseVersion, ids);
    const objects = [...found.values()].flat();
    const problem =
      opacity < 0.3 || opacity > 1
        ? '印章或签名的不透明度应在 30%–100% 之间'
        : objects.some((object) => object.image?.opacity == null)
          ? '请选择图片印章或签名'
          : null;
    if (problem) {
      const error: RpcError = {
        code: ERROR_CODE.E_COMP_INVALID,
        message: problem,
        data: { checks: [{ severity: 'error', key: 'opacity', message: problem }] },
      };
      throw error;
    }
    const before = objects.map((object) => object.image!);
    return this.commit(document, {
      label: '调整不透明度',
      pages: [...found.keys()],
      forward: () => {
        for (const object of objects) object.image = { ...object.image!, opacity };
      },
      backward: () =>
        objects.forEach((object, i) => {
          object.image = before[i]!;
        }),
    });
  }

  /**
   * 置入图片：不解码，一律当成 200×100 像素。普通图片按 150 dpi 放（96×48 pt），印章宽 40 mm、签名宽 30 mm，
   * 高是宽的一半。`at` 是显示坐标里的左上角（y 向下），和 `comp.place` 的用户空间坐标不一样。
   */
  private placeImage(params: CompPlaceImageParams): CompPlaceResult {
    const document = this.document(params.docId);
    this.checkVersion(document, params.baseVersion);
    const page = this.page(params.docId, params.pageId);
    this.writable(document, page);
    const kind = params.kind ?? 'image';
    if (kind !== 'image' && kind !== 'seal' && kind !== 'signature') {
      throw invalid(`不认识的图片类型 ${kind}`);
    }
    const id = Math.max(0, ...document.pages.flatMap((p) => p.objects.map((o) => o.id))) + 1;
    const width = kind === 'seal' ? mmToPt(40) : kind === 'signature' ? mmToPt(30) : 96;
    const [x, y] = params.at;
    const top = page.height - y;
    const object: FakeObject = {
      id,
      kind: 'image',
      bbox: [x, top - width / 2, x + width, top],
      image: {
        kind,
        name: params.name.split(/[\\/]/).pop() ?? '',
        pixelWidth: 200,
        pixelHeight: 100,
        dpi: (200 * 72) / width,
        ...(kind === 'image' ? {} : { opacity: 0.95 }),
      },
    };
    const index = document.pages.indexOf(page);
    const result = this.commit(document, {
      label: '置入图片',
      pages: [index],
      forward: () => page.objects.push(object),
      backward: () => {
        page.objects = page.objects.filter((o) => o !== object);
      },
    });
    return { compId: id, version: result.version, checks: [] };
  }

  /** 裁剪、替换认的图：是图片、给得出位置、不是骑缝章的分片，不然报给用户看的原因。 */
  private checkImage(object: FakeObject, action: '裁剪' | '替换'): UserBox {
    if (object.kind !== 'image' || !object.bbox) throw imageInvalid('请选择一张图片');
    if (object.image?.seam) throw imageInvalid(`骑缝章的分片不能单独${action}`);
    if (action === '裁剪' && object.clip) {
      throw imageInvalid('这张图已经被别的形状剪切，不能再裁剪');
    }
    const seen = visibleBox(object);
    if (!seen) throw imageInvalid(`这张图整个被剪掉了，看不见，不能${action}`);
    return seen;
  }

  /** 整张图给一张正着的白图（长边至多 1200 像素），它在页面上的大小，和现在露出哪一块。 */
  private imageCrop(params: ObjImageCropParams): ImageCropInfo {
    const document = this.document(params.docId);
    const object = document.pages.flatMap((p) => p.objects).find((o) => o.id === params.id);
    if (!object) throw { code: ERROR_CODE.E_OBJECT_NOT_FOUND, message: '对象不存在' };
    const box = this.checkImage(object, '裁剪');
    const rect = object.crop ?? [0, 0, 1, 1];
    const sizePt: [number, number] = [
      (box[2] - box[0]) / (rect[2] - rect[0]),
      (box[3] - box[1]) / (rect[3] - rect[1]),
    ];
    // 文件里原有的图不知道有多少像素，当成 150 dpi 的
    const pixels = object.image
      ? [object.image.pixelWidth, object.image.pixelHeight]
      : sizePt.map((size) => (size * 150) / 72);
    const scale = Math.min(1, 1200 / Math.max(...pixels));
    const [width, height] = pixels.map((n) => Math.max(1, Math.round(n * scale)));
    return {
      png: fakeWhitePng(width!, height!),
      width: width!,
      height: height!,
      sizePt,
      rect: [...rect] as ImageCropInfo['rect'],
    };
  }

  /**
   * 原图是什么（`obj.imageSource`，只有主进程能发）：假引擎按图片信息里的文件名定格式（.jpg、.jpeg 是 JPEG，别的是
   * PNG），像素数用图片信息里的，文件里原有的图（没有信息）当成 150 dpi 的整张图。裁过、剪切过的带 `cropped`。
   */
  private imageSource(params: ObjImageSourceParams): ImageSource {
    const document = this.document(params.docId);
    const object = document.pages.flatMap((p) => p.objects).find((o) => o.id === params.id);
    if (!object) throw { code: ERROR_CODE.E_OBJECT_NOT_FOUND, message: '对象不存在' };
    if (object.kind !== 'image' || object.backdrop || !object.bbox) {
      throw imageInvalid('请选择一张图片');
    }
    const [left, bottom, right, top] = object.bbox;
    const rect = object.crop ?? [0, 0, 1, 1];
    const [width, height] = object.image
      ? [object.image.pixelWidth, object.image.pixelHeight]
      : [(right - left) / (rect[2] - rect[0]), (top - bottom) / (rect[3] - rect[1])].map((pt) =>
          Math.max(1, Math.round((pt * 150) / 72)),
        );
    return {
      format: /\.jpe?g$/i.test(object.image?.name ?? '') ? 'jpeg' : 'png',
      width: width!,
      height: height!,
      ...(object.crop || object.clip ? { cropped: true } : {}),
    };
  }

  /** 写原图（`obj.exportImage`）：格式和选位置之前说的不一样（图换过）就不写；假引擎只记下写到哪里。 */
  private exportImage(params: ObjExportImageParams): ImageSource {
    const source = this.imageSource(params);
    if (source.format !== params.format) throw imageInvalid('图片已经换过，请重新导出');
    this.exportedImages.push({ id: params.id, path: params.path });
    return source;
  }

  /** 裁剪：`rect` 夹到 0–1；和现在一样时什么也不做；null 是恢复整张图。 */
  private cropImage(params: EditCropImageParams): EditResult {
    const document = this.document(params.docId);
    const [index, [object]] = [...this.locate(document, params.baseVersion, [params.id])][0]!;
    const box = this.checkImage(object!, '裁剪');
    const before = object!.crop;
    const now = before ?? [0, 0, 1, 1];
    const rect = (params.rect ?? [0, 0, 1, 1]).map((v) =>
      Math.min(1, Math.max(0, v)),
    ) as ImageCropInfo['rect'];
    if (rect.every((v, i) => v === now[i])) return { version: document.version };

    // 整张图在页面上的位置
    const width = (box[2] - box[0]) / (now[2] - now[0]);
    const height = (box[3] - box[1]) / (now[3] - now[1]);
    const left = box[0] - now[0] * width;
    const top = box[3] + now[1] * height;
    const min = mmToPt(IMAGE_CROP_MIN_MM - 0.01);
    if ((rect[2] - rect[0]) * width < min || (rect[3] - rect[1]) * height < min) {
      throw invalid('露出来的部分不到 1 mm');
    }
    const after: UserBox = [
      left + rect[0] * width,
      top - rect[3] * height,
      left + rect[2] * width,
      top - rect[1] * height,
    ];
    const whole = rect.every((v, i) => v === [0, 0, 1, 1][i]);
    const set = (bbox: UserBox, crop: ImageCropInfo['rect'] | undefined) => {
      object!.bbox = bbox;
      object!.crop = crop;
    };
    return this.commit(document, {
      label: '裁剪图片',
      pages: [index],
      forward: () => set(after, whole ? undefined : rect),
      backward: () => set(box, before),
    });
  }

  /**
   * 换图：新图按自己的比例放进现在看得见的那个框，放得下为止、居中；裁剪去掉。图片信息换成新图的（原来没有的
   * 加上，种类是图片；读不出像素尺寸的当成 200×100）。
   */
  private replaceImage(params: EditReplaceImageParams): EditResult {
    const document = this.document(params.docId);
    const [index, [object]] = [...this.locate(document, params.baseVersion, [params.id])][0]!;
    const box = this.checkImage(object!, '替换');
    const size = imageSizeOfBase64(params.data) ?? { width: 200, height: 100 };
    const scale = Math.min((box[2] - box[0]) / size.width, (box[3] - box[1]) / size.height);
    const width = size.width * scale;
    const height = size.height * scale;
    const x = (box[0] + box[2] - width) / 2;
    const y = (box[1] + box[3] - height) / 2;
    const target = object!;
    // 有剪切的：`box` 是露出来的部分，撤销要放回整个外框
    const before = {
      bbox: target.bbox,
      crop: target.crop,
      image: target.image,
      original: target.original,
    };
    const image: ImageInfo = {
      ...(before.image ?? { kind: 'image' }),
      name: params.name.split(/[\\/]/).pop() ?? '',
      pixelWidth: size.width,
      pixelHeight: size.height,
      dpi: (size.width * 72) / width,
    };
    return this.commit(document, {
      label: '替换图片',
      pages: [index],
      forward: () => {
        target.bbox = [x, y, x + width, y + height];
        target.crop = undefined;
        target.image = image;
        target.original = before.original || !before.image;
      },
      backward: () => {
        target.bbox = before.bbox;
        target.crop = before.crop;
        if (before.image) target.image = before.image;
        else delete target.image;
        target.original = before.original;
      },
    });
  }

  /** 骑缝章分片的组号，每盖一次加 1（真引擎给的是文档里不重复的标识）。 */
  private seamGroups = 0;

  /**
   * 盖骑缝章：图片按像素宽度等分成 n 条，每页盖一条，贴在页面显示出来的右边（左边），位置按页面的显示方向算
   * （转过方向、可见区域不从原点开始的页也一样）。不解码图片，只读文件头的尺寸；读不出时和 `placeImage` 一样
   * 当成 200×100 像素。参数检查和报错照《骑缝章接口约定》。几页一起盖是一步，撤销一步全部拿掉。
   */
  private placeSeamSeal(params: CompPlaceSeamSealParams): CompPlaceSeamSealResult {
    const document = this.document(params.docId);
    this.checkVersion(document, params.baseVersion);
    const count = params.pageIds.length;
    if (count < 2 || count > SEAM_SEAL_MAX_PAGES || new Set(params.pageIds).size !== count) {
      throw invalid(`pageIds 要有 2–${SEAM_SEAL_MAX_PAGES} 个，不许重复`);
    }
    const pages = params.pageIds.map((pageId) => this.page(params.docId, pageId));
    for (const page of pages) this.writable(document, page);
    const width = params.width;
    if (
      !Number.isFinite(width) ||
      width < mmToPt(SEAM_WIDTH_MIN_MM) - 0.01 ||
      width > mmToPt(SEAM_WIDTH_MAX_MM) + 0.01
    ) {
      throw seamInvalid('width', `印章宽度要在 ${SEAM_WIDTH_MIN_MM}–${SEAM_WIDTH_MAX_MM} mm 之间`);
    }
    const size = imageSizeOfBase64(params.data);
    const pixelWidth = size?.width ?? 200;
    const pixelHeight = size?.height ?? 100;
    const height = seamStampHeight(width, pixelWidth, pixelHeight);
    const shortest = Math.min(...pages.map((page) => page.height));
    const top = params.top;
    if (top !== undefined) {
      if (!Number.isFinite(top) || top < 0) {
        throw seamInvalid('top', '距页面顶部的距离不能是负的');
      }
      if (top + height > shortest) throw seamInvalid('top', '印章伸出了页面的底边');
    } else if (height > shortest) {
      throw seamInvalid('width', '印章比页面还高，请把印章宽度调小');
    }
    if (pixelWidth < count) throw seamInvalid('src', `印章图片太小，切不成 ${count} 条`);
    const narrowest = Math.min(
      ...pages.map((_, i) => {
        const [from, to] = seamStripColumns(pixelWidth, count, i);
        return to - from;
      }),
    );
    if (ptToMm((width * narrowest) / pixelWidth) < SEAM_STRIP_MIN_MM) {
      throw seamInvalid('pages', '页数太多，每一条不到 0.5 mm');
    }

    const group = `seam-${++this.seamGroups}`;
    const layout = {
      edge: params.edge,
      count,
      stampWidth: width,
      stampHeight: height,
      pixelWidth,
    };
    const name = params.name.split(/[\\/]/).pop() ?? '';
    let nextId = Math.max(0, ...document.pages.flatMap((p) => p.objects.map((o) => o.id)));
    const placed = pages.map((page, k) => {
      const strip = seamStripIndex(params.edge, k, count);
      const [from, to] = seamStripColumns(pixelWidth, count, strip);
      const shown = seamStripRect(layout, strip, page, top ?? null);
      const back = invertMatrix(displayMatrix({ cropBox: page.cropBox, rotate: page.rotate }));
      const user = transformRect(back!, shown);
      const object: FakeObject = {
        id: ++nextId,
        kind: 'image',
        bbox: [user.x, user.y, user.x + user.width, user.y + user.height],
        image: {
          kind: 'seal',
          name,
          pixelWidth: to - from,
          pixelHeight,
          dpi: (pixelWidth * 72) / width,
          opacity: 0.95,
          seam: { group, index: k + 1, count },
        },
      };
      return { page, object };
    });
    const result = this.commit(document, {
      label: '盖骑缝章',
      pages: pages.map((page) => document.pages.indexOf(page)),
      forward: () => {
        for (const { page, object } of placed) page.objects.push(object);
      },
      backward: () => {
        for (const { page, object } of placed) {
          page.objects = page.objects.filter((o) => o !== object);
        }
      },
    });
    return {
      version: result.version,
      compIds: placed.map(({ object }) => object.id),
      group,
    };
  }

  /** 置入组件：只能叠加内容的页也能放。条码按 100 pt 宽算，左上角在 `at`。 */
  private place(params: CompPlaceParams): CompPlaceResult {
    const document = this.document(params.docId);
    this.checkVersion(document, params.baseVersion);
    const page = this.page(params.docId, params.pageId);
    this.writable(document, page);
    if (!isPlaceable(params.type)) throw invalid(`不认识组件类型 ${params.type}`);
    // 文本组件不带对齐、行距这些默认值（用 Code 128 的基本参数顶上）
    const defaults =
      params.type === 'text' ? COMPONENT_DEFAULTS.code128 : componentDefaults(params.type);
    const ecLevel = params.params.ecLevel ?? defaults.ecLevel;
    const color = params.params.color ?? defaults.color;
    const border = params.params.border ?? defaults.border;
    const dateFormat = params.params.dateFormat ?? defaults.dateFormat;
    const checkbox =
      params.params.checkbox == null
        ? defaults.checkbox
        : resolveCheckbox(params.params.checkbox, resolveCheckbox(defaults.checkbox));
    const extra =
      defaults.extra == null && params.params.extra == null
        ? null
        : { ...defaults.extra, ...params.params.extra };
    const comp = {
      type: params.type,
      params: {
        content: params.params.content ?? defaults.content,
        size: params.params.size ?? defaults.size,
        ...(ecLevel != null ? { ecLevel } : {}),
        ...(color != null ? { color } : {}),
        ...(border != null ? { border } : {}),
        ...(dateFormat != null ? { dateFormat } : {}),
        ...(checkbox != null ? { checkbox } : {}),
        ...(extra != null ? { extra } : {}),
      },
    };
    checkComponent(comp.type, comp.params);
    comp.params = recordedParams(comp.type, comp.params);
    const id = Math.max(0, ...document.pages.flatMap((p) => p.objects.map((o) => o.id))) + 1;
    const [x, y] = params.at;
    const qrSide = 29 * comp.params.size;
    let kind: ObjectKind = 'path';
    let bbox: UserBox = [x, y - comp.params.size, x + 100, y];
    if (comp.type === 'qr') {
      kind = 'form';
      bbox = [x, y - qrSide, x + qrSide, y];
    }
    if (
      comp.type === 'textstamp' ||
      comp.type === 'date' ||
      comp.type === 'checkbox' ||
      FREIGHT_COMPONENTS.includes(comp.type) ||
      comp.type === 'amountwords' ||
      comp.type === 'serial' ||
      isZintBarcode(comp.type)
    ) {
      kind = comp.type === 'date' ? 'text' : 'form';
      const { width, height } = mockComponentObject(String(id), comp.type, comp.params, {
        x,
        y,
      }).bbox;
      bbox = [x, y - height, x + width, y];
    }
    // Code 128 带可读文字时条码下面多一行
    if (comp.type === 'code128' && comp.params.extra?.showText === true) bbox[1] -= 10;
    // 有框的文本：外框就是框（高是估的）
    const textBox = comp.type === 'text' ? estimateTextBox(comp.params) : null;
    if (textBox) {
      kind = 'form';
      bbox = [x, y - textBox.height, x + boxSettings(comp.params)!.width, y];
    }
    const object: FakeObject = {
      id,
      kind,
      bbox,
      comp,
    };
    const index = document.pages.indexOf(page);
    const result = this.commit(document, {
      label: '置入组件',
      pages: [index],
      forward: () => page.objects.push(object),
      backward: () => {
        page.objects = page.objects.filter((o) => o !== object);
      },
    });
    return { compId: id, version: result.version, checks: [] };
  }

  private updateComponent(params: CompUpdateParams): EditResult {
    const document = this.document(params.docId);
    this.checkVersion(document, params.baseVersion);
    const index = document.pages.findIndex((p) => p.objects.some((o) => o.id === params.compId));
    const object = document.pages[index]?.objects.find((o) => o.id === params.compId);
    if (!object) throw { code: ERROR_CODE.E_OBJECT_NOT_FOUND, message: '对象不存在' };
    this.writable(document, document.pages[index]!);
    const before = object.comp;
    if (!before) throw invalid(`对象 ${params.compId} 不是组件`);
    if (before.tooNew) throw tooNew();
    const after = {
      type: before.type,
      params: {
        ...before.params,
        content: params.params.content ?? before.params.content,
        size: params.params.size ?? before.params.size,
        ...(params.params.ecLevel != null ? { ecLevel: params.params.ecLevel } : {}),
        ...(params.params.color != null ? { color: params.params.color } : {}),
        ...(params.params.border != null ? { border: params.params.border } : {}),
        ...(params.params.dateFormat != null ? { dateFormat: params.params.dateFormat } : {}),
        ...(params.params.checkbox != null
          ? {
              checkbox: resolveCheckbox(
                params.params.checkbox,
                resolveCheckbox(before.params.checkbox),
              ),
            }
          : {}),
        ...(params.params.extra != null
          ? { extra: { ...before.params.extra, ...params.params.extra } }
          : {}),
      },
      ...(before.field ? { field: before.field } : {}),
    };
    checkComponent(after.type, after.params);
    after.params = recordedParams(after.type, after.params);
    const bbox = object.bbox;
    const moved = movedBox(bbox, before, after.params, params.at);
    const same =
      JSON.stringify(after.params) === JSON.stringify(before.params) &&
      JSON.stringify(moved) === JSON.stringify(bbox);
    // 参数、位置都没变：什么也不做，不产生历史记录；被别的软件改过的照样重新生成
    if (same && !before.modified) return { version: document.version };
    return this.commit(document, {
      label: same ? '重新生成组件' : '改组件参数',
      pages: [index],
      forward: () => {
        object.comp = after;
        object.bbox = moved;
      },
      backward: () => {
        object.comp = before;
        object.bbox = bbox;
      },
    });
  }

  private setField(params: CompSetFieldParams): EditResult {
    const document = this.document(params.docId);
    const [index, objects] = [
      ...this.locate(document, params.baseVersion, [params.compId], true).entries(),
    ][0]!;
    const object = objects[0]!;
    const before = object.comp;
    if (!before || !isFieldType(before.type)) throw invalid(`对象 ${params.compId} 不是字段`);
    const name = params.name.trim();
    if ([...name].length > FIELD_NAME_MAX_CHARS || /\p{Cc}/u.test(name)) {
      throw invalid(`字段名最多 ${FIELD_NAME_MAX_CHARS} 个字，不能有控制字符`);
    }
    if ((before.field?.name ?? '') === name) return { version: document.version };
    const after = withFakeField(before, name, before.field?.tab);
    return this.commit(document, {
      label: '改字段名称',
      pages: [index],
      forward: () => {
        object.comp = after;
      },
      backward: () => {
        object.comp = before;
      },
    });
  }

  private setTabOrder(params: CompSetTabOrderParams): EditResult {
    const document = this.document(params.docId);
    this.checkVersion(document, params.baseVersion);
    const page = this.page(params.docId, params.pageId);
    const ids = params.compIds;
    if (ids.length === 0 || ids.length > TAB_ORDER_MAX || new Set(ids).size !== ids.length) {
      throw invalid(`一次给 1–${TAB_ORDER_MAX} 个字段编号，不能重复`);
    }
    for (const id of ids) {
      const object = page.objects.find((o) => o.id === id);
      if (!object) throw { code: ERROR_CODE.E_OBJECT_NOT_FOUND, message: '对象不存在' };
      if (!object.comp || !isFieldType(object.comp.type)) throw invalid(`对象 ${id} 不是字段`);
    }
    const changes = page.objects.flatMap((object) => {
      const before = object.comp;
      if (!before || !isFieldType(before.type)) return [];
      const at = ids.indexOf(object.id);
      const tab = at < 0 ? undefined : at + 1;
      if (before.field?.tab === tab) return [];
      return [{ object, before, after: withFakeField(before, before.field?.name, tab) }];
    });
    if (changes.length === 0) return { version: document.version };
    // 改到的对象照别的修改查一遍（只能叠加内容的页、套打底图）
    this.locate(
      document,
      params.baseVersion,
      changes.map((change) => change.object.id),
      true,
    );
    return this.commit(document, {
      label: '设置填写顺序',
      pages: [document.pages.indexOf(page)],
      forward: () => {
        for (const change of changes) change.object.comp = change.after;
      },
      backward: () => {
        for (const change of changes) change.object.comp = change.before;
      },
    });
  }

  private details(params: ObjGetParams): ObjDetail[] {
    const document = this.document(params.docId);
    return params.ids.map((id) => {
      const object = document.pages.flatMap((page) => page.objects).find((o) => o.id === id);
      if (!object) throw { code: ERROR_CODE.E_OBJECT_NOT_FOUND, message: '对象不存在' };
      if (params.detail === 'style') return { id, style: styleDetail(object, document.spaces) };
      const text = object.kind === 'text' && !object.comp ? object.text : undefined;
      if (!text) return { id };
      return {
        id,
        text: {
          content: text.content,
          font: text.font,
          size: text.size,
          editable: text.reason === undefined,
          ...(text.reason ? { reason: text.reason } : {}),
        },
      };
    });
  }

  /** `text.line`：点到的文字所在的一行（怎么认见 {@link lineAround}）。点的对象不能改时只有它自己，带原因。 */
  /** `text.checkText`：照改字的规矩算会换哪些字的字体，什么也不改。 */
  private checkText(params: TextCheckTextParams): TextCheckTextResult {
    const document = this.document(params.docId);
    const page = document.pages.find((p) => p.objects.some((o) => o.id === params.id));
    const object = page?.objects.find((o) => o.id === params.id);
    if (!page || !object) throw { code: ERROR_CODE.E_OBJECT_NOT_FOUND, message: '对象不存在' };
    if (object.kind !== 'text' || object.comp || !object.text) {
      throw invalid(`对象 ${params.id} 不是文字`);
    }
    if (params.text === '') return {};
    if (object.text.reason) return { blocked: object.text.reason };
    // 整行改时只有新写进去的那一段会换字体
    const written =
      params.scope === 'line'
        ? changedPart(lineLayout(lineAround(page.objects, object)).text, params.text).inserted.join(
            '',
          )
        : params.text;
    return replacedChars(written, /^[\x20-\x7e]*$/.test(written));
  }

  private textLine(params: TextLineParams): TextLineResult {
    const document = this.document(params.docId);
    const page = document.pages.find((p) => p.objects.some((o) => o.id === params.id));
    const clicked = page?.objects.find((o) => o.id === params.id);
    if (!page || !clicked) throw { code: ERROR_CODE.E_OBJECT_NOT_FOUND, message: '对象不存在' };
    if (clicked.kind !== 'text' || clicked.comp || !clicked.text) {
      throw invalid(`对象 ${params.id} 不是文字`);
    }
    const line = clicked.text.reason ? [clicked] : lineAround(page.objects, clicked);
    const layout = lineLayout(line);
    const boxes = line.flatMap((o) => (o.bbox ? [o.bbox] : []));
    const bounds: UserBox | undefined =
      boxes.length === 0
        ? undefined
        : [
            Math.min(...boxes.map((b) => b[0])),
            Math.min(...boxes.map((b) => b[1])),
            Math.max(...boxes.map((b) => b[2])),
            Math.max(...boxes.map((b) => b[3])),
          ];
    return {
      ids: line.map((o) => o.id),
      text: layout.text,
      ...(bounds ? { bounds } : {}),
      segments: layout.spans.map(({ object, start, end }) => ({
        id: object.id,
        start,
        end,
        font: object.text!.font.replace(/^[A-Z]{6}\+/, ''),
      })),
      ...(clicked.text.reason ? { blocked: clicked.text.reason } : {}),
    };
  }

  /**
   * 改字：ASCII 用原字体（第 1 级），别的字换成 `FAKE_REPLACEMENT_FONT`（第 3 级），`substituted` 是换了字体的字。
   * 范围是 `line` 时 `text` 是整行的新文字：头尾没动的部分不动，碰到的第一个对象拿新字，碰到的别的对象没了，
   * 后面的对象按每个字半个字号宽平移（假引擎不量字宽）。
   */
  private setText(params: EditSetTextParams): EditSetTextResult {
    const document = this.document(params.docId);
    const [index, [object]] = [...this.locate(document, params.baseVersion, [params.id])][0]!;
    const before = object?.text;
    if (!object || object.kind !== 'text' || object.comp || !before) {
      throw invalid(`对象 ${params.id} 不是文字`);
    }
    if (params.text.length === 0 || before.reason) {
      const error: RpcError = {
        code: ERROR_CODE.E_TEXT_NOT_EDITABLE,
        message: before.reason ?? '文字不能是空的',
      };
      throw error;
    }
    if (params.scope === 'line') return this.setLine(document, index, object, params.text);
    const ascii = /^[\x20-\x7e]*$/.test(params.text);
    const after = {
      ...before,
      content: params.text,
      font: ascii ? before.font : FAKE_REPLACEMENT_FONT,
    };
    const result = this.commit(document, {
      label: '改字',
      pages: [index],
      forward: () => {
        object.text = after;
      },
      backward: () => {
        object.text = before;
      },
    });
    return {
      version: result.version,
      tier: ascii ? 1 : 3,
      fontReplaced: !ascii,
      font: after.font,
      ids: [object.id],
      ...replacedChars(params.text, ascii),
    };
  }

  private setLine(
    document: FakeDocument,
    pageIndex: number,
    clicked: FakeObject,
    text: string,
  ): EditSetTextResult {
    const page = document.pages[pageIndex]!;
    const line = lineAround(page.objects, clicked);
    const { text: oldText, spans } = lineLayout(line);
    const previous = Array.from(oldText);
    const { head, tail, inserted } = changedPart(oldText, text);
    const end = previous.length - tail;
    // 碰到的对象：和被改掉的那一段有重叠的；纯插入时是插入点前面的那个（行首插入是第一个）
    let touched = spans.filter((span) => span.end > head && span.start < end);
    if (touched.length === 0) {
      const before = [...spans].reverse().find((span) => span.end <= head);
      touched = [before ?? spans[0]!];
    }
    const first = touched[0]!;
    const last = touched[touched.length - 1]!;
    const own = (span: (typeof spans)[number]) => Array.from(span.object.text!.content);
    const kept = [
      ...own(first).slice(0, Math.max(0, head - first.start)),
      ...inserted,
      ...own(last).slice(Math.max(0, end - last.start)),
    ];
    const content = kept.join('');
    const rest = line.filter((o) => !touched.some((span) => span.object === o));
    if (content === '' && rest.length === 0) {
      throw { code: ERROR_CODE.E_TEXT_NOT_EDITABLE, message: '文字不能是空的' };
    }
    const wide = (chars: number, o: FakeObject) => chars * o.text!.size * 0.5;
    const touchedLength = touched.reduce((sum, span) => sum + (span.end - span.start), 0);
    const delta = wide(kept.length - touchedLength, first.object);
    const ascii = /^[\x20-\x7e]*$/.test(inserted.join(''));
    const saved = line.map((o) => ({
      object: o,
      text: { ...o.text! },
      bbox: [...o.bbox!] as UserBox,
      at: page.objects.indexOf(o),
    }));
    const lastRight = last.object.bbox![2];
    const apply = () => {
      const target = first.object;
      if (content === '') {
        page.objects.splice(page.objects.indexOf(target), 1);
      } else {
        target.text = {
          ...target.text!,
          content,
          font: ascii ? target.text!.font : FAKE_REPLACEMENT_FONT,
        };
        target.bbox = [
          target.bbox![0],
          target.bbox![1],
          target.bbox![0] + wide(kept.length, target),
          target.bbox![3],
        ];
      }
      for (const span of touched.slice(1)) {
        page.objects.splice(page.objects.indexOf(span.object), 1);
      }
      for (const o of line) {
        if (o.bbox![0] >= lastRight - 0.001 && !touched.some((span) => span.object === o)) {
          o.bbox = [o.bbox![0] + delta, o.bbox![1], o.bbox![2] + delta, o.bbox![3]];
        }
      }
    };
    const result = this.commit(document, {
      label: '改字',
      pages: [pageIndex],
      forward: apply,
      backward: () => {
        for (const entry of saved) {
          entry.object.text = entry.text;
          entry.object.bbox = entry.bbox;
        }
        // 没了的对象放回原来的层级位置（从下往上放，位置才对得上）
        for (const entry of [...saved].sort((a, b) => a.at - b.at)) {
          if (!page.objects.includes(entry.object)) page.objects.splice(entry.at, 0, entry.object);
        }
      },
    });
    const ids = line.filter((o) => page.objects.includes(o)).map((o) => o.id);
    return {
      version: result.version,
      tier: ascii ? 1 : 3,
      fontReplaced: !ascii,
      font: ascii ? clicked.text!.font : FAKE_REPLACEMENT_FONT,
      ids,
      ...replacedChars(inserted.join(''), ascii),
    };
  }

  /**
   * 改文字的字体、字号：族名按系统字体找，粗体、斜体要这个族有；字体里缺这段文字里的字时不换字体，
   * 报 `E_FONT_UNUSABLE`（和真引擎一样不悄悄替换）。返回的字体名和再读一次读到的一样。
   */
  private setTextFont(params: EditSetTextFontParams): EditSetTextFontResult {
    const document = this.document(params.docId);
    const [index, [object]] = [...this.locate(document, params.baseVersion, [params.id])][0]!;
    const before = object?.text;
    if (!object || object.kind !== 'text' || object.comp || !before) {
      throw invalid(`对象 ${params.id} 不是文字`);
    }
    if (!params.font && params.size == null) throw invalid('font、size 至少要给一样');
    if (params.size != null && !(params.size >= 4 && params.size <= 200)) {
      throw invalid('size 要在 4–200 之间');
    }
    if (before.reason) {
      const error: RpcError = { code: ERROR_CODE.E_TEXT_NOT_EDITABLE, message: before.reason };
      throw error;
    }
    let font = before.font;
    if (params.font) {
      const { family, bold, italic } = params.font;
      const problem = fontProblem(family, bold, italic);
      if (problem) {
        const error: RpcError = {
          code:
            problem.kind === 'notEmbeddable'
              ? ERROR_CODE.E_FONT_NOT_EMBEDDABLE
              : ERROR_CODE.E_FONT_UNUSABLE,
          message: problem.message,
        };
        throw error;
      }
      const chosen = fakeFont(family)!;
      const missing = missingChars(chosen, before.content);
      if (missing) {
        const error: RpcError = {
          code: ERROR_CODE.E_FONT_UNUSABLE,
          message: `“${chosen.family}”里没有“${missing}”这几个字，不能用它写这段文字`,
        };
        throw error;
      }
      font = postScriptName(chosen, bold, italic);
    }
    const after = { ...before, font, size: params.size ?? before.size };
    const result = this.commit(document, {
      label: '改字体字号',
      pages: [index],
      forward: () => {
        object.text = after;
      },
      backward: () => {
        object.text = before;
      },
    });
    return { version: result.version, font: after.font, size: after.size };
  }

  private systemFonts(): FontSystemResult {
    if (this.fontSystemError) throw this.fontSystemError;
    return { fonts: this.fonts.map((font) => ({ ...font, aliases: [...font.aliases] })) };
  }

  /**
   * 这几页用到的字体（`font.document`，只读）。按页上文字对象（不含组件）的字体名算：同一款（名字和状态都相同）
   * 一项，按名字的码点顺序排，`uses` 是用它的文字对象个数。状态规则见 {@link fontStateOf}。
   * 参数检查：空的、多于 100 个、有重复都报 `E_INVALID_ARGUMENT`；不存在的页和别的命令一样报错。
   */
  private documentFonts(params: FontDocumentParams): FontDocumentResult {
    const document = this.document(params.docId);
    const { pageIds } = params;
    if (pageIds.length === 0) throw invalid('pageIds 不能是空的');
    if (pageIds.length > FONT_DOCUMENT_MAX_PAGES) {
      throw invalid(`一次最多查 ${FONT_DOCUMENT_MAX_PAGES} 页`);
    }
    if (new Set(pageIds).size !== pageIds.length) throw invalid('pageIds 里有重复的页');
    return {
      version: document.version,
      pages: pageIds.map((pageId) => ({
        pageId,
        fonts: pageFonts(this.page(params.docId, pageId)),
      })),
    };
  }

  /** `color.document`：每页路径、文字（不含组件）的填充、描边色，同一种合在一起，用得多的在前。 */
  private documentColors(params: ColorDocumentParams): PageColors[] {
    const document = this.document(params.docId);
    const { pageIds } = params;
    if (pageIds.length === 0) throw invalid('pageIds 不能是空的');
    if (new Set(pageIds).size !== pageIds.length) throw invalid('pageIds 里有重复的页');
    return pageIds.map((pageId) => {
      const used = new Map<string, UsedColor>();
      for (const object of this.page(params.docId, pageId).objects) {
        for (const color of paintedColors(object)) {
          const key = JSON.stringify(color);
          const seen = used.get(key);
          const swatch = seen?.swatch ?? swatchOf(color, document.spaces);
          used.set(key, { swatch, count: (seen?.count ?? 0) + 1 });
        }
      }
      const colors = [...used.values()].sort((a, b) => b.count - a.count).slice(0, 256);
      return { pageId, colors };
    });
  }

  /** `color.objects`：填充、描边原来的颜色；不填充（描边）的、不是路径和文字的省略。 */
  private objectColors(params: ColorObjectsParams): ObjectColors[] {
    const document = this.document(params.docId);
    return params.ids.map((id) => {
      const object = document.pages.flatMap((page) => page.objects).find((o) => o.id === id);
      if (!object) throw { code: ERROR_CODE.E_OBJECT_NOT_FOUND, message: '对象不存在' };
      const fill = storedColor(object, 'fill');
      const stroke = storedColor(object, 'stroke');
      return {
        id,
        ...(fill ? { fill: swatchOf(fill, document.spaces) } : {}),
        ...(stroke ? { stroke: swatchOf(stroke, document.spaces) } : {}),
      };
    });
  }

  /**
   * `color.pick`。假引擎不渲染：点上最靠上的、没隐藏的对象是路径时，点在描边上（边框左右线宽的一半以内）取描边，点在里面
   * 取填充；文字取它的颜色；图片是灰的像素；什么也没有是白的。
   */
  private pickColor(params: ColorPickParams): PickedColor {
    const document = this.document(params.docId);
    const page = this.page(params.docId, params.pageId);
    const [x, y] = params.point;
    if (!(params.scale > 0)) throw invalid('scale 要大于 0');
    const pixel = (gray: number): PickedColor => ({
      swatch: {
        color: { space: 'rgb', components: [gray, gray, gray] },
        rgb: [gray * 255, gray * 255, gray * 255],
      },
      source: 'pixel',
    });
    for (let i = page.objects.length - 1; i >= 0; i--) {
      const object = page.objects[i]!;
      const seen = visibleBox(object);
      if (!seen || params.hidden?.includes(object.id)) continue;
      const [left, bottom, right, top] = seen;
      if (x < left || x > right || y < bottom || y > top) continue;
      if (object.image) return pixel(0.5);
      const fill = storedColor(object, 'fill');
      const stroke = storedColor(object, 'stroke');
      const half = (object.lineWidth ?? 1) / 2;
      const edge = Math.min(x - left, right - x, y - bottom, top - y) <= half;
      const role = stroke && edge ? 'stroke' : fill ? 'fill' : null;
      if (!role) continue;
      const color = role === 'fill' ? fill! : stroke!;
      return { swatch: swatchOf(color, document.spaces), source: role, object: object.id };
    }
    return pixel(1);
  }

  private showColor(params: ColorShowParams): ColorShown {
    const document = this.document(params.docId);
    checkColor(params.color, document.spaces);
    return { rgb: seenRgb(params.color, document.spaces) };
  }

  private checkVersion(document: FakeDocument, baseVersion: number): void {
    if (baseVersion === document.version) return;
    const conflict: RpcError = {
      code: ERROR_CODE.E_VERSION_CONFLICT,
      message: '文档已经被别的操作修改',
    };
    throw conflict;
  }

  private commit(document: FakeDocument, step: Step): EditResult {
    step.forward();
    document.undo.push({ ...step, time: Date.now() });
    document.redo.length = 0;
    return this.changed(document, step.pages, step.pagesChanged);
  }

  private historyList(params: HistoryParams): HistoryList {
    const document = this.document(params.docId);
    const steps = [...document.undo, ...[...document.redo].reverse()];
    return {
      entries: steps.map((step, i) => ({ index: i + 1, label: step.label, time: step.time ?? 0 })),
      current: document.undo.length,
    };
  }

  /** 和真引擎一样：一步一步撤销或重做，版本号每步加 1，合成一条 `doc.changed`；原地不动时不推送。 */
  private jump(params: HistoryJumpParams): EditResult {
    const document = this.document(params.docId);
    if (params.index > document.undo.length + document.redo.length) {
      throw invalid(`历史记录跳不到第 ${params.index} 步`);
    }
    const pages = new Set<number>();
    let pagesChanged = false;
    let steps = 0;
    while (document.undo.length !== params.index) {
      const back = document.undo.length > params.index;
      const step = (back ? document.undo : document.redo).pop()!;
      if (back) step.backward();
      else step.forward();
      (back ? document.redo : document.undo).push(step);
      step.pages.forEach((page) => pages.add(page));
      pagesChanged ||= step.pagesChanged ?? false;
      steps++;
    }
    if (steps === 0) return { version: document.version };
    document.version += steps - 1;
    return this.changed(document, [...pages], pagesChanged);
  }

  private history(params: HistoryParams, direction: 'undo' | 'redo'): EditResult {
    const document = this.document(params.docId);
    const [from, to] =
      direction === 'undo' ? [document.undo, document.redo] : [document.redo, document.undo];
    const step = from.pop();
    // 真引擎也是借用“参数不合法”来报“没有可撤销的操作”
    if (!step) throw invalid(direction === 'undo' ? '没有可撤销的操作' : '没有可重做的操作');
    if (direction === 'undo') step.backward();
    else step.forward();
    to.push(step);
    return this.changed(document, step.pages, step.pagesChanged);
  }

  /** 版本号加 1，发 `doc.changed`，给出应答。 */
  private changed(
    document: FakeDocument,
    pages: readonly number[],
    pagesChanged = false,
  ): EditResult {
    document.version += 1;
    const event: DocChanged = {
      docId: document.docId,
      version: document.version,
      changes: pages.flatMap((index) => {
        const page = document.pages[index];
        if (!page) return [];
        const before = document.told.get(page.pageId) ?? [];
        const now = page.objects.map((object) => object.id);
        document.told.set(page.pageId, now);
        return [
          {
            pageId: page.pageId,
            added: now.filter((id) => !before.includes(id)),
            removed: before.filter((id) => !now.includes(id)),
            modified: [],
          },
        ];
      }),
      pagesChanged,
      ...(pagesChanged ? { pages: this.snapshot({ docId: document.docId }).pages } : {}),
    };
    if (this.eventFirst) this.transport.emit(EVENT.DOC_CHANGED, event);
    // 应答交到界面要过两个微任务，再晚一点发事件就是“应答先到”
    else setTimeout(() => this.transport.emit(EVENT.DOC_CHANGED, event), 0);
    return { version: document.version };
  }
}

/** 这次会话新加的对象（组件、置入的图片、画的形状、粘贴的）：只能叠加内容的页上也能改。套打底图是文件里本来就有的。 */
function isAdded(object: FakeObject): boolean {
  if (object.backdrop || object.original) return false;
  return (
    object.pasted === true ||
    object.comp !== undefined ||
    object.image !== undefined ||
    object.drawn === true
  );
}

/**
 * 复制时照抄一个对象。和真引擎一样：骑缝章的一条变成普通印章图片，字段名、填写顺序不抄；粘出来的算这次新加的。
 */
function copyOf(object: FakeObject): FakeChild {
  // 名字带上，锁不带
  const {
    id: _id,
    original: _original,
    locked: _locked,
    comp,
    image,
    text,
    bbox,
    ...rest
  } = object;
  const copy: FakeChild = {
    ...rest,
    bbox: bbox ? [...bbox] : null,
    pasted: true,
  };
  if (comp) {
    const { field: _field, ...plain } = comp;
    copy.comp = { ...plain, params: { ...comp.params } };
  }
  if (image) {
    const { seam: _seam, ...plain } = image;
    copy.image = plain;
  }
  if (text) copy.text = { ...text };
  return copy;
}

/** 复制时组的规矩：整组复制的带上组，只复制了组里一部分的不带。 */
function wholeGroupsOnly(page: FakePage, objects: readonly FakeObject[]): FakeObject[] {
  const copied = new Set(objects.map((o) => o.id));
  const partial = new Set(
    page.objects
      .filter((o) => !copied.has(o.id))
      .flatMap((o) => o.groups?.map((group) => group.id) ?? []),
  );
  return objects.map((object) => {
    const kept = object.groups?.filter((group) => !partial.has(group.id)) ?? [];
    return { ...object, groups: kept.length > 0 ? kept : undefined };
  });
}

/** 改它的命令要拦下的：套打底图、自己锁着的、在锁着的组里的。 */
function isLocked(object: FakeObject): boolean {
  return (
    object.backdrop === true ||
    object.locked === true ||
    (object.groups?.some((group) => group.locked) ?? false)
  );
}

/** 几个用户空间包围盒合起来的。 */
function unionBoxes(boxes: readonly UserBox[]): UserBox {
  return [
    Math.min(...boxes.map((box) => box[0])),
    Math.min(...boxes.map((box) => box[1])),
    Math.max(...boxes.map((box) => box[2])),
    Math.max(...boxes.map((box) => box[3])),
  ];
}

/** 能改样式的路径：组件画出来的不算。 */
function isPath(object: FakeObject): boolean {
  return object.kind === 'path' && !object.comp;
}

/** 能改混合模式的：路径、文字、图像、内容组；组件、印章、签名、底图不行。 */
function canBlend(object: FakeObject): boolean {
  if (object.comp || object.backdrop) return false;
  if (object.image && object.image.kind !== 'image') return false;
  return ['path', 'text', 'image', 'form'].includes(object.kind);
}

/** `obj.get` 的样子：颜色（看到的 RGB）、混合模式；路径另外给线宽、线型（描边的才有）和不透明度。 */
function styleDetail(object: FakeObject, spaces: ReadonlyMap<number, FakeNamedSpace>): StyleDetail {
  const rgb = (color: Color): Color => ({
    space: 'rgb',
    components:
      color.space === 'rgb'
        ? [...color.components]
        : seenRgb(color, spaces).map((value) => value / 255),
  });
  const fill = storedColor(object, 'fill', false);
  const stroke = storedColor(object, 'stroke', false);
  return {
    ...(fill ? { fill: rgb(fill) } : {}),
    ...(stroke ? { stroke: rgb(stroke) } : {}),
    ...(isPath(object) && object.stroke
      ? { lineWidth: object.lineWidth ?? 1, dash: object.dash ?? 'solid' }
      : {}),
    ...(isPath(object) ? { opacity: object.opacity ?? 1 } : {}),
    ...(canBlend(object) ? { blendMode: object.blendMode ?? 'normal' } : {}),
  };
}

/**
 * 对象上写的填充（描边）色。`paintOnly` 时只看路径和文字（`color.*` 只说它们的），别的（组件、图片）是 null。
 */
function storedColor(object: FakeObject, role: 'fill' | 'stroke', paintOnly = true): Color | null {
  const painted = !object.comp && (object.kind === 'path' || object.kind === 'text');
  if (paintOnly && !painted) return null;
  const components = role === 'fill' ? object.fill : object.stroke;
  if (!components) return null;
  const space = role === 'fill' ? object.fillSpace : object.strokeSpace;
  return {
    space: space?.space ?? 'rgb',
    components: [...components],
    ...(space?.space === 'named' ? { id: space.id } : {}),
  };
}

/** 一个对象用到的颜色（填充、描边各算一处）。 */
function paintedColors(object: FakeObject): Color[] {
  return [storedColor(object, 'fill'), storedColor(object, 'stroke')].filter(
    (color): color is Color => color !== null,
  );
}

/** 写到对象上的几项。 */
function paintPatch(role: 'fill' | 'stroke', color: Color): Partial<FakeObject> {
  const components = [...color.components];
  const space: FakeSpace | undefined =
    color.space === 'rgb'
      ? undefined
      : color.space === 'named'
        ? { space: 'named', id: color.id! }
        : { space: color.space };
  return role === 'fill'
    ? { fill: components, fillSpace: space }
    : { stroke: components, strokeSpace: space };
}

/** 色彩空间、分量个数、范围、编号有一样不对的，和真引擎一样按参数不合法拒绝。 */
function checkColor(color: Color, spaces: ReadonlyMap<number, FakeNamedSpace>): void {
  const count =
    color.space === 'named'
      ? spaces.get(color.id ?? -1)?.components
      : { rgb: 3, cmyk: 4, gray: 1 }[color.space];
  if (count === undefined) throw invalid(`不认识的色彩空间编号 ${color.id}`);
  if (color.components.length !== count) throw invalid('分量个数不对');
  if (!color.components.every((value) => value >= 0 && value <= 1)) throw invalid('分量超出 0–1');
}

/**
 * 一个颜色画出来看到的样子（0–255）。CMYK 比界面的公式估计暗一成，测试里分得出用的是引擎给的还是界面估的。
 */
function seenRgb(
  color: Color,
  spaces: ReadonlyMap<number, FakeNamedSpace>,
): [number, number, number] {
  const unit = (value: number) => Math.round(Math.min(1, Math.max(0, value)) * 255);
  const [a = 0, b = 0, c = 0, d = 0] = color.components;
  const cmyk = (): [number, number, number] => [
    unit((1 - a) * (1 - d) * 0.9),
    unit((1 - b) * (1 - d) * 0.9),
    unit((1 - c) * (1 - d) * 0.9),
  ];
  if (color.space === 'rgb') return [unit(a), unit(b), unit(c)];
  if (color.space === 'cmyk') return cmyk();
  if (color.space === 'gray') return [unit(a), unit(a), unit(a)];
  const space = spaces.get(color.id ?? -1);
  if (!space) throw invalid(`不认识的色彩空间编号 ${color.id}`);
  if (space.kind === 'icc') {
    if (space.components === 4) return cmyk();
    return space.components === 1 ? [unit(a), unit(a), unit(a)] : [unit(a), unit(b), unit(c)];
  }
  // 专色按浓度在纸白和满墨之间；几个墨一起的按平均浓度
  const tint =
    space.kind === 'separation' || space.kind === 'deviceN'
      ? color.components.reduce((sum, value) => sum + value, 0) / color.components.length
      : 1;
  return space.rgb.map((value) => Math.round(255 - (255 - value) * tint)) as [
    number,
    number,
    number,
  ];
}

function swatchOf(color: Color, spaces: ReadonlyMap<number, FakeNamedSpace>): Swatch {
  const space = color.space === 'named' ? spaces.get(color.id ?? -1) : undefined;
  return {
    color: { ...color, components: [...color.components] },
    rgb: seenRgb(color, spaces),
    ...(space ? { named: { kind: space.kind, colorants: [...space.colorants] } } : {}),
  };
}

function checkLineWidth(width: number): void {
  // 线宽在协议里是 f32，0.1 这样的数收发之后差一点点
  if (!(width >= LINE_WIDTH_MIN_PT - 1e-6 && width <= LINE_WIDTH_MAX_PT + 1e-6)) {
    throw styleInvalid(`线宽应在 ${LINE_WIDTH_MIN_PT}–${LINE_WIDTH_MAX_PT} pt 之间`);
  }
}

/** 改样式被拒绝：和真引擎一样 `message` 是给用户看的原因。 */
/** 太新的组件不能改参数（《接口协议》的 `E_COMP_TOO_NEW`），话和引擎的一样。 */
function tooNew(): RpcError {
  return {
    code: ERROR_CODE.E_COMP_TOO_NEW,
    message: '这个组件是用更新版本的 MagPDF 做的，需要更新软件才能修改',
  };
}

function styleInvalid(message: string): RpcError {
  return { code: ERROR_CODE.E_INVALID_ARGUMENT, message };
}

function invalid(detail: string): RpcError {
  return { code: ERROR_CODE.E_INVALID_ARGUMENT, message: '参数不合法', data: { detail } };
}

/** 编组、改名、锁定被拒绝：和真引擎一样 `message` 是给用户看的原因。 */
function groupInvalid(message: string): RpcError {
  return { code: ERROR_CODE.E_INVALID_ARGUMENT, message };
}

/** 参数不合法、原因直接给用户看：和真引擎一样放在 `message` 里。 */
function argumentInvalid(message: string): RpcError {
  return { code: ERROR_CODE.E_INVALID_ARGUMENT, message };
}

const isBarcodeType = (type: string) => type === 'code128' || type === 'qr' || isZintBarcode(type);

/** 条码组件读出来的码制；没列的（Code 128、GS1-128）是 `code128`。 */
const FAKE_SYMBOLOGIES: Readonly<Record<string, BarcodeSymbology>> = {
  qr: 'qrCode',
  code39: 'code39',
  ean13: 'ean13',
  upca: 'upcA',
  itf14: 'itf',
  datamatrix: 'dataMatrix',
  pdf417: 'pdf417',
};

/** 条码组件读出来的样子：码制照组件种类（货代组件照下面带的那一种），内容照参数。 */
function fakeBarcode(type: PlaceableComponent, params: ComponentValues): ReadBarcode {
  const kind = FREIGHT_COMPONENTS.includes(type) ? String(params.extra?.barcode) : type;
  return { symbology: FAKE_SYMBOLOGIES[kind] ?? 'code128', text: params.content, problems: [] };
}

/** 一段文字里校验位不对的箱号、空运单号；改正的写法只换校验位，空格、横线照原样。 */
function wrongNumbers(text: string): Omit<WrongNumber, 'quad'>[] {
  const found: Omit<WrongNumber, 'quad'>[] = [];
  const wrong = (kind: WrongNumber['kind'], written: string, digit: number) =>
    found.push({ kind, text: written, corrected: `${written.slice(0, -1)}${digit}` });
  const containers = /(?<![A-Z0-9])[A-Z]{3}[UJZ][ -]?\d{6}[ -]?\d(?![A-Z0-9])/g;
  for (const [match] of text.matchAll(containers)) {
    const number = parseContainerNo(match);
    if (number && !containerValid(number)) wrong('container', match, number.expected);
  }
  for (const [, match = ''] of text.matchAll(/(?:AWB|运单)\D*?(\d{3}[- ]?\d{4} ?\d{4})(?!\d)/gi)) {
    const number = parseAwbNo(match);
    if (number && !awbValid(number)) wrong('awb', match, number.expected);
  }
  return found;
}

type Linear = readonly [number, number, number, number];

/** 线性部分是 `own` 的对象再乘 `matrix`（左乘）之后的线性部分。 */
function transformLinear([a, b, c, d]: Linear, matrix: readonly number[]): Linear {
  const [ma, mb, mc, md] = matrix as [number, number, number, number];
  return [ma * a + mc * b, mb * a + md * b, ma * c + mc * d, mb * c + md * d];
}

/** 两条轴夹角的余弦，0 是垂直。 */
function skewOf([a, b, c, d]: Linear): number {
  const lengths = Math.hypot(a, b) * Math.hypot(c, d);
  return lengths > 0 ? Math.abs(a * c + b * d) / lengths : 0;
}

/** 横边既不是横的也不是竖的：按页面方向单向拉长就斜了。 */
function isTilted([a, b]: Linear): boolean {
  const [x, y] = [Math.abs(a), Math.abs(b)];
  return Math.min(x, y) > 1e-3 * Math.max(x, y);
}

/**
 * 条码翻了、斜了扫不出来（和真引擎一样看变换完的样子）：从正的翻成反的、比原来更斜的报原因；能做是 null。
 */
function barcodeRefusal(own: Linear, matrix: readonly number[]): string | null {
  const determinant = ([a, b, c, d]: Linear) => a * d - b * c;
  const turned = transformLinear(own, matrix);
  if (determinant(own) > 0 && determinant(turned) < 0) return '条码翻转以后扫不出来，不能翻转';
  return skewOf(turned) > skewOf(own) + 1e-3 ? '条码斜切以后扫不出来，不能斜切' : null;
}

function distortInvalid(message: string): RpcError {
  return { code: ERROR_CODE.E_INVALID_ARGUMENT, message };
}

/** 对象锁定着（套打底图、用户锁的），改它的命令整条不做。 */
function lockedError(message: string): RpcError {
  return { code: ERROR_CODE.E_OBJECT_LOCKED, message };
}

/** `edit.setMeta` 在历史记录里的名字，和真引擎一样。 */
function metaLabel(
  group: boolean,
  renamed: boolean,
  locked: boolean | undefined,
  count: number,
): string {
  if (group) {
    if (!renamed) return locked ? '锁定编组' : '解锁编组';
    return locked === undefined ? '改编组名称' : '改编组名称和锁定';
  }
  if (!renamed) return `${locked ? '锁定' : '解锁'} ${count} 个对象`;
  return locked === undefined ? '改对象名称' : '改对象名称和锁定';
}

/** 裁剪、替换图片被拒绝：和真引擎一样 `message` 是给用户看的原因。 */
function imageInvalid(message: string): RpcError {
  return { code: ERROR_CODE.E_INVALID_ARGUMENT, message };
}

/** 剪切、去掉剪切被拒绝：和真引擎一样 `message` 是给用户看的原因。 */
function clipInvalid(message: string): RpcError {
  return { code: ERROR_CODE.E_INVALID_ARGUMENT, message };
}

/** 复制、粘贴、复制对象被拒绝：同上。 */
function pasteInvalid(message: string): RpcError {
  return { code: ERROR_CODE.E_INVALID_ARGUMENT, message };
}

/** `render.region` 的参数不合格：和真引擎一样 `message` 就是能给用户看的原因。 */
function regionInvalid(message: string): RpcError {
  return { code: ERROR_CODE.E_INVALID_ARGUMENT, message };
}

const CRC_TABLE = (() => {
  const table = new Uint32Array(256);
  for (let n = 0; n < 256; n++) {
    let c = n;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    table[n] = c >>> 0;
  }
  return table;
})();

function crc32(bytes: Uint8Array): number {
  let c = 0xffffffff;
  for (const byte of bytes) c = CRC_TABLE[(c ^ byte) & 0xff]! ^ (c >>> 8);
  return (c ^ 0xffffffff) >>> 0;
}

function adler32(bytes: Uint8Array): number {
  let a = 1;
  let b = 0;
  for (const byte of bytes) {
    a = (a + byte) % 65521;
    b = (b + a) % 65521;
  }
  return ((b << 16) | a) >>> 0;
}

function u32be(value: number): number[] {
  return [(value >>> 24) & 0xff, (value >>> 16) & 0xff, (value >>> 8) & 0xff, value & 0xff];
}

/** 一个 PNG 数据块：长度、类型、数据、校验。 */
function pngChunk(type: string, data: Uint8Array): Uint8Array {
  const chunk = new Uint8Array(12 + data.length);
  chunk.set(u32be(data.length), 0);
  for (let i = 0; i < 4; i++) chunk[4 + i] = type.charCodeAt(i);
  chunk.set(data, 8);
  chunk.set(u32be(crc32(chunk.subarray(4, 8 + data.length))), 8 + data.length);
  return chunk;
}

/**
 * 宽 `width`、高 `height` 的纯白 PNG（Base64）：1 位灰度，压缩用不压缩的块。是真的、能解码的 PNG，
 * 大小和请求的一样，不用在测试里存一大张图。
 */
function fakeWhitePng(width: number, height: number): string {
  const rowBytes = 1 + Math.ceil(width / 8);
  const raw = new Uint8Array(rowBytes * height).fill(0xff);
  for (let y = 0; y < height; y++) raw[y * rowBytes] = 0; // 每行的滤波方式：无
  const blocks = Math.ceil(raw.length / 0xffff);
  const zlib = new Uint8Array(2 + raw.length + 5 * blocks + 4);
  zlib.set([0x78, 0x01]);
  let at = 2;
  for (let b = 0; b < blocks; b++) {
    const block = raw.subarray(b * 0xffff, (b + 1) * 0xffff);
    const n = block.length;
    zlib.set([b === blocks - 1 ? 1 : 0, n & 0xff, n >>> 8, ~n & 0xff, (~n >>> 8) & 0xff], at);
    zlib.set(block, at + 5);
    at += 5 + n;
  }
  zlib.set(u32be(adler32(raw)), at);
  const parts = [
    Uint8Array.of(0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a),
    pngChunk('IHDR', Uint8Array.from([...u32be(width), ...u32be(height), 1, 0, 0, 0, 0])),
    pngChunk('IDAT', zlib),
    pngChunk('IEND', new Uint8Array(0)),
  ];
  const png = new Uint8Array(parts.reduce((sum, part) => sum + part.length, 0));
  let offset = 0;
  for (const part of parts) {
    png.set(part, offset);
    offset += part.length;
  }
  let text = '';
  for (let from = 0; from < png.length; from += 0x8000) {
    text += String.fromCharCode(...png.subarray(from, from + 0x8000));
  }
  return btoa(text);
}

/** 内容组拆不了：和真引擎一样报 `E_FORM_NOT_EXPLODABLE`，`message` 是给用户看的原因。 */
function notExplodable(message: string): RpcError {
  return { code: ERROR_CODE.E_FORM_NOT_EXPLODABLE, message };
}

/** 骑缝章的参数检查没过：和真引擎一样报 `E_COMP_INVALID`，`data.checks[0]` 标出是哪个参数、为什么。 */
function seamInvalid(key: string, message: string): RpcError {
  return {
    code: ERROR_CODE.E_COMP_INVALID,
    message,
    data: { checks: [{ severity: 'error', key, message }] },
  };
}

/** PDF 的 14 款标准字体：Helvetica、Times、Courier、Symbol、ZapfDingbats 各族 */
const STANDARD_FONT = /^(Helvetica|Times-|Courier|Symbol$|ZapfDingbats$)/;

/**
 * 假引擎的字体状态规则（真引擎看文档里的字体字典和系统里的字体，这里只摆出五种情形，让测试能造出来）：
 * 带子集前缀（`ABCDEF+`）的是 `subset`，名字去掉前缀；`embedded` 为真的、没有名字的（Type3）是 `embedded`；
 * 标准字体族的名字是 `standard`；对得上假系统字体（族名或别名，去掉 `-Bold` 之类的后缀）的是 `system`；
 * 别的都是 `missing`。名字对得上假系统字体的都带 `family`（族名）。
 */
function fontStateOf(font: string, embedded = false): Omit<DocumentFont, 'uses'> {
  const subset = /^[A-Z]{6}\+/.test(font);
  const name = subset ? font.slice(7) : font;
  const match = fakeFont(name.replace(/-(Bold|Italic|BoldItalic)$/, ''));
  const family = match ? { family: match.family } : {};
  if (subset) return { name, state: 'subset', ...family };
  if (embedded || name === '') return { name, state: 'embedded', ...family };
  if (STANDARD_FONT.test(name)) return { name, state: 'standard', ...family };
  if (match) return { name, state: 'system', ...family };
  return { name, state: 'missing' };
}

/** 按码点比较两个字符串（`font.document` 的 `fonts` 按名字的码点顺序排） */
function byCodePoint(a: string, b: string): number {
  const left = Array.from(a);
  const right = Array.from(b);
  for (let i = 0; i < Math.min(left.length, right.length); i++) {
    const difference = left[i]!.codePointAt(0)! - right[i]!.codePointAt(0)!;
    if (difference !== 0) return difference;
  }
  return left.length - right.length;
}

/** 一页上用到的字体：只算页面上的文字对象（组件不算），同一款（名字、状态都相同）一项 */
function pageFonts(page: FakePage): DocumentFont[] {
  const fonts = new Map<string, DocumentFont>();
  for (const object of page.objects) {
    if (object.kind !== 'text' || object.comp || !object.text) continue;
    const font = fontStateOf(object.text.font, object.text.embedded === true);
    const key = `${font.state}:${font.name}`;
    const seen = fonts.get(key);
    fonts.set(key, seen ? { ...seen, uses: seen.uses + 1 } : { ...font, uses: 1 });
  }
  return [...fonts.values()].sort(
    (a, b) => byCodePoint(a.name, b.name) || byCodePoint(a.state, b.state),
  );
}

/** 和真引擎记下的一样：Code 128 没勾“显示可读文字”时不记这一项。 */
function recordedParams<T extends ComponentValues>(type: string, params: T): T {
  if (type !== 'code128' || params.extra?.showText !== false) return params;
  const { showText: _off, ...rest } = params.extra;
  const { extra: _extra, ...others } = params;
  return (Object.keys(rest).length > 0 ? { ...others, extra: rest } : others) as T;
}

/** 和真引擎一样：条码只认 ASCII（文本什么字都行）；不合法时报 `E_COMP_INVALID`，`data.checks` 标出参数。 */
function checkComponent(type: string, params: ComponentValues): void {
  if (!isPlaceable(type)) throw invalid(`不认识组件类型 ${type}`);
  const problem = validateComponent(type, params) ?? textFontProblem(type, params);
  if (!problem) return;
  const error: RpcError = {
    code: ERROR_CODE.E_COMP_INVALID,
    message: problem.message,
    data: { checks: [{ severity: 'error', ...problem }] },
  };
  throw error;
}

/**
 * 文本组件选的字体选不了（系统里没有、没有要的粗体斜体、不许嵌入）：和真引擎一样按参数报，
 * 字体的问题标在 `extra.font`，缺粗体、斜体标在对应的开关上。没选字体（自动）的没有问题。
 */
function textFontProblem(
  type: string,
  params: ComponentValues,
): { readonly key: string; readonly message: string } | null {
  if (type !== 'text') return null;
  const name = String(params.extra?.font ?? '').trim();
  if (!name) return null;
  const bold = params.extra?.bold === true;
  const italic = params.extra?.italic === true;
  const problem = fontProblem(name, bold, italic);
  if (!problem) return null;
  if (problem.kind !== 'noStyle') return { key: 'extra.font', message: problem.message };
  const key = bold && !fakeFont(name)?.bold ? 'extra.bold' : 'extra.italic';
  return { key, message: problem.message };
}

/** 两个框的交集；没有重叠时是 null。 */
function intersectBoxes(a: UserBox, b: UserBox): UserBox | null {
  const out: UserBox = [
    Math.max(a[0], b[0]),
    Math.max(a[1], b[1]),
    Math.min(a[2], b[2]),
    Math.min(a[3], b[3]),
  ];
  return out[2] > out[0] && out[3] > out[1] ? out : null;
}

/** 露出来的部分：没有剪切时就是 `bbox`，一点都露不出来时是 null。 */
function visibleBox(object: FakeObject): UserBox | null {
  if (!object.bbox || !object.clip) return object.bbox;
  return intersectBoxes(object.bbox, object.clip);
}

/** 按露出来的那一块和裁剪比例反推整张图的框（假引擎不算旋转）。 */
function wholeImageBox(box: UserBox, crop: ImageCropInfo['rect']): UserBox {
  const width = (box[2] - box[0]) / (crop[2] - crop[0]);
  const height = (box[3] - box[1]) / (crop[3] - crop[1]);
  const left = box[0] - crop[0] * width;
  const top = box[3] + crop[1] * height;
  return [left, top - height, left + width, top];
}

/** 包围盒的四个角按矩阵变换之后的包围盒。 */
function transformBox(matrix: readonly number[], box: UserBox): UserBox {
  const [a, b, c, d, e, f] = matrix as [number, number, number, number, number, number];
  const corners = [
    [box[0], box[1]],
    [box[2], box[1]],
    [box[0], box[3]],
    [box[2], box[3]],
  ].map(([x, y]) => [a * x! + c * y! + e, b * x! + d * y! + f] as const);
  const xs = corners.map((p) => p[0]);
  const ys = corners.map((p) => p[1]);
  return [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)];
}
