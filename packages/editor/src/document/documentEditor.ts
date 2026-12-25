import type {
  BlendMode,
  BarcodeRead,
  DocumentFont,
  FontChoice,
  ImageCropInfo,
  LineDash,
  SeamEdge,
  ShapeKind,
  SystemFont,
  TransformLabel,
  WrongNumbers,
} from '@magpdf/protocol';
import type { Point, Rect } from '../geometry';
import type { BuiltinFontUse } from './builtinFonts';
import type {
  AppColor,
  ObjectColorInfo,
  OriginalColor,
  PageColorList,
  PaintRole,
  PickedColorInfo,
} from './colors';
import type { ComponentValues, PlaceableComponent } from './components';
import type { Matrix } from './pageSpace';
import type { PlainDash } from './shapes';
import type { ImageKind } from './types';
import type { ZOrderTarget } from './zOrder';

/** 对一页上的若干对象做同一个变换。 */
export interface PageTransform {
  /** 页序号 */
  readonly page: number;
  readonly ids: readonly string[];
  /** 页面坐标（pt，左上角为原点，y 向下）里的仿射变换 */
  readonly matrix: Matrix;
}

/** 单行编辑框里打的字改上去会怎样（`text.checkText`，什么也不改）。 */
export interface TextCheck {
  /** 会换字体的字（不含空白），不重复；没有时是空串 */
  readonly substituted: string;
  /** 换上去的字体的名字（系统里的名字，对不上就是 PDF 里的）；没有字换字体时是空串 */
  readonly font: string;
  /** 这样改会被拒绝的原因，能直接显示；能改时没有 */
  readonly blocked?: string;
}

/** 文字对象现在的文字（属性面板显示、修改）。 */
export interface TextInfo {
  readonly content: string;
  /** 字体名，去掉了子集前缀；读不出时为空 */
  readonly font: string;
  /** 字号（pt） */
  readonly size: number;
  readonly editable: boolean;
  /** 不能改时的原因，可以直接显示 */
  readonly reason?: string;
}

/** 改字的范围：`object` 只改这一个对象的文字，`line` 改它所在的整行（方案 5.2）。 */
export type TextScope = 'object' | 'line';

/**
 * 一整行文字（`text.line`）：点到的文字对象所在的行。双击、文字工具点已有的文字时先问一下，编辑框盖住整行，
 * 提交时按 `line` 范围改字。
 */
export interface TextLineInfo {
  /** 这一行里的对象，按阅读顺序（点到的那个一定在里面）。编号是界面的对象编号 */
  readonly ids: readonly string[];
  /** 整行的字；两个对象之间看着有空格、文件里没有空格字符的地方补了一个空格 */
  readonly text: string;
  /** 整行的包围盒（页面坐标，pt）；引擎给不出来时为 null */
  readonly bounds: Rect | null;
  /**
   * 每个对象占 `text` 里的哪一段：`start`、`end` 按字符（Unicode 码点）数，不是 JavaScript 字符串的下标；
   * 补出来的空格不属于任何一段。
   */
  readonly segments: readonly {
    readonly id: string;
    readonly start: number;
    readonly end: number;
  }[];
  /** 点的那个对象自己不能改时的原因，可以直接显示 */
  readonly blocked?: string;
}

/** 改字的选项。 */
export interface SetTextOptions {
  /** 改的范围，不给是 `object` */
  readonly scope?: TextScope;
}

/** 对象画出来用的颜色，`#rrggbb`；没有填充（描边）时为 null。后三项只有路径有。 */
export interface StyleInfo {
  readonly fill: string | null;
  readonly stroke: string | null;
  /** 页面上看到的线宽（pt）；不描边的路径没有 */
  readonly lineWidth?: number;
  /** 线型（`custom` 是文件里别的虚线）；不描边的路径没有 */
  readonly dash?: LineDash;
  /** 不透明度（0–1），填充和描边一起 */
  readonly opacity?: number;
  /** 混合模式；组件、印章、签名、底图，或者文件里查不出来时没有 */
  readonly blendMode?: BlendMode;
}

/** 改路径的样子（`edit.setStyle`），一次只改一样。颜色是 `#rrggbb`；改填充色用 {@link DocumentEditor.setFill}。 */
export type PathStylePatch =
  | { readonly stroke: string }
  | { readonly noFill: true }
  | { readonly noStroke: true }
  | { readonly lineWidth: number }
  | { readonly dash: PlainDash }
  | { readonly opacity: number };

/** 要画的形状（`edit.insertShape`）。 */
export interface ShapeRequest {
  readonly shape: ShapeKind;
  /** 页面坐标（pt，左上角为原点，y 向下）：直线是两头，别的是外框的两个对角 */
  readonly from: Point;
  readonly to: Point;
  /** `#rrggbb`；null 是不画。填充、描边至少有一样，直线只有描边 */
  readonly fill: string | null;
  readonly stroke: string | null;
  /** 原色（CMYK、灰度、专色），有就按它写；别的文档的 `named` 原色不用，按 `fill`、`stroke` 写 */
  readonly fillOriginal?: OriginalColor;
  readonly strokeOriginal?: OriginalColor;
  /** 线宽（pt） */
  readonly lineWidth: number;
  readonly dash: PlainDash;
  /** 圆角半径（pt），只有圆角矩形用 */
  readonly radius?: number;
}

/** 一页上用到的字体（字体面板用）：引擎排好的顺序，一款字体（名字加状态）一项。 */
export interface PageFontList {
  /** 页序号 */
  readonly page: number;
  readonly fonts: readonly DocumentFont[];
}

/**
 * 一页原有的内容能不能改（保真校验的结论，方案 2.3）：`full` 能改；`addOnly` 不能改、只能往上添加；`viewOnly` 连添加
 * 都不行。
 */
export interface PageEditability {
  /** 页序号 */
  readonly page: number;
  readonly editable: 'full' | 'addOnly' | 'viewOnly';
}

/** 一页的对象上记着的事（存为模板时的检查用）。 */
export interface PageObjectMarks {
  /** 页序号 */
  readonly page: number;
  /** 锁定了几个对象：只数存得进文件的锁定，套打底图不算，锁着的组按里面的对象数 */
  readonly locked: number;
  /** 有没有识别文字层 */
  readonly textLayer: boolean;
}

/** 改普通文字对象的字体、字号：至少给一样，两样都给时算一步。 */
export interface TextFontChange {
  readonly font?: FontChoice;
  /** 字号（pt） */
  readonly size?: number;
}

/** 改完之后引擎给的字体名和字号，和再读一次文字详情读到的一样。 */
export interface TextFontResult {
  readonly font: string;
  readonly size: number;
}

/** 盖骑缝章的请求：把一枚印章按页数切成竖条，每页一条，贴在页面的边上（《组件参数定义》4.11）。 */
export interface SeamSealRequest {
  /** 要盖的页（页序号），按页面先后排好、不重复，2–200 个；分片的先后就是页的先后 */
  readonly pages: readonly number[];
  /** 印章图片的文件名，记在对象上 */
  readonly name: string;
  /** 印章图片（PNG 或 JPEG）的 Base64 */
  readonly data: string;
  /** 盖在页面的哪一边（按显示出来的方向）：盖在右边时第 1 页拿最左边的一条，盖在左边时第 1 页拿最右边的一条 */
  readonly edge: SeamEdge;
  /** 整枚印章的宽（pt） */
  readonly width: number;
  /** 印章顶边离页面顶边的距离（pt，按显示出来的方向）；null 是每页各自上下居中 */
  readonly top: number | null;
}

/** 删除对象的选项。 */
export interface DeleteOptions {
  /** 删的是骑缝章的分片时，同一枚章在别的页上的分片也一起删（还是一次撤销）。 */
  readonly withSeamGroup?: boolean;
}

/** 复制（`clipboard.copy`）的结果：界面要记的和要放进系统剪贴板的。 */
export interface CopiedObjects {
  /** 引擎剪贴板的记号，粘贴时带上 */
  readonly token: string;
  readonly count: number;
  /** 复制时这几个对象露出来的外框（复制时那一页的页面坐标，pt，左上角为原点） */
  readonly bounds: Rect;
  /** 复制的是哪一页：引擎的页编号，页面增删、挪动后不变（见 {@link DocumentEditor.pageKey}） */
  readonly pageKey: number;
  /** 里面的文字对象、文本组件的字，从上到下一行一个拼起来；没有字是空串 */
  readonly text: string;
}

/** 剪切时的回调。 */
export interface CutFeedback {
  /** 复制成了（引擎剪贴板里已经是这几个对象），接着删 */
  readonly copied: (result: CopiedObjects) => void;
  /** 删掉了 */
  readonly done: () => void;
  /** 复制不成（什么也没删），或者删不掉；`message` 可以直接显示 */
  readonly failed: (message: string) => void;
}

/** 图层面板里拖进、拖出编组（`edit.regroup`）：同一页上的几个对象换到另一组（或最外层），同时放到指定的层次。 */
export interface RegroupMove {
  /** 要挪的对象。`from` 里面的小组整个跟着走，要带全 */
  readonly ids: readonly string[];
  /** 从哪一组里拿出来（组编号）；null 是它们在最外层 */
  readonly from: string | null;
  /** 放进哪一组；null 是放到最外层 */
  readonly into: string | null;
  /** 和调层级的 `{ index }` 一样：没挪的对象从下往上数，放在第几个的位置 */
  readonly index: number;
}

/** 改名、锁定改的是谁：几个对象自己（同一页上），或者第 `page` 页上的一个编组。 */
export type MetaTarget =
  | { readonly ids: readonly string[] }
  | { readonly group: { readonly page: number; readonly id: string } };

/** 改名、锁定、设不打印（`edit.setMeta`）：至少给一样。`name` 是空串时去掉名字，恢复默认。 */
export interface MetaPatch {
  readonly name?: string;
  readonly locked?: boolean;
  /** 设为不打印（真）、恢复打印（假）。只能和 `ids` 一起给：编组要给组里全部对象 */
  readonly noPrint?: boolean;
}

/** 解散组件（`comp.dissolve`）的结果。 */
export interface DissolveResult {
  /** 解散了几个组件 */
  readonly dissolved: number;
  /** 其中拆不开、只去掉组件标记、留成一个内容组的有几个 */
  readonly keptWhole: number;
}

/**
 * 调用的人想自己说明结果时给的回调（字符面板把原因写进状态栏、让控件退回原来的值）。给了它：做成了调 `done`，
 * 做不成调 `failed`（`message` 是引擎写给用户看的原因，可以直接显示），宿主不再弹框；没给的话做不成时由
 * 宿主弹框告诉用户。两个回调二选一、只调一次。
 */
export interface EditFeedback<R = void> {
  readonly done?: (result: R) => void;
  readonly failed: (message: string) => void;
}

/**
 * 一份文档的修改入口。
 *
 * 引擎打开的文档，修改由引擎执行（方案 3.1：界面只持有只读快照，所有修改都以命令发给引擎）：
 * 画布把工具产生的修改交给它，结果经快照的更新回到界面上。没有它的文档（模拟文档）直接改 store 里的快照。
 *
 * 这些方法都立即返回，不等引擎。做不成的时候（比如这一页只能叠加内容）由宿主告诉用户，界面恢复原状。
 */
export interface DocumentEditor {
  /**
   * 变换对象，算一步撤销。几页上都有选中的对象时每页一条（对齐、分布时一个单位一条），各条的矩阵都是那一页的页面
   * 坐标里的。`label` 是历史记录里怎么叫（不给是移动、变换）。
   */
  transformObjects(changes: readonly PageTransform[], label?: TransformLabel): void;
  /**
   * 删除对象。`options.withSeamGroup` 见 {@link DeleteOptions}；不给就只删 `ids` 里的。给了 `feedback` 时做成了、
   * 做不成都告诉它（保存前删隐藏对象时，删掉了才接着保存）。
   */
  deleteObjects(ids: readonly string[], options?: DeleteOptions, feedback?: EditFeedback): void;
  /**
   * 置入组件，左上角放在 `at`（页面坐标，pt）。放好之后选中它。参数用默认值；`values` 里给了的项（文字工具新建
   * 文字时给内容、字号和不是默认值的样式）换掉默认值。给了 `feedback` 时引擎拒绝（比如选的字体不能用）由它说明。
   * `placed` 只在放成了时调一次（组件面板记“最近使用”用的），不影响出错时谁来说明。
   */
  placeComponent(
    page: number,
    kind: PlaceableComponent,
    at: Point,
    values?: Partial<ComponentValues>,
    feedback?: EditFeedback,
    placed?: () => void,
  ): void;
  /**
   * 把用户选中的图片嵌到页面中，左上角放在 `at`。`kind` 不给时是普通图片。放成了调 `placed`。
   */
  placeImage?(page: number, file: File, at: Point, kind?: ImageKind, placed?: () => void): void;
  /**
   * 在页面上画一个形状，画好之后选中它。画出来的是普通路径，不是组件。只能叠加内容的页上也能画。界面上不先改；
   * 引擎拒绝时给了 `feedback` 由它说明，没给由宿主弹框。画成了调 `placed`。
   */
  insertShape?(
    page: number,
    request: ShapeRequest,
    feedback?: EditFeedback,
    placed?: () => void,
  ): void;
  /**
   * 盖骑缝章：把印章切成 `pages.length` 条，每页盖一条，一条命令、撤销一步。盖好之后选中第一个页上的那一条。
   * 页面不先改，分片随页面的对象列表回来。引擎拒绝（页数太多、图片太小、印章伸出页面等）由 `feedback.failed`
   * 说明原因（可以直接显示）；没给 `feedback` 时由宿主弹框。做成了 `feedback.done` 得到盖了几页。
   */
  placeSeamSeal?(request: SeamSealRequest, feedback?: EditFeedback<{ pages: number }>): void;
  /** 改图片印章、签名的不透明度（0.3–1）。 */
  setImageOpacity?(id: string, opacity: number): void;
  /**
   * 读一张图整张的样子（连已经裁掉的部分，正着看）和现在露出来的是哪一块（`obj.imageCrop`），裁剪对话框打开时读。
   * 只读：不进编辑队列、不产生历史记录，但会等这份文档排着的修改都有了结果再问，读到的是改完的样子。读不出时
   * 拒绝，原因可以直接显示。这一个要等引擎。
   */
  readImageCrop?(id: string): Promise<ImageCropInfo>;
  /**
   * 裁剪一张图（`edit.cropImage`）：只露出 `rect` 里的部分（整张图正着看时占宽、高的比例 `[左, 上, 右, 下]`，
   * 左上角是原点），null 是恢复整张图。图里的像素不动，以后还能改、能恢复。页面不先改。做不成时由
   * `feedback.failed` 说明原因（可以直接显示）；没给 `feedback` 时由宿主弹框。
   */
  cropImage?(id: string, rect: ImageCropInfo['rect'] | null, feedback?: EditFeedback): void;
  /**
   * 把一张图换成用户选的 PNG、JPEG（`edit.replaceImage`）：新图放在原来看得见的框里，比例不变、放得下为止、居中，
   * 编号、层级、不透明度、转的角度不变。页面不先改。做不成时由 `feedback.failed` 说明原因。
   */
  replaceImage?(id: string, file: File, feedback?: EditFeedback): void;
  /**
   * 裁剪一页：只留 `rect`（这一页现在的页面坐标，pt）里的部分。改的是页面的可见区域，内容不动；页面不先改，
   * 新的尺寸随页面列表回来。
   */
  cropPage?(page: number, rect: Rect): void;
  /**
   * 改组件参数，只给要改的项。按新参数重新生成，左上角不动；给了 `at`（页面坐标，pt）时左上角挪到那里，
   * 和改参数算一步。给了 `feedback` 时引擎拒绝由它说明（字符面板、段落面板改文本组件的样式时用）。
   * 一项都不给时，只有被别的软件改过的组件（`component.modified`）会照现在的参数重新生成。
   */
  updateComponent(
    id: string,
    values: Partial<ComponentValues>,
    feedback?: EditFeedback,
    at?: Point,
  ): void;
  /** 给字段起名字（套打，方案 10.6），去首尾空白，空的是去掉名字。 */
  setField?(id: string, name: string, feedback?: EditFeedback): void;
  /**
   * 设置一页上字段的填写顺序（套打，方案 10.6）：`ids` 依次编成 1、2、3……，这一页上没列出的字段去掉编号。
   */
  setTabOrder?(page: number, ids: readonly string[], feedback?: EditFeedback): void;
  /** 读文字对象的文字。不是文字对象（或者是文本组件）时为 null。这一个要等引擎。 */
  readText(id: string): Promise<TextInfo | null>;
  /**
   * 读文字对象所在的一整行（`text.line`）。不是文字对象（或者是文本组件）、引擎问不到时为 null；这一个要等引擎。
   * 没有这个方法的（模拟文档、老引擎）按只改一个对象走。
   */
  readTextLine?(id: string): Promise<TextLineInfo | null>;
  /**
   * 问一问把文字对象改成 `text`（`scope` 和 `setText` 的一样）会换哪些字的字体、改不改得了，什么也不改。这一个
   * 要等引擎。没有这个方法的（模拟文档、老引擎）是 null，界面上什么也不出。
   */
  checkText?(id: string, text: string, scope: 'object' | 'line'): Promise<TextCheck | null>;
  /**
   * 把文字对象的文字换掉（方案 5.2 三级回退）。`scope` 是 `line`（默认 `object`）时 `text` 是整行的新文字：
   * 没改的对象不动，后面的对象跟着平移，缺的字只换缺的那几个字的字体；做完选中这一行里的全部对象。
   * 换了字体时由宿主在状态栏上说一声，说是哪几个字、换成了什么。
   */
  setText(id: string, text: string, options?: SetTextOptions): void;
  /** 读对象的颜色。这一个要等引擎。 */
  readStyle(id: string): Promise<StyleInfo>;
  /** 读几个对象的样子，一次问完，结果和 `ids` 一样的先后。没有这个方法时一个一个读。这一个要等引擎。 */
  readStyles?(ids: readonly string[]): Promise<readonly StyleInfo[]>;
  /** 改填充色（`#rrggbb`），不透明度不动。给了 `feedback` 时引擎拒绝由它说明。 */
  setFill(ids: readonly string[], color: string, feedback?: EditFeedback): void;
  /**
   * 把几个对象的填充或描边改成一个颜色（`edit.setStyle`），一条命令、撤销一步。有原色的照原色写进路径（CMYK、专色
   * 不变成 RGB）；文字和文本组件只有填充色，存成看到的颜色。给了 `feedback` 时做成了、做不成都告诉它。
   */
  setPaint?(
    ids: readonly string[],
    role: PaintRole,
    color: AppColor,
    feedback?: EditFeedback,
  ): void;
  /**
   * 几个对象文件里写的填充色、描边色（`color.objects`），每个 id 一项，顺序一样。只读：不进编辑队列、不产生历史
   * 记录，但会等这份文档排着的修改都有了结果再问。这一个要等引擎。
   */
  objectColors?(ids: readonly string[]): Promise<readonly ObjectColorInfo[]>;
  /**
   * 这几页（页序号）的路径、文字用到的颜色（`color.document`，颜色面板用）：每页一项，顺序和 `pages` 一样。只读，
   * 和 {@link documentFonts} 一样：等排着的修改，等的时候删掉的页不问、不在结果里。
   */
  documentColors?(pages: readonly number[]): Promise<readonly PageColorList[]>;
  /**
   * 吸页面上一个点的颜色（`color.pick`，吸管）。`at` 是页面坐标，`scale` 是现在 1 pt 对应几个设备像素。只读，等排着
   * 的修改。这一个要等引擎。
   */
  pickColor?(page: number, at: Point, scale: number): Promise<PickedColorInfo>;
  /** 一个颜色渲染出来看到的样子（`color.show`），`#rrggbb`。只读。 */
  showColor?(color: AppColor): Promise<string>;
  /**
   * 改路径的描边色、线宽、线型、不透明度，或者去掉填充、描边，几个一起改是一步撤销。里面有不是路径的对象时引擎
   * 整条不做。界面上不先改；给了 `feedback` 时引擎拒绝由它说明，没给由宿主弹框。
   */
  setPathStyle?(ids: readonly string[], patch: PathStylePatch, feedback?: EditFeedback): void;
  /**
   * 改混合模式（路径、文字、图像、内容组，几个一起改是一步撤销）。里面有改不了的对象时引擎整条不做。
   * 给了 `feedback` 时引擎拒绝由它说明。
   */
  setBlendMode?(ids: readonly string[], mode: BlendMode, feedback?: EditFeedback): void;
  /**
   * 系统里装的字体（`font.system`，字体下拉用）：有汉字的排在前面，引擎排好的顺序不要再动。每个引擎会话只问
   * 一次，之后用缓存；问不到时拒绝，下一次再问。
   */
  listFonts?(): Promise<readonly SystemFont[]>;
  /**
   * 让 `name` 指的内置字体能在页面上显示（`name` 是字体下拉里的族名或别名，或者原有文字在 PDF 里的字体名；
   * `bold` 要粗体）：还没装进页面的话向主进程要字体文件装上。返回 CSS 里该写的族名和粗细；不是内置字体、拿不到
   * 时返回 null（用后备字体显示）。不会拒绝。
   */
  useBuiltinFont?(name: string, bold: boolean): Promise<BuiltinFontUse | null>;
  /**
   * 这几页上用到的字体（`font.document`，字体面板用）：每页一项，顺序和 `pages` 一样；`pages` 是页序号，一次最多
   * 100 页，不能重复。只读：不进编辑队列、不产生历史记录，但会等这份文档排着的修改都发出去再问，查到的是修改之后的
   * 样子。等的时候被删掉的页不问，也不在结果里；文档关了、引擎在重启、问的页一页都不在了时拒绝。
   */
  documentFonts?(pages: readonly number[]): Promise<readonly PageFontList[]>;
  /**
   * 这几页（页序号）原有的内容能不能改（`fidelity.check`，没校验过的现在校验）：每页一项。只读，规矩同
   * {@link documentFonts}。
   */
  checkFidelity?(pages: readonly number[]): Promise<readonly PageEditability[]>;
  /**
   * 这几页（页序号）锁定了几个对象、有没有识别文字层（`obj.list`）：每页一项。只读，规矩同 {@link documentFonts}。
   * 读到的对象不放进界面，几百页的文档也不用都留在内存里。
   */
  objectMarks?(pages: readonly number[]): Promise<readonly PageObjectMarks[]>;
  /**
   * 改普通文字对象的字体、字号（`edit.setTextFont`，文字内容、位置、颜色不变）。文本组件的字体在组件参数里，
   * 用 {@link updateComponent}。不能改的（文字不能编辑、字体不许嵌入、字体里缺字）由 `feedback.failed` 说明原因；
   * 没给 `feedback` 时由宿主弹框。做成了 `feedback.done` 得到引擎给的字体名和字号。
   */
  setTextFont?(id: string, change: TextFontChange, feedback?: EditFeedback<TextFontResult>): void;
  /**
   * 拆开内容组（`edit.explodeForm`，Form XObject）：引擎改不了内容组里面的对象，所以把它拆成页面上一个个单独的对象，
   * 摆在原来内容组的层级位置上，内容组本身去掉；一条命令、撤销一步（撤销把内容组原样放回来）。页面不先改，拆出来
   * 的对象随对象列表回来，回来之后选中它们。引擎拒绝（拆开后外观会变、里面是空的、对象太多、这是组件或识别出来的
   * 文字层、这一页只能添加内容）由 `feedback.failed` 说明原因（可以直接显示）；没给 `feedback` 时由宿主弹框。
   * 做成了 `feedback.done` 得到拆出来几个对象。
   */
  explodeForm?(id: string, feedback?: EditFeedback<{ count: number }>): void;
  /**
   * 解散组件（`comp.dissolve`）：`ids` 里的组件去掉组件标记，内容拆成普通对象（单个文字对象的只去掉标记），几个
   * 一起也是一步撤销。页面不先改，拆出来的对象随对象列表回来，回来之后选中它们。引擎拒绝（锁定、页面不能改……）
   * 由 `feedback.failed` 说明原因（可以直接显示）。
   */
  dissolveComponents?(ids: readonly string[], feedback: EditFeedback<DissolveResult>): void;
  /**
   * 读对象里的条码（`barcode.read`）。只读：不进编辑队列、不产生历史记录，但会等这份文档排着的修改都有了结果再
   * 问。引擎还没有这个功能时给 null（界面什么也不显示）；别的原因读不出来时拒绝。
   */
  readBarcode?(id: string): Promise<BarcodeRead | null>;
  /**
   * 查第 `page` 页原有文字里校验位不对的箱号、空运单号（`text.checkNumbers`）。只读，规矩同 {@link readBarcode}。
   */
  checkNumbers?(page: number): Promise<WrongNumbers | null>;
  /**
   * 剪切路径（`edit.setClip`）。`shape` 是和 `ids` 同一页上的一个形状：用它剪切 `ids`，它本身从页面上拿走，`ids`
   * 只露出它里面的部分；null 是去掉 `ids` 的剪切（没有剪切的跳过，裁剪过的图恢复整张）。一条命令、撤销一步。
   * 页面不先改（露出哪一块要引擎按页面内容算），剪完之后选中剪过的对象。引擎拒绝（形状围不出面、有对象剪完
   * 一点都露不出来……）由 `feedback.failed` 说明原因（可以直接显示）；没给 `feedback` 时由宿主弹框。做成了
   * `feedback.done` 得到做了几个对象。
   */
  setClip?(
    ids: readonly string[],
    shape: string | null,
    feedback?: EditFeedback<{ count: number }>,
  ): void;
  /**
   * 调整层级。页面不先改：引擎可能拒绝（对象分在几段内容流里时跨段挪不了），由宿主告诉用户原因；
   * 新的顺序随对象列表回来。
   */
  reorder(ids: readonly string[], op: ZOrderTarget): void;
  /**
   * 拖进、拖出编组（`edit.regroup`）。页面不先改，组和层次随对象列表回来；进到组里时把对象拿出了那一组，新的列表
   * 回来后进到它们现在在的那一层。引擎拒绝由 `feedback.failed` 说明原因。引擎没有这个方法时状态栏说一声，之后
   * {@link canRegroup} 是假。
   */
  regroup?(move: RegroupMove, feedback: EditFeedback): void;
  /** 引擎能不能拖进、拖出编组（老引擎不能，图层面板只给同一层里拖） */
  canRegroup?(): boolean;
  /**
   * 把同一页上的几个对象编成一组（`edit.group`）。里面有编组里的对象时那一组要整组带上。页面不先改，组的编号随
   * 对象列表回来。做成了 `feedback.done` 得到新组的编号；引擎拒绝由 `feedback.failed` 说明原因。
   */
  groupObjects?(ids: readonly string[], feedback: EditFeedback<{ group: string }>): void;
  /** 取消编组（`edit.ungroup`）：去掉 `ids` 各自最外层的组（整组去掉，不用把成员写全）。 */
  ungroupObjects?(ids: readonly string[], feedback: EditFeedback): void;
  /**
   * 改名、锁定、解锁、设不打印（`edit.setMeta`）。界面上先改，引擎不收时改回来。做不成由 `feedback.failed`
   * 说明原因；没给 `feedback` 时由宿主弹框。
   */
  setMeta?(target: MetaTarget, patch: MetaPatch, feedback?: EditFeedback): void;
  /**
   * 第 `page` 页（从 0 数）有几个设为不打印的对象。对象列表没取过的页向引擎问一次（不放进快照），给打印对话框
   * 数所选范围里的页用。
   */
  countNoPrint?(page: number): Promise<number>;
  /**
   * 复制到引擎的剪贴板（`clipboard.copy`，全程序一块，几份文档共用），不改文档。`ids` 是同一页上的对象。做成了
   * `feedback.done` 得到记号、外框和里面的字；引擎拒绝（识别出的文字层等）由 `feedback.failed` 说明原因。
   */
  copyObjects?(ids: readonly string[], feedback: EditFeedback<CopiedObjects>): void;
  /**
   * 剪切：复制到引擎的剪贴板，复制成了再删（撤销一步恢复删掉的）。`options` 同 {@link deleteObjects}。
   */
  cutObjects?(ids: readonly string[], options: DeleteOptions, feedback: CutFeedback): void;
  /**
   * 把引擎剪贴板里的对象粘到第 `page` 页（`edit.paste`），放在最上面。`center` 是粘出来的外框中心（页面坐标，
   * pt）；null 是原位（显示出来离页面左上角的距离和复制时一样）。做完选中粘出来的对象。
   */
  pasteObjects?(
    page: number,
    token: string,
    center: Point | null,
    feedback: EditFeedback<{ count: number }>,
  ): void;
  /**
   * 在同一页上复制一份、整体挪 `offset`（页面坐标，pt），放在最上面（`edit.duplicate`），做完选中新对象。
   * 不动剪贴板。
   */
  duplicateObjects?(
    ids: readonly string[],
    offset: Point,
    feedback: EditFeedback<{ count: number }>,
  ): void;
  /**
   * 把系统剪贴板里别处来的图片置入第 `page` 页（`comp.placeImage`）：图的中心尽量放在 `center`（页面坐标），不出
   * 页面。做完选中它。
   */
  pasteImage?(page: number, file: File, center: Point, feedback: EditFeedback): void;
  /** 第 `page` 页在引擎里的页编号（页面增删、挪动后不变），认“粘到的是不是复制的那一页”用；不知道时是 null。 */
  pageKey?(page: number): number | null;
  undo(): void;
  redo(): void;
  /** 撤销或重做到历史记录的第 `index` 条之后（0 是打开时的样子），历史记录面板点了一条时用。 */
  jumpHistory(index: number): void;
}
