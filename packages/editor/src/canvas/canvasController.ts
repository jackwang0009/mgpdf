import { TAB_ORDER_MAX } from '@magpdf/protocol';
import type { ShapeKind } from '@magpdf/protocol';
import { metrics, themes } from '@magpdf/ui';
import { otherRole } from '../document/colors';
import type { AppColor, PaintRole } from '../document/colors';
import {
  COMPONENT_DRAG_TYPE,
  checkComponent,
  componentDefaults,
  isPlaceable,
} from '../document/components';
import type { ClipboardContent } from '../document/clipboardData';
import type { ComponentValues } from '../document/components';
import type {
  DocumentEditor,
  PageTransform,
  TextInfo,
  TextLineInfo,
} from '../document/documentEditor';
import { fieldsInOrder, hasBackdrop, isField, renumbered } from '../document/fieldOrder';
import {
  frameCorners,
  isAxisAligned,
  isIdentity,
  isTranslation,
  isUprightScale,
  mirrorPose,
  movePose,
  pivotPosition,
  recordPose,
  rotatePose,
  startPose,
  undoPose,
} from '../document/freeTransform';
import type { TransformSession } from '../document/freeTransform';
import { gridLines, gridSteps } from '../document/grid';
import { expandToUnits, pageIndex, scopeMembers, unitGroup, unitIds } from '../document/groups';
import type { GroupScope } from '../document/groups';
import { guideKey, guidesOnPage } from '../document/guides';
import type { Guide, GuideAxis } from '../document/guides';
import { linearHitTester } from '../document/hitTest';
import { mockStyle } from '../document/mockStyle';
import { pageHighlight } from '../document/ocr';
import { PageLayout } from '../document/pageLayout';
import {
  IDENTITY_MATRIX,
  applyMatrix,
  documentTransformToPage,
  rectToRectMatrix,
  rotationMatrix,
  transformRect,
  translationMatrix,
} from '../document/pageSpace';
import type { Matrix } from '../document/pageSpace';
import {
  cornerRadius,
  dashPattern,
  defaultShapeGeometry,
  SHAPE_KINDS,
  shapePaint,
  shapeRequest,
} from '../document/shapes';
import { snapContext } from '../document/snapContext';
import type { SnapToggles } from '../document/snapContext';
import { snapMove, snapPoint } from '../document/snapping';
import type { SnapContext } from '../document/snapping';
import { boxSettings, roundBoxLength } from '../document/textBox';
import { newTextValues, sameTextStyle, textStyleOf } from '../document/textStyle';
import type { TextStyle } from '../document/textStyle';
import type { DocumentSnapshot, PageObject, PageSnapshot } from '../document/types';
import type { ZOrderOp } from '../document/zOrder';
import {
  distance,
  inflateRect,
  intersectRect,
  rectContainsPoint,
  rectFromPoints,
  translateRect,
  unionRects,
} from '../geometry';
import type { Point, Rect, Size } from '../geometry';
import { format, t } from '../i18n';
import {
  alignSelection,
  distributeSelection,
  flipSelection,
  turnSelection,
} from '../store/arrange';
import { clipWithShape, releaseClip } from '../store/clipEdit';
import { copyObjects, cutObjects, duplicateObjects, pasteClipboard } from '../store/clipboard';
import type { ClipboardWriter, PasteMode, PasteTarget } from '../store/clipboard';
import { requestDelete } from '../store/deleteRequest';
import { findObject, newTextStyle, shownTheme } from '../store/editorStore';
import type { DocumentState, EditorState, EditorStore, Placement } from '../store/editorStore';
import { explodableSelection, explodeForm } from '../store/formExplode';
import { dissolveComponents } from '../store/dissolve';
import { groupSelection, ungroupSelection } from '../store/grouping';
import { toggleNoPrint } from '../store/noPrint';
import { numberAt, numberHint, shownNumbers } from '../store/numberCheck';
import {
  addBlockedByPage,
  addBlockedReason,
  documentRestriction,
  guardNativeCopy,
  isFrozenByPage,
  isFrozenObject,
  mayAddOnPage,
  mayEditObject,
  permitted,
  tooNewReason,
} from '../store/pageAccess';
import { applyColor, pickedMessage, pickRefusedMessage } from '../store/paint';
import { distortReason, moveReason, rotateReason, uniformReason } from '../store/transformLimits';
import type {
  InteractionOverlay,
  ObjectRef,
  ToolContext,
  ToolEffect,
  ToolPointerEvent,
} from '../tools/machine';
import { mapRectBetween } from '../tools/handles';
import { hasLockedObject, isImmovable } from '../tools/machine';
import { hitObjectAtScreen, onSelectionHandle } from '../tools/selectTool';
import type { SelectState } from '../tools/selectTool';
import type { CommandId } from '../tools/shortcuts';
import { isActionTarget, isTextInputTarget } from '../tools/shortcuts';
import { ToolManager } from '../tools/toolManager';
import type { ToolId } from '../tools/tools';
import { PT_PER_UNIT, lengthNumber, lengthWithUnit } from '../units';
import {
  hitFrame,
  screenHandles,
  transformCursor,
  transformIdle,
  transformTransition,
} from '../tools/transformTool';
import type { TransformContext, TransformEvent, TransformState } from '../tools/transformTool';
import {
  clampView,
  cssPxPerPt,
  docRectToScreen,
  docToScreen,
  fitPageZoom,
  centerOnPage,
  nextZoomStep,
  panBy,
  screenToDoc,
  scrollToPageTop,
  viewEquals,
  visibleDocRect,
  zoomAt,
} from '../view/viewState';
import type { ViewState } from '../view/viewState';
import { DragLayers, layerTileSpecs } from './dragLayers';
import { FrameStats, formatMs } from './frameStats';
import { findGuide, guideCursor, onRuler, placeGuide, rulerAxis } from './guideDrag';
import type { GuideDrag } from './guideDrag';
import { GlTileRenderer, parseCssColor } from './glRenderer';
import { MockTileProvider } from './mockTileProvider';
import { MARK_SIZE, badgeRect, drawOverlay } from './overlay';
import type {
  CanvasMark,
  FieldBadge,
  FieldMark,
  GapMark,
  GridMarks,
  OverlayScene,
  ScreenLine,
  ShapePreview,
  TransformFrame,
} from './overlay';
import { computeRenderPlan } from './renderPlan';
import type { PagePlacement, RenderPlan, TileRequestSpec } from './renderPlan';
import { TextBoxField, TEXT_BOX_BORDER, TEXT_BOX_INSET, engineAscentEm } from './textBoxEdit';
import { TextCheckHint } from './textCheckHint';
import { caretOffset, lineIsEditable } from './textLine';
import { barcodeMarks, objectMark } from '../store/objectMarks';
import { scopeHoles } from './scopeDim';
import type { DimScene } from './scopeDim';
import { TileCache } from './tileCache';
import type { TileEntry } from './tileCache';
import type { TileLayer, TileProvider } from './tileProvider';
import { releasePixels } from './tileProvider';
import { TileScheduler } from './tileScheduler';
import { levelPxPerPt } from './tiles';

/**
 * 画布控制器：把 store、瓦片调度、WebGL 合成、叠加层和工具状态机接在一起。
 * 一个文档一个实例；在 React 之外运行，React 组件只负责挂载/卸载。
 */
export interface CanvasControllerOptions {
  readonly store: EditorStore;
  readonly documentId: string;
  /** 已定位（position: relative/absolute）的容器，控制器往里面放两个 canvas */
  readonly container: HTMLElement;
  readonly provider?: TileProvider;
  /**
   * 这份文档的修改入口。有的话，工具产生的修改（移动、缩放、删除、撤销、重做）交给它；
   * 没有的话（模拟文档）直接改 store 里的快照。
   */
  readonly editor?: DocumentEditor;
  /** 瓦片缓存上限（字节），默认 96 MB */
  readonly cacheBytes?: number;
}

/** 单行：改普通文字对象，盖一个输入框（`<input>`）。 */
interface LineTextEdit {
  readonly kind: 'line';
  readonly target: ObjectRef;
  readonly version: number;
  /** 编辑框盖住的地方（文档坐标）：整行改字时是整行的包围盒，只改一个对象时是这个对象的 */
  rect: Rect;
  field?: { readonly input: HTMLInputElement; readonly fontSize: number };
  /** 停手时问引擎改上去会怎样的提示（模拟文档、老引擎没有） */
  check?: TextCheckHint;
}

/**
 * 多行：新建文字（文字工具点在空白处、拖出框），或改“文本”组件的文字，盖一个文本框（`<textarea>`）。
 * 框里第一行的位置由 `anchor` 定：点着新建时是点下去的地方（第一行的竖直中线、左边缘），改组件时是原来
 * 那行字的基线（框盖在原来的字上），有框的文本是框的左上角。`anchor` 是页内坐标（pt），跟着页面走，缩放、
 * 滚动时框跟着动。
 */
interface BoxTextEdit {
  readonly kind: 'new' | 'component';
  readonly version: number;
  /** 改组件时是那个组件；新建文字时没有 */
  readonly target: ObjectRef | null;
  readonly page: number;
  readonly anchor: Point;
  readonly anchorAt: 'middle' | 'baseline' | 'box';
  /** 有框的文本的框（pt，页面上的大小），编辑框和它一样宽、自动换行；`height` 0 是不限高 */
  readonly box: Size | null;
  /**
   * 框里的字用什么样式（字体、粗体斜体、字号、颜色、对齐、行距）。新建文字时跟着选项栏、字符面板、段落面板
   * 里新建文字的样式变；改组件时是组件现在的参数。
   */
  style: TextStyle;
  /** 打开时的内容：没改就不发命令 */
  readonly original: string;
  /** 改组件时它现在的参数，检查新内容时用 */
  readonly values: ComponentValues | null;
  readonly field: TextBoxField;
}

type InlineTextEdit = LineTextEdit | BoxTextEdit;

const DEFAULT_CACHE_BYTES = 96 * 1024 * 1024;
const WHEEL_ZOOM_SENSITIVITY = 1 / 400;
const STATS_PUSH_INTERVAL = 500;
const FRAME_GAP_RESET = 100;
const SCROLLBAR_THICKNESS = 6;
/** 离参考线多远（屏幕 px）能抓住它 */
const GUIDE_GRAB_PX = 4;
/** 参考线的光标（标题里不写“宽高只能一起改”这类话） */
const GUIDE_CURSORS: ReadonlySet<string> = new Set([guideCursor('x'), guideCursor('y')]);

// ---- 拖动预览（方案 3.2）----
/** 对象层四周多渲染的一圈（设备像素）：描边和抗锯齿会略微超出包围盒 */
const LAYER_MARGIN_PX = 4;
/** 对象层最多用几块瓦片。对象比视口大很多时只取视口周围的部分；还是超过就不做分层预览 */
const MAX_OBJECT_TILES = 128;
/**
 * 一次最多拖几个对象还做分层预览：对象的编号要随每一批瓦片请求发给引擎。转、斜、翻的预览里挨个画虚线框也以它
 * 为限，再多只画整个选区的框（几千个框每一步重画一遍会卡）。
 */
const MAX_LAYER_OBJECTS = 500;
/** 松手之后预览最多留多久（ms）。正常情况下这一页的新瓦片几十毫秒就到齐 */
const HOLD_LIMIT_MS = 1500;
/** 松手之后对象应该在的位置和快照里的差多少算对不上（pt） */
const HOLD_TOLERANCE_PT = 0.5;
/** 选中超过这么多个时不画对象记号 */
const MAX_CANVAS_MARKS = 200;
/** 记号中心离选框角多远（横、竖各这么多 px）：在右上角控制点外面 */
const MARK_OFFSET = 12;

/** 这一帧分层预览要画什么（文档坐标）。 */
interface PreviewSource {
  readonly ids: readonly string[];
  /** 旋转、斜切、自由变换的累计矩阵；拖着移动、缩放时是 null */
  readonly matrix: Matrix | null;
  /** 移动、缩放后各个对象的外框（`matrix` 是 null 时用） */
  readonly rects: ReadonlyMap<string, Rect> | null;
}

/** 一次拖动预览的情况，测量和端到端测试用。 */
export interface DragPreviewInfo {
  /** 两层的瓦片到齐了，画布正在用分层的画法 */
  readonly ready: boolean;
  /** 从开始拖到两层到齐用了多久（ms）；还没到齐是 null */
  readonly readyMs: number | null;
  readonly baseTiles: number;
  readonly objectTiles: number;
  /** 已经松手，预览还留着等新瓦片 */
  readonly held: boolean;
}

/** 文档 id → 控制器，供快捷键分发和基准脚本查找 */
export const canvasRegistry = new Map<string, CanvasController>();

export class CanvasController {
  readonly documentId: string;
  readonly stats = new FrameStats();
  readonly cache: TileCache;
  readonly scheduler: TileScheduler;
  readonly tools = new ToolManager();

  private readonly store: EditorStore;
  private readonly container: HTMLElement;
  private readonly glCanvas: HTMLCanvasElement;
  private readonly overlayCanvas: HTMLCanvasElement;
  private readonly overlayCtx: CanvasRenderingContext2D | null;
  /** “WebGL2 不可用”的提示层；WebGL2 可用时没有这一层 */
  private readonly message: HTMLDivElement | null;
  private readonly renderer: GlTileRenderer | null;
  private readonly provider: TileProvider;
  private readonly ownsProvider: boolean;
  private readonly editor: DocumentEditor | null;
  private readonly resizeObserver: ResizeObserver | null;
  private readonly unsubscribe: () => void;

  private layout: PageLayout;
  private snapshot: DocumentSnapshot | undefined;
  private containerSize: Size = { width: 0, height: 0 };
  private dpr = 1;
  private frameHandle: number | null = null;
  private overlay: InteractionOverlay | null = null;
  private hoverScreen: Point | null = null;
  private lastFrameAt = 0;
  private lastStatsPush = 0;
  private lastPointerPush = 0;
  /** 指针位置写得太密、这一帧没写时，过一会儿补一次 */
  private pointerTimer: ReturnType<typeof setTimeout> | null = null;
  private cursor = '';
  /** 上一次从 store 同步过来的选区，用来判断是否要丢掉工具内部的选区覆盖值 */
  private knownSelection: readonly string[] | null = null;
  /** 画布上一帧看到的当前页；和这一帧不一样就是翻页了 */
  private seenPage: number | null = null;
  /** 页数比上一帧多了（撤销删页、插页）：下一帧查一下页面面板里选着的那一页看不看得见 */
  private pagesAdded = false;
  /** `toolPages` 的缓存 */
  private toolPagesCache: {
    readonly snapshot: DocumentSnapshot;
    readonly hidden: readonly string[] | undefined;
    readonly locked: readonly string[] | undefined;
    readonly pages: readonly PageSnapshot[];
    readonly uiLocked: ReadonlySet<string>;
  } | null = null;
  /** `toolScope` 的缓存 */
  private toolScopeCache: {
    readonly snapshot: DocumentSnapshot;
    readonly scope: GroupScope;
    readonly layout: PageLayout;
    readonly value: ToolContext['scope'];
  } | null = null;
  private pendingVisibleTiles = 0;
  /** 已经打过“首屏画齐”的性能标记的文档 */
  private readonly firstScreens = new Set<string>();
  /** 拖动预览的两层瓦片。没有在拖，或者这一次拖动用不了分层预览时是 null */
  private dragLayers: DragLayers | null = null;
  /** 对象层渲染时被拖对象的外框（文档坐标），和现在该把它画到哪里 */
  private dragFrom: Rect | null = null;
  private dragTo: Rect | null = null;
  /** 已经松手：预览留着，等这一页的新瓦片到齐再撤 */
  private dragHeld: {
    /** 松手那一刻这一页的修订号 */
    readonly revision: number | undefined;
    readonly deadline: number;
    /** 修改生效的话，各个对象应该在的位置（文档坐标） */
    readonly expected: ReadonlyMap<string, Rect>;
    /**
     * 重画以后还按 `expected` 核对吗。转过、斜过的对象引擎给的包围盒和界面估的不一样，只在页面重画之前核对
     * （改回原样就是没改成）。
     */
    readonly exact: boolean;
    /** 在复制：底图里原来的对象留着，不画“去掉它”的那一层 */
    readonly copy: boolean;
  } | null = null;
  /** 分层预览现在做的变换（文档坐标）：旋转、斜切、翻转、自由变换。只是挪动、拉伸时为 null */
  private dragMatrix: Matrix | null = null;
  /** 自由变换状态下指针的状态机（变换会话本身在 store 里） */
  private transformState: TransformState = transformIdle;
  /** 自由变换拖动中对上了什么、光标旁标的数 */
  private transformHint: Pick<InteractionOverlay, 'snap' | 'measure'> | null = null;
  /** 正在拖参考线（从标尺拖新的，或者挪已有的） */
  private guideDrag: GuideDrag | null = null;
  /** 画布上正按着鼠标键（这时停在标尺、参考线上不换光标） */
  private pointerDown = false;
  /** Ctrl 按着：变换框的边中点上显示斜切光标 */
  private ctrlHeld = false;
  /** 这一次拖动试过分层预览而用不了（对象跨页、瓦片渲染失败），拖动结束前不再试 */
  private dragGaveUp: readonly string[] | null = null;
  /** 最近结束的一次拖动预览 */
  private lastDrag: DragPreviewInfo | null = null;
  /** 刚按着 Alt 拖出了一份：接下来松开 Alt 的那一下也归画布（拦下，别让它去开窗口菜单） */
  private altDragged = false;
  private textEdit: InlineTextEdit | null = null;
  /** “填写”页开着时用选择工具按下的位置：原地抬起就把光标放进点到的字段 */
  private fieldPress: Point | null = null;
  /** 这一下只用来交掉编辑框里写的字：抬起时不新建、不改字（拖出框照样建） */
  private commitOnly = false;
  /** 交掉了编辑框里的字的那个按下事件；画布收到同一个事件时才算“只交字” */
  private committingDown: Event | null = null;
  /** “显示填写顺序”开着时最后写在状态栏上的提示；关掉时一起撤 */
  private orderHint: string | null = null;
  /** 从组件面板拖着的东西现在停在哪种不让放的页上（说过的原因）：同一个原因不重复说 */
  private dragRefused: string | null = null;
  /** 第一次有尺寸时已经“适合页面”过了 */
  private fitted = false;
  private disposed = false;
  /** 吸管点到第几下：引擎回来得晚的让后点的盖过 */
  private pickSequence = 0;

  constructor(options: CanvasControllerOptions) {
    this.store = options.store;
    this.documentId = options.documentId;
    this.container = options.container;
    this.editor = options.editor ?? null;
    this.snapshot = this.store.getState().documents[this.documentId]?.snapshot;
    this.layout = buildLayout(this.snapshot);

    this.glCanvas = document.createElement('canvas');
    this.glCanvas.className = 'mg-canvas-gl';
    this.overlayCanvas = document.createElement('canvas');
    this.overlayCanvas.className = 'mg-canvas-overlay';
    this.overlayCanvas.setAttribute('role', 'img');
    this.overlayCanvas.setAttribute('aria-label', t.canvas.label);
    this.container.append(this.glCanvas, this.overlayCanvas);

    this.renderer = GlTileRenderer.create(this.glCanvas);
    // 提示层盖在整个画布上面，所以只在 WebGL2 真的不可用时才放进去：
    // 平时留着它（哪怕标了 hidden）会挡住叠加层，鼠标事件到不了画布。
    if (this.renderer) {
      this.message = null;
    } else {
      this.message = document.createElement('div');
      this.message.className = 'mg-canvas-message';
      this.message.textContent = t.canvas.webglUnavailable;
      this.container.append(this.message);
    }
    this.overlayCtx = this.overlayCanvas.getContext('2d');

    this.cache = new TileCache(options.cacheBytes ?? DEFAULT_CACHE_BYTES, (entry) =>
      this.onEvict(entry),
    );
    if (options.provider) {
      this.provider = options.provider;
      this.ownsProvider = false;
    } else {
      this.provider = new MockTileProvider({
        getDocument: () => this.store.getState().documents[this.documentId]?.snapshot,
      });
      this.ownsProvider = true;
    }
    this.scheduler = new TileScheduler(
      this.provider,
      this.cache,
      (entry) => this.onTileReady(entry),
      {
        layerFor: (page) => this.hiddenLayer(page),
      },
    );

    this.unsubscribe = this.store.subscribe((state, previous) =>
      this.onStoreChange(state, previous),
    );

    if (typeof ResizeObserver !== 'undefined') {
      this.resizeObserver = new ResizeObserver(() => this.measure());
      this.resizeObserver.observe(this.container);
    } else {
      this.resizeObserver = null;
    }
    this.measure();
    this.attachEvents();
    canvasRegistry.set(this.documentId, this);
    this.invalidate();
  }

  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    if (this.transformSession) this.store.getState().setTransform(null);
    canvasRegistry.delete(this.documentId);
    if (this.frameHandle !== null) cancelAnimationFrame(this.frameHandle);
    if (this.pointerTimer !== null) clearTimeout(this.pointerTimer);
    this.detachEvents();
    this.closeTextEdit();
    this.resizeObserver?.disconnect();
    this.unsubscribe();
    this.dragLayers?.dispose();
    this.dragLayers = null;
    this.scheduler.dispose();
    this.cache.clear();
    if (this.ownsProvider) this.provider.dispose?.();
    this.renderer?.dispose();
    this.glCanvas.remove();
    this.overlayCanvas.remove();
    this.message?.remove();
  }

  // ---------- 对外 API（菜单、选项栏、基准脚本） ----------

  get view(): ViewState {
    return this.document?.view ?? { zoom: 1, x: 0, y: 0 };
  }

  /** 画布（不含标尺）的 CSS 像素尺寸 */
  get viewport(): Size {
    const offset = this.rulerOffset;
    return {
      width: Math.max(0, this.containerSize.width - offset),
      height: Math.max(0, this.containerSize.height - offset),
    };
  }

  /**
   * 画面是不是最新的：没有等着画的帧，上一帧里视口内的瓦片也都是最新内容（没有缺的，也没有还在显示
   * 旧图、等着换的）。视口外的预取不算。端到端测试靠它量“修改之后画面什么时候重画完”。
   */
  get upToDate(): boolean {
    return this.frameHandle === null && this.pendingVisibleTiles === 0;
  }

  /** 现在看得见的页（页序号，从小到大）：后台按页查的先查它们。画布没有尺寸时是空的。 */
  get visiblePageIndexes(): readonly number[] {
    const view = this.document?.view;
    if (!view || !this.shown) return [];
    const height = this.viewport.height / cssPxPerPt(view.zoom);
    const [first, last] = this.layout.visiblePages(view.y, view.y + height);
    return Array.from({ length: last - first }, (_, index) => first + index);
  }

  /** 正在进行的拖动预览（方案 3.2）；没有时是 null。 */
  get dragPreview(): DragPreviewInfo | null {
    return this.dragLayers ? this.describeDrag(this.dragLayers) : null;
  }

  /** 最近结束的一次拖动预览；还没有过是 null。 */
  get lastDragPreview(): DragPreviewInfo | null {
    return this.lastDrag;
  }

  get hasWebGL(): boolean {
    return this.renderer !== null;
  }

  get pageLayout(): PageLayout {
    return this.layout;
  }

  get tileProvider(): TileProvider {
    return this.provider;
  }

  setView(view: ViewState): void {
    const next = clampView(view, this.viewport, this.layout);
    if (viewEquals(next, this.view)) return;
    this.store.getState().setView(this.documentId, next);
  }

  panBy(dxPx: number, dyPx: number): void {
    this.setView(panBy(this.view, dxPx, dyPx));
  }

  zoomAtPoint(screen: Point, zoom: number): void {
    this.setView(zoomAt(this.view, screen, zoom));
  }

  zoomStep(direction: 1 | -1): void {
    this.zoomTo(nextZoomStep(this.view.zoom, direction));
  }

  /** 缩放到 `zoom`（1 = 100%），画面中心不动；超出范围收到边上（选项栏的缩放框）。 */
  zoomTo(zoom: number): void {
    const vp = this.viewport;
    this.zoomAtPoint({ x: vp.width / 2, y: vp.height / 2 }, zoom);
  }

  fitPage(): void {
    const page = this.currentPage;
    if (page === null) return;
    const zoom = fitPageZoom(this.layout.pageSize(page), this.viewport);
    this.setView(centerOnPage(this.layout, page, zoom, this.viewport));
  }

  /**
   * 调整选中对象的层级。选区碰到只能叠加内容的页时什么也不做（新加的组件也一样：挪到原有对象下面
   * 要重写原有的内容流）。
   */
  reorderSelection(op: ZOrderOp): void {
    const doc = this.store.getState().documents[this.documentId];
    if (!doc || doc.selection.length === 0 || this.transforming) return;
    const selected = new Set(doc.selection);
    const frozen = doc.snapshot.pages.some(
      (page) => page.overlayOnly && page.objects.some((object) => selected.has(object.id)),
    );
    if (frozen) return;
    const restricted = documentRestriction(doc, 'modify');
    if (restricted !== null) {
      this.store.getState().setStatusMessage(restricted, 'warning');
      return;
    }
    if (this.editor) this.editor.reorder(doc.selection, op);
    else this.store.getState().reorderObjects(this.documentId, doc.selection, op);
    this.invalidate();
  }

  /**
   * 拆开选中的内容组（“对象”菜单）。选中的不是正好一个能拆开的内容组（菜单上本来是灰的）时什么也不做。
   * 写着的字先交掉。
   */
  explodeSelection(): void {
    const id = explodableSelection(this.document, this.editor);
    if (id === null || this.transforming) return;
    this.commitTextEdit();
    explodeForm(this.store, this.documentId, id, this.editor);
  }

  /** 解散选中的组件（编辑菜单、画布右键菜单）。写着的字先交掉；做不了时菜单上本来是灰的。 */
  dissolveSelection(): void {
    if (this.transforming) return;
    this.commitTextEdit();
    const selection = this.document?.selection ?? [];
    dissolveComponents(this.store, this.documentId, selection, this.editor);
  }

  /**
   * 用选中的最上面那个形状剪切其余的（“对象”菜单、画布右键菜单、Ctrl+7）。写着的字先交掉；做不了时状态栏说原因。
   */
  clipSelection(): void {
    if (this.transforming) return;
    this.commitTextEdit();
    clipWithShape(this.store, this.documentId, this.document?.selection ?? [], this.editor);
  }

  /** 去掉选中对象的剪切（“对象”菜单、画布右键菜单、Ctrl+Alt+7）。 */
  releaseSelectionClip(): void {
    if (this.transforming) return;
    this.commitTextEdit();
    releaseClip(this.store, this.documentId, this.document?.selection ?? [], this.editor);
  }

  /** 复制选中的对象（菜单、Ctrl+C）；写进系统剪贴板的办法由外壳给。 */
  copySelection(write: ClipboardWriter): void {
    if (this.transforming) return;
    this.commitTextEdit();
    copyObjects(this.store, this.documentId, this.selected(), this.editor, write);
  }

  /** 剪切选中的对象（菜单、Ctrl+X）。 */
  cutSelection(write: ClipboardWriter): void {
    if (this.transforming) return;
    this.commitTextEdit();
    cutObjects(this.store, this.documentId, this.selected(), this.editor, write);
  }

  /** 在同一页上复制一份选中的对象（“复制对象”，Ctrl+J）。 */
  duplicateSelection(): void {
    if (this.transforming) return;
    this.commitTextEdit();
    duplicateObjects(this.store, this.documentId, this.selected(), this.editor);
  }

  /**
   * 粘贴系统剪贴板里的东西。`at` 是右键菜单点的地方；不给就按 `mode` 粘到当前页，对得上的位置不合适时放到视口中间。
   */
  paste(content: ClipboardContent, mode: PasteMode, at?: PasteTarget): void {
    if (this.transforming) return;
    this.commitTextEdit();
    const target = at ?? this.viewCenter();
    if (!target) return;
    // 右键菜单带着点的地方来：“粘贴”放在那一点，“原位粘贴”只用它定是哪一页
    const placed = at && mode === 'auto' ? 'at' : mode;
    pasteClipboard(this.store, this.documentId, this.editor, content, target, placed);
  }

  /** 现在的选区（交掉写的字之后再读：对象可能变了）。 */
  private selected(): readonly string[] {
    return this.document?.selection ?? [];
  }

  /** 视口中间落在当前页上的哪一点（页面坐标，夹在页面里）。 */
  private viewCenter(): PasteTarget | null {
    const page = this.currentPage;
    if (page === null || page >= this.layout.pageCount) return null;
    const visible = visibleDocRect(this.view, this.viewport);
    const rect = this.layout.pageRect(page);
    const clamp = (value: number, max: number) => Math.min(Math.max(value, 0), max);
    return {
      page,
      point: {
        x: clamp(visible.x + visible.width / 2 - rect.x, rect.width),
        y: clamp(visible.y + visible.height / 2 - rect.y, rect.height),
      },
    };
  }

  actualSize(): void {
    const page = this.currentPage;
    if (page === null) return;
    this.setView(centerOnPage(this.layout, page, 1, this.viewport));
  }

  scrollToPage(index: number): void {
    if (index < 0 || index >= this.layout.pageCount) return;
    this.setView(scrollToPageTop(this.layout, index, this.view, this.viewport));
  }

  /** 让某一页上的一块（页面坐标，pt）露在视口里：已经整块看得见就不动，否则按现在的缩放把它挪到视口中央。 */
  revealPageRect(index: number, rect: Rect): void {
    if (index < 0 || index >= this.layout.pageCount) return;
    const pageRect = this.layout.pageRect(index);
    const target = translateRect(rect, pageRect.x, pageRect.y);
    const viewport = this.viewport;
    const visible = visibleDocRect(this.view, viewport);
    if (
      target.x >= visible.x &&
      target.y >= visible.y &&
      target.x + target.width <= visible.x + visible.width &&
      target.y + target.height <= visible.y + visible.height
    ) {
      return;
    }
    const s = cssPxPerPt(this.view.zoom);
    this.setView({
      zoom: this.view.zoom,
      x: target.x + target.width / 2 - viewport.width / (2 * s),
      y: target.y + target.height / 2 - viewport.height / (2 * s),
    });
  }

  // ---------- 自由变换（《交互设计》2.2） ----------

  /** 进入变换状态：按现在的选区开一次会话。锁定的、动不了的进不去，状态栏说原因。 */
  startTransform(): void {
    if (!this.document || this.transformSession) return;
    this.commitTextEdit();
    const state = this.store.getState();
    const doc = this.document;
    if (!doc) return;
    const ids = doc.selection;
    const reason = ids.length === 0 ? t.transform.nothingSelected : moveReason(doc, ids);
    const start = unionRects(ids.flatMap((id) => this.objectById(id)?.docRect ?? []));
    if (reason || !start) {
      if (reason) state.setStatusMessage(reason, 'warning');
      return;
    }
    // 别的工具手上的手势作废，填写顺序、放组件结束
    state.setTool('select');
    state.setPlacing(null);
    if (doc.tabOrder) this.endTabOrder();
    this.applyEffects(this.tools.dispatch({ type: 'cancel' }, this.toolContext()));
    this.endDragLayers();
    const engine = this.editor !== null;
    const image = ids.length === 1 && Boolean(this.objectById(ids[0]!)?.object.image);
    const origins = new Map<string, Rect>();
    const pages = new Set<number>();
    for (const id of ids) {
      const ref = this.objectById(id);
      if (!ref) continue;
      origins.set(id, ref.docRect);
      pages.add(ref.page);
    }
    const page = pages.size === 1 ? this.layout.pageRect([...pages][0]!) : null;
    this.transformState = transformIdle;
    this.store.getState().setTransform({
      documentId: this.documentId,
      ids,
      start,
      pose: startPose(start),
      past: [],
      // 和平时拖控制点一样：单张图片默认等比
      lockRatio: image || state.lockRatio,
      uniform: uniformReason(doc, ids),
      distort: distortReason(doc, ids, engine),
      rotate: rotateReason(doc, ids, engine),
      origins,
      pageOrigin: page ? { x: page.x, y: page.y } : null,
    });
    state.setStatusMessage(t.transform.entered);
    this.updateCursor();
    this.invalidate();
  }

  /** 按“确定”：发一条修改命令（模拟文档直接改），退出变换状态。预览留着等重画好。 */
  commitTransform(): void {
    const session = this.transformSession;
    if (!session) return;
    this.endTransform();
    const { matrix } = session.pose;
    const state = this.store.getState();
    if (isIdentity(matrix)) {
      state.setStatusMessage(t.transform.unchanged);
      this.endDragLayers();
      return;
    }
    state.setStatusMessage(t.transform.committed);
    if (this.editor) this.transformHeld(this.editor, session.ids, matrix);
    else this.transformMock(session.ids, matrix);
  }

  /** 取消：原样，什么也不发。 */
  cancelTransform(): void {
    if (!this.transformSession) return;
    this.endTransform();
    this.endDragLayers();
    this.store.getState().setStatusMessage(t.transform.cancelled);
  }

  private get transformSession(): TransformSession | null {
    const session = this.store.getState().transform;
    return session?.documentId === this.documentId ? session : null;
  }

  private get transforming(): boolean {
    return this.transformSession !== null;
  }

  private endTransform(): void {
    this.transformState = transformIdle;
    this.transformHint = null;
    this.store.getState().setTransform(null);
    this.updateCursor();
    this.invalidate();
  }

  /** 模拟文档只做得了移动和缩放。 */
  private transformMock(ids: readonly string[], matrix: Matrix): void {
    const state = this.store.getState();
    if (isTranslation(matrix)) {
      state.moveObjects(this.documentId, ids, matrix[4], matrix[5]);
      return;
    }
    const rects = new Map<string, Rect>();
    for (const id of ids) {
      const ref = this.objectById(id);
      if (!ref) continue;
      const local = documentTransformToPage(matrix, this.layout.pageRect(ref.page));
      rects.set(id, transformRect(local, ref.object.bbox));
    }
    state.resizeObjects(this.documentId, rects);
  }

  /**
   * 变换中 store 变了：换了工具、换了文档、要放组件、选区被别处改了就按“确定”算（和 Photoshop 一样）；对象没了、被
   * 别的操作改过时这次变换作废。
   */
  private watchTransform(state: EditorState, previous: ReturnType<EditorStore['getState']>): void {
    const session = this.transformSession;
    const doc = state.documents[this.documentId];
    if (!session || !doc) return;
    if (doc.snapshot !== previous.documents[this.documentId]?.snapshot) {
      const changed = session.ids.some((id) => {
        const now = this.objectById(id);
        const before = session.origins.get(id);
        return !now || !before || !rectsClose(now.docRect, before, HOLD_TOLERANCE_PT);
      });
      if (changed) {
        this.endTransform();
        this.endDragLayers();
        this.store.getState().setStatusMessage(t.transform.discarded, 'warning');
        return;
      }
    }
    if (
      state.activeDocumentId !== this.documentId ||
      state.activeTool !== 'select' ||
      state.placing !== null ||
      (doc.selection !== session.ids && !sameIds(doc.selection, session.ids))
    ) {
      this.commitTransform();
    }
  }

  private transformContext(session: TransformSession): TransformContext {
    const view = this.view;
    const { viewAids, toolOptions } = this.store.getState();
    // 对象都在一页上时才吸（`pageOrigin` 只在这时有）
    const page = session.pageOrigin ? this.objectById(session.ids[0]!)?.page : undefined;
    return {
      session,
      docToScreen: (p) => docToScreen(view, p),
      dragThreshold: toolOptions.dragThreshold,
      ...(viewAids.snap && page !== undefined ? { snap: this.snapFor(viewAids.snapTo), page } : {}),
    };
  }

  private dispatchTransform(event: TransformEvent): void {
    const session = this.transformSession;
    if (!session) {
      this.transformState = transformIdle;
      return;
    }
    const result = transformTransition(this.transformState, event, this.transformContext(session));
    this.transformState = result.state;
    for (const effect of result.effects) {
      const current = this.transformSession;
      if (!current) break;
      const state = this.store.getState();
      switch (effect.type) {
        case 'pose':
          this.transformHint = {
            ...(effect.snap ? { snap: effect.snap } : {}),
            ...(effect.measure ? { measure: effect.measure } : {}),
          };
          state.setTransform({ ...current, pose: effect.pose });
          break;
        case 'record':
          state.setTransform(recordPose(current, effect.pose, effect.before));
          break;
        case 'status':
          state.setStatusMessage(effect.message, 'warning');
          break;
      }
    }
    if (this.transformState.kind === 'idle') this.transformHint = null;
    this.updateCursor();
    this.invalidate();
  }

  /**
   * 变换状态下的命令：方向键挪框，Esc 取消，撤销退一步，翻转、旋转作用在框上。改对象的别的命令不做；缩放视图这些
   * 照常（返回 false 交给平常的处理）。
   */
  private runTransformCommand(session: TransformSession, command: CommandId): boolean {
    const state = this.store.getState();
    const step = state.toolOptions.nudgeStep;
    const nudge = (dx: number, dy: number) => {
      state.setTransform(recordPose(session, movePose(session.pose, dx * step, dy * step)));
      return true;
    };
    const turn = (degrees: number) => {
      if (session.rotate !== null) state.setStatusMessage(session.rotate, 'warning');
      else state.setTransform(recordPose(session, rotatePose(session.pose, degrees)));
      return true;
    };
    const flip = (axis: 'horizontal' | 'vertical') => {
      if (session.distort !== null) state.setStatusMessage(session.distort, 'warning');
      else state.setTransform(recordPose(session, mirrorPose(session.pose, axis)));
      return true;
    };
    switch (command) {
      case 'edit.nudgeLeft':
        return nudge(-1, 0);
      case 'edit.nudgeRight':
        return nudge(1, 0);
      case 'edit.nudgeUp':
        return nudge(0, -1);
      case 'edit.nudgeDown':
        return nudge(0, 1);
      case 'edit.nudgeLeftLarge':
        return nudge(-10, 0);
      case 'edit.nudgeRightLarge':
        return nudge(10, 0);
      case 'edit.nudgeUpLarge':
        return nudge(0, -10);
      case 'edit.nudgeDownLarge':
        return nudge(0, 10);
      case 'edit.deselect':
        this.cancelTransform();
        return true;
      case 'edit.undo':
        state.setTransform(undoPose(session));
        return true;
      case 'object.flipHorizontal':
        return flip('horizontal');
      case 'object.flipVertical':
        return flip('vertical');
      case 'object.rotateRight':
        return turn(90);
      case 'object.rotateLeft':
        return turn(-90);
      case 'object.rotateHalf':
        return turn(180);
      default:
        return (
          command.startsWith('edit.') ||
          command.startsWith('object.') ||
          command === 'view.tabOrder'
        );
    }
  }

  /** 翻转、旋转、对齐这些（菜单、选项栏、右键菜单）。 */
  private arrange(command: CommandId): boolean {
    const { store, documentId, editor } = this;
    switch (command) {
      case 'object.flipHorizontal':
        flipSelection(store, documentId, 'horizontal', editor);
        return true;
      case 'object.flipVertical':
        flipSelection(store, documentId, 'vertical', editor);
        return true;
      case 'object.rotateRight':
        turnSelection(store, documentId, 90, editor);
        return true;
      case 'object.rotateLeft':
        turnSelection(store, documentId, -90, editor);
        return true;
      case 'object.rotateHalf':
        turnSelection(store, documentId, 180, editor);
        return true;
      case 'object.alignLeft':
        alignSelection(store, documentId, 'left', editor);
        return true;
      case 'object.alignCenter':
        alignSelection(store, documentId, 'center', editor);
        return true;
      case 'object.alignRight':
        alignSelection(store, documentId, 'right', editor);
        return true;
      case 'object.alignTop':
        alignSelection(store, documentId, 'top', editor);
        return true;
      case 'object.alignMiddle':
        alignSelection(store, documentId, 'middle', editor);
        return true;
      case 'object.alignBottom':
        alignSelection(store, documentId, 'bottom', editor);
        return true;
      case 'object.distributeHorizontal':
        distributeSelection(store, documentId, 'horizontal', editor);
        return true;
      case 'object.distributeVertical':
        distributeSelection(store, documentId, 'vertical', editor);
        return true;
      default:
        return false;
    }
  }

  /** 执行快捷键命令；返回是否处理 */
  runCommand(command: CommandId): boolean {
    const session = this.transformSession;
    if (session && this.runTransformCommand(session, command)) {
      this.invalidate();
      return true;
    }
    switch (command) {
      case 'object.freeTransform':
        this.startTransform();
        return true;
      case 'object.flipHorizontal':
      case 'object.flipVertical':
      case 'object.rotateRight':
      case 'object.rotateLeft':
      case 'object.rotateHalf':
      case 'object.alignLeft':
      case 'object.alignCenter':
      case 'object.alignRight':
      case 'object.alignTop':
      case 'object.alignMiddle':
      case 'object.alignBottom':
      case 'object.distributeHorizontal':
      case 'object.distributeVertical':
        this.commitTextEdit();
        return this.arrange(command);
      case 'object.alignToSelection':
        this.store.getState().setAlignTo('selection');
        return true;
      case 'object.alignToPage':
        this.store.getState().setAlignTo('page');
        return true;
      case 'view.zoomIn':
        this.zoomStep(1);
        return true;
      case 'view.zoomOut':
        this.zoomStep(-1);
        return true;
      case 'view.fitPage':
        this.fitPage();
        return true;
      case 'view.actualSize':
        this.actualSize();
        return true;
      case 'edit.undo':
      case 'edit.redo':
        // 撤销记录在引擎里（方案 4.2）。模拟文档没有撤销，按键照旧算处理过了，免得落到浏览器的默认行为上。
        if (this.editor) {
          if (command === 'edit.undo') this.editor.undo();
          else this.editor.redo();
        }
        return true;
      case 'object.bringForward':
        this.reorderSelection('forward');
        return true;
      case 'object.sendBackward':
        this.reorderSelection('backward');
        return true;
      case 'object.bringToFront':
        this.reorderSelection('front');
        return true;
      case 'object.sendToBack':
        this.reorderSelection('back');
        return true;
      case 'object.explodeForm':
        this.explodeSelection();
        return true;
      case 'object.dissolve':
        this.dissolveSelection();
        return true;
      case 'object.clipWithShape':
        this.clipSelection();
        return true;
      case 'object.releaseClip':
        this.releaseSelectionClip();
        return true;
      case 'object.duplicate':
        this.duplicateSelection();
        return true;
      case 'view.tabOrder':
        this.toggleTabOrder();
        return true;
      case 'object.group':
      case 'object.ungroup':
        this.groupOrUngroup(command);
        return true;
      case 'object.togglePrint':
        this.toggleSelectionNoPrint();
        return true;
      default: {
        // Esc 先结束填写顺序
        if (command === 'edit.deselect' && this.document?.tabOrder) {
          this.endTabOrder();
          return true;
        }
        if (command.startsWith('edit.')) {
          if (command === 'edit.delete' || command.startsWith('edit.nudge')) {
            this.sayLocked(command);
          }
          // 取消选择连进到的编组一起出来
          if (command === 'edit.deselect' && this.idle) {
            this.store.getState().setGroupScope(this.documentId, null);
          }
          this.applyEffects(this.tools.command(command, this.toolContext()));
          this.invalidate();
          return true;
        }
        return false;
      }
    }
  }

  /**
   * Esc：变换中是取消变换；否则先结束填写顺序；进到编组里面时退一层，选中刚出来的那一组；否则取消选择。
   */
  escape(): void {
    if (this.guideDrag) {
      this.cancelGuideDrag();
      return;
    }
    if (this.transformSession) {
      this.cancelTransform();
      return;
    }
    const doc = this.document;
    const scope = doc?.groupScope;
    if (!doc || doc.tabOrder || !scope || !this.selecting) {
      this.runCommand('edit.deselect');
      return;
    }
    const inner = scope.ids[scope.ids.length - 1]!;
    const page = doc.snapshot.pages[scope.page];
    const members = page ? pageIndex(page.objects).members.get(inner) : undefined;
    const state = this.store.getState();
    state.setGroupScope(
      this.documentId,
      scope.ids.length > 1 ? { page: scope.page, ids: scope.ids.slice(0, -1) } : null,
    );
    state.setSelection(this.documentId, members?.map((object) => object.id) ?? []);
    this.updateCursor();
    this.invalidate();
  }

  /** 生效的是选择工具、手上没有正在做的手势。 */
  private get selecting(): boolean {
    return (
      this.tools.effective === 'select' && this.tools.stateOf<SelectState>('select').kind === 'idle'
    );
  }

  /** 手上没有正在做的手势。删除、全选、取消选择换着别的工具时照样做（见各工具的 `command`）。 */
  private get idle(): boolean {
    return this.tools.stateOf<{ kind: string }>(this.tools.effective).kind === 'idle';
  }

  private toggleSelectionNoPrint(): void {
    if (!this.document || this.transforming) return;
    this.commitTextEdit();
    toggleNoPrint(this.store, this.documentId, this.document?.selection ?? [], this.editor);
  }

  private groupOrUngroup(command: 'object.group' | 'object.ungroup'): void {
    const doc = this.document;
    if (!doc || this.transforming) return;
    this.commitTextEdit();
    const act = command === 'object.group' ? groupSelection : ungroupSelection;
    act(this.store, this.documentId, this.document?.selection ?? [], this.editor);
  }

  /**
   * 删除、微移没有反应时说一声原因：整份文档不许修改时的微移（删除弹密码框，不在这里说）；锁定的对象。
   */
  private sayLocked(command: CommandId): void {
    const doc = this.document;
    if (!doc || !this.idle || doc.selection.length === 0) return;
    const restricted = command === 'edit.delete' ? null : documentRestriction(doc, 'modify');
    if (restricted !== null) {
      this.store.getState().setStatusMessage(restricted, 'warning');
      return;
    }
    const uiLocked = new Set(doc.locked ?? []);
    if (!hasLockedObject({ objectById: (id) => this.objectById(id), uiLocked }, doc.selection)) {
      return;
    }
    this.store.getState().setStatusMessage(t.grouping.lockedSelection, 'warning');
  }

  /** 键盘：Space 临时抓手。返回是否处理 */
  handleKeyDown(event: KeyboardEvent): boolean {
    if (event.key === ' ' && !isTextInputTarget(event.target)) {
      if (!event.repeat) {
        this.tools.beginSpace();
        this.updateCursor();
      }
      return true;
    }
    // 回车确定自由变换；焦点在按钮上时回车是按那个按钮
    if (event.key === 'Enter' && this.transforming && !isActionTarget(event.target)) {
      this.commitTransform();
      return true;
    }
    return false;
  }

  handleKeyUp(event: KeyboardEvent): boolean {
    if (event.key === ' ') {
      this.tools.endSpace();
      this.updateCursor();
      return true;
    }
    return false;
  }

  /**
   * Shift、Alt、Ctrl 按下或放开：拖着画形状、拖着对象和控制点、拖参考线时立刻生效（拖文字框、裁剪框时只有 Ctrl
   * 有用）。返回 true 表示这个键归画布用了（拦下默认行为，别让 Alt 去开菜单）。
   */
  handleModifiers(event: KeyboardEvent): boolean {
    const control = event.key === 'Control' || event.key === 'Meta';
    // 吸管按住 Alt 点是用到另一样
    if (this.tools.effective === 'eyedropper') return !control;
    const released = this.altDragged && event.type === 'keyup' && event.key === 'Alt';
    if (released) this.altDragged = false;
    const keys = {
      shift: event.shiftKey,
      alt: event.altKey,
      ctrl: event.ctrlKey || event.metaKey,
    };
    this.ctrlHeld = keys.ctrl;
    if (this.guideDrag) {
      if (control && this.hoverScreen) this.updateGuideDrag(this.hoverScreen, keys.ctrl);
      return event.key === 'Alt';
    }
    if (this.transformSession) {
      this.dispatchTransform({ type: 'keys', keys });
      return event.key === 'Alt';
    }
    const tool = this.tools.effective;
    const kind = tool === 'select' ? this.tools.stateOf<SelectState>('select').kind : null;
    const dragging = kind === 'moving' || kind === 'scaling' || kind === 'rotating';
    // 拖文字框、裁剪框时只管 Ctrl（暂时不吸）
    const boxing = (tool === 'text' || tool === 'crop') && control;
    if (tool !== 'shape' && !dragging && !boxing) return released;
    this.applyEffects(this.tools.modifiers(keys, this.toolContext()));
    this.updateCursor();
    this.invalidate();
    return !control;
  }

  /** 工具切换由 store 驱动；这里同步状态机并取消进行中的交互 */
  syncTool(tool: ToolId): void {
    this.cancelGuideDrag();
    this.applyEffects(this.tools.setActiveTool(tool, this.toolContext()));
    this.updateCursor();
    this.invalidate();
  }

  /**
   * 不得不离开编辑框时（关文档、换文档、换工具、保存模板、批量、打印、拆分），按失焦规则提交已经输入的文字；正在做
   * 的自由变换按“确定”算。写得不对的（空的、没通过参数检查的）丢掉，在状态栏说一声。
   */
  commitTextEdit(): void {
    // 正在做的自由变换也按“确定”算
    this.commitTransform();
    const edit = this.textEdit;
    if (!edit) return;
    if (edit.kind === 'line') {
      edit.field?.input.blur();
      this.closeTextEdit();
    } else {
      this.submitBox(edit, true);
    }
  }

  /** 编辑框开着的话把焦点还给它（在选项栏的字号框里改完字号之后）。 */
  focusTextEdit(): void {
    const edit = this.textEdit;
    if (edit?.kind === 'line') edit.field?.input.focus({ preventScroll: true });
    else edit?.field.focus(false);
  }

  invalidate(): void {
    if (this.disposed || this.frameHandle !== null) return;
    this.frameHandle = requestAnimationFrame(this.frame);
  }

  /** 把当前帧时间统计写进 store（状态栏显示） */
  pushStats(): void {
    this.store.getState().setFrameStats(this.stats.summary());
  }

  // ---------- 内部 ----------

  private get document() {
    return this.store.getState().documents[this.documentId];
  }

  private get rulerOffset(): number {
    return this.store.getState().showRulers ? metrics.rulerSize : 0;
  }

  private get currentPage(): number | null {
    if (this.layout.pageCount === 0) return null;
    return this.document?.currentPage ?? 0;
  }

  /** 画布有没有尺寸。标签页切到别的文档时没有：这时不动视图，切回来还是原来的缩放和位置。 */
  private get shown(): boolean {
    return this.containerSize.width > 0 && this.containerSize.height > 0;
  }

  private measure(): void {
    const rect = this.container.getBoundingClientRect();
    const size = { width: Math.round(rect.width), height: Math.round(rect.height) };
    const dpr = window.devicePixelRatio || 1;
    if (
      size.width === this.containerSize.width &&
      size.height === this.containerSize.height &&
      dpr === this.dpr
    ) {
      return;
    }
    this.containerSize = size;
    this.dpr = dpr;
    this.overlayCanvas.width = Math.round(size.width * dpr);
    this.overlayCanvas.height = Math.round(size.height * dpr);
    this.overlayCanvas.style.width = `${size.width}px`;
    this.overlayCanvas.style.height = `${size.height}px`;
    this.layoutGlCanvas();
    if (this.shown) {
      const page = this.currentPage;
      if (this.fitted) {
        this.setView(this.view);
      } else if (page !== null && this.document) {
        // 首次有尺寸：适合页面
        this.fitted = true;
        const zoom = fitPageZoom(this.layout.pageSize(page), this.viewport);
        const view = clampView(
          centerOnPage(this.layout, page, zoom, this.viewport),
          this.viewport,
          this.layout,
        );
        this.store.getState().setView(this.documentId, view);
      }
    }
    this.publishViewport();
    this.positionTextEdit();
    this.invalidate();
  }

  /** 画布（不含标尺）的大小写进 store，导航器按它画视口框。画布没有尺寸时（切到别的标签页）留着上一次的。 */
  private publishViewport(): void {
    if (this.shown) this.store.getState().setViewportSize(this.documentId, this.viewport);
  }

  private layoutGlCanvas(): void {
    const offset = this.rulerOffset;
    const vp = this.viewport;
    this.glCanvas.style.left = `${offset}px`;
    this.glCanvas.style.top = `${offset}px`;
    this.glCanvas.style.width = `${vp.width}px`;
    this.glCanvas.style.height = `${vp.height}px`;
    this.renderer?.resize(
      Math.max(1, Math.round(vp.width * this.dpr)),
      Math.max(1, Math.round(vp.height * this.dpr)),
    );
  }

  private onStoreChange(
    changed: ReturnType<EditorStore['getState']>,
    previous: ReturnType<EditorStore['getState']>,
  ): void {
    let state = changed;
    if (this.textEdit) {
      // 离开了编辑框所在的地方：从文字工具换到别的工具，或者切到了别的文档。写着的字交掉，不丢。
      // （点工具栏、标签页上的按钮时，点下去那一刻就交过了；这里管别的路径。）
      // 交掉可能改了 store，后面按最新的状态往下走。
      const leftTool = previous.activeTool === 'text' && state.activeTool !== 'text';
      const leftDocument =
        state.activeDocumentId !== this.documentId &&
        state.documents[this.documentId] !== undefined;
      if (leftTool || leftDocument) {
        this.commitTextEdit();
        state = this.store.getState();
      }
    }
    const doc = state.documents[this.documentId];
    const prevDoc = previous.documents[this.documentId];
    const edit = this.textEdit;
    if (edit && this.textEditStale(edit, state, doc)) this.closeTextEdit();
    if (this.textEdit?.kind === 'new') {
      // 选项栏、字符面板、段落面板里改了新建文字的样式：编辑框里的字跟着变
      const style = newTextStyle(state);
      if (!sameTextStyle(this.textEdit.style, style)) {
        const before = this.textEdit.style;
        this.textEdit.style = style;
        // 上一次交给引擎被拒绝的标红：换了样式，原因可能已经不在了，下一次提交再看
        this.textEdit.field.element.removeAttribute('aria-invalid');
        this.textEdit.field.element.removeAttribute('title');
        this.positionTextEdit();
        if (style.font !== before.font || style.bold !== before.bold) {
          this.loadBoxFont(this.textEdit);
        }
      }
    }
    if (!doc) return;
    if (doc.snapshot !== this.snapshot) {
      this.onSnapshotChange(doc.snapshot);
    }
    // 放在换页面排布之后：比的是对象现在在文档里的位置。确定、作废都会改 store，那一次通知另外处理
    this.watchTransform(state, previous);
    if (state.transform !== previous.transform) {
      this.updateCursor();
      this.invalidate();
    }
    if (prevDoc && doc.hidden !== prevDoc.hidden) {
      // 图层面板里隐藏、显示了对象：这几页的瓦片要按新的“去掉哪些对象”重画
      for (let i = 0; i < doc.snapshot.pages.length; i++) {
        const before = hiddenOnPage(prevDoc.hidden, doc.snapshot.pages[i]!);
        const after = hiddenOnPage(doc.hidden, doc.snapshot.pages[i]!);
        if (!sameIds(before, after)) this.scheduler.invalidatePage(i);
      }
    }
    if (state.showRulers !== previous.showRulers) {
      this.layoutGlCanvas();
      this.publishViewport();
      if (this.shown) this.setView(this.view);
    }
    if (state.activeTool !== previous.activeTool) {
      this.syncTool(state.activeTool);
    }
    if (state.placing !== previous.placing || doc.permissions !== prevDoc?.permissions) {
      // 放置状态变了、输过权限密码：光标跟着变
      this.updateCursor();
    }
    // 参考线、网格、吸附的开关变了：换了文档、藏起、锁上参考线时手上拖着的参考线放弃
    if (state.viewAids !== previous.viewAids || state.guidesLocked !== previous.guidesLocked) {
      if (!state.viewAids.showGuides || state.guidesLocked) this.cancelGuideDrag();
      this.updateCursor();
      this.invalidate();
    }
    if (state.activeDocumentId !== this.documentId) this.cancelGuideDrag();
    // 右键菜单开了、关了、停到了别的一项上：描的框跟着变
    if (state.canvasMenu !== previous.canvasMenu) this.invalidate();
    // 拖着画的时候改了形状的样子：预览跟着变
    if (state.shapeSettings !== previous.shapeSettings) this.invalidate();
    // 界面灰度换了（偏好设置里试看的也算）：画布外的底色、标尺按新的画
    if (shownTheme(state) !== shownTheme(previous)) this.invalidate();
    // 单位换了：标尺、标注按新的写
    if (state.settings.unit !== previous.settings.unit) this.invalidate();
    if (state.showFrameStats !== previous.showFrameStats) {
      this.stats.reset();
      this.lastStatsPush = 0;
    }
    if (doc.selection !== this.knownSelection) {
      // 选区被工具之外的地方改了（图层面板、删除对象）：工具内部的临时选区作废
      this.knownSelection = doc.selection;
      this.tools.forgetSelectionOverride();
      this.updateCursor();
    }
    if (doc !== prevDoc || state.showRulers !== previous.showRulers) {
      this.positionTextEdit();
      this.invalidate();
    }
    // 撤销（历史退回去了）之后编号变了：填写顺序从第 1 个重新点。放在最后：它会再通知一次
    if (doc.tabOrder?.clicked.length && (doc.historyAt ?? 0) < (prevDoc?.historyAt ?? 0)) {
      this.store.getState().setTabOrderClicks(this.documentId, []);
    }
  }

  /**
   * 编辑框跟着的东西没了或者变了（文档没了、不是当前文档、换了工具、文档被改了、选区变了），框直接关掉，
   * 不提交。新建的文字不跟哪个对象：文档在后台被改（比如识别）不该把写了一半的字丢了，那一页没了才算。
   */
  private textEditStale(
    edit: InlineTextEdit,
    state: EditorState,
    doc: DocumentState | undefined,
  ): boolean {
    if (!doc || state.activeDocumentId !== this.documentId) return true;
    if (edit.kind === 'new') {
      return state.activeTool !== 'text' || edit.page >= doc.snapshot.pages.length;
    }
    // 改已有的文字：选择工具、文字工具都行
    if (state.activeTool !== 'select' && state.activeTool !== 'text') return true;
    const target = edit.target;
    return (
      !target ||
      doc.snapshot.version !== edit.version ||
      doc.selection.length !== 1 ||
      doc.selection[0] !== target.object.id ||
      isFrozenObject(doc, doc.snapshot.pages[target.page], target.object)
    );
  }

  private onSnapshotChange(snapshot: DocumentSnapshot): void {
    const previous = this.snapshot;
    this.snapshot = snapshot;
    if (previous && snapshot.pages.length > previous.pages.length) this.pagesAdded = true;
    if (
      !previous ||
      previous.pages.length !== snapshot.pages.length ||
      pagesResized(previous, snapshot)
    ) {
      // 页面的排布变了：旧瓦片的位置和大小都对不上了，在途的请求也一样
      this.layout = buildLayout(snapshot);
      this.scheduler.reset();
      this.cache.clear();
    } else {
      for (let i = 0; i < snapshot.pages.length; i++) {
        const area = repaintedArea(previous.pages[i]!, snapshot.pages[i]!);
        if (area === 'page') this.scheduler.invalidatePage(i);
        else if (area) this.scheduler.invalidateArea(i, area);
      }
    }
    this.invalidate();
  }

  private onTileReady(entry: TileEntry): void {
    if (this.renderer && entry.pixels) {
      entry.texture = this.renderer.uploadTexture(entry.pixels, entry.width, entry.height);
      releasePixels(entry.pixels);
      entry.pixels = null;
    }
    this.invalidate();
  }

  private onEvict(entry: TileEntry): void {
    if (entry.texture) {
      this.renderer?.deleteTexture(entry.texture);
      entry.texture = null;
    }
  }

  // ---------- 渲染 ----------

  private readonly frame = (now: number): void => {
    this.frameHandle = null;
    if (this.disposed) return;
    const doc = this.document;
    if (!doc) return;
    const statsOn = this.store.getState().showFrameStats || this.store.getState().benchmarkRunning;
    if (statsOn) {
      if (now - this.lastFrameAt > FRAME_GAP_RESET) this.stats.breakSequence();
      this.stats.beginFrame(now);
    }
    this.lastFrameAt = now;

    const view = doc.view;
    const vp = this.viewport;
    const dpr = this.dpr;
    const plan = computeRenderPlan({
      layout: this.layout,
      view,
      viewport: vp,
      devicePixelRatio: dpr,
      has: (id) => {
        const entry = this.cache.peek(id);
        return entry !== undefined && (entry.texture !== null || !this.renderer);
      },
      isFresh: (id) => this.cache.isFresh(id),
    });
    this.syncDragLayers(plan, now);

    if (this.renderer && !this.renderer.isLost) {
      const r = this.renderer;
      r.beginFrame(parseCssColor(themes[shownTheme(this.store.getState())].canvasBackdrop));
      const scale = cssPxPerPt(view.zoom) * dpr;
      for (const page of plan.pages) {
        r.drawQuad(deviceRect(page.docRect, view, scale), null, [1, 1, 1, 1]);
      }
      for (const quad of [...plan.fallback, ...plan.tiles]) {
        const entry = this.cache.get(quad.id);
        if (!entry?.texture) continue;
        const pageRect = this.layout.pageRect(quad.key.page);
        r.drawQuad(
          tileDeviceRect(quad.docRect, pageRect, view, scale),
          entry.texture as WebGLTexture,
        );
      }
      this.drawDragLayers(r, view, scale);
      r.endFrame();
    }

    this.scheduler.setWanted([...plan.missing, ...plan.prefetch], doc.snapshot.version);
    this.pendingVisibleTiles = plan.missing.length;
    // 一份文档第一次把视口里的瓦片画齐：打一个性能标记（V05 量“打开到首屏”，见 apps/desktop/e2e/perf.mjs）
    if (
      plan.missing.length === 0 &&
      plan.tiles.length > 0 &&
      !this.firstScreens.has(doc.snapshot.id)
    ) {
      this.firstScreens.add(doc.snapshot.id);
      performance.mark(`magpdf:first-screen:${doc.snapshot.id}`);
    }
    // 松手之后预览还留着：每一帧都要看新瓦片到齐了没有
    if (this.dragHeld) this.invalidate();

    this.drawOverlayLayer(doc.selection, plan.pages);
    this.pushPointer(now);
    this.updateCurrentPage();

    if (statsOn) {
      this.stats.endFrame(performance.now());
      if (now - this.lastStatsPush > STATS_PUSH_INTERVAL && this.store.getState().showFrameStats) {
        this.lastStatsPush = now;
        this.pushStats();
      }
    }
  };

  private drawOverlayLayer(selection: readonly string[], placed: readonly PagePlacement[]): void {
    const pageRects = placed.map((p) => p.docRect);
    const ctx = this.overlayCtx;
    if (!ctx) return;
    const view = this.view;
    const state = this.store.getState();
    const dragged = this.overlay?.preview
      ? Array.from(this.overlay.preview.values(), (r) => docRectToScreen(view, r))
      : [];
    // 分层预览在用的时候，对象本身已经跟着鼠标走了：选框也跟过去（不带控制点），不再画虚线框
    const layered = dragged.length > 0 && this.dragLayers?.ready === true && !this.dragHeld;
    const selectedRects: Rect[] = [];
    // 组里藏起来的成员跟着整组动（算在选框里），但不单独描
    const hidden = new Set(this.document?.hidden ?? []);
    const outlined: Rect[] = [];
    if (layered) {
      selectedRects.push(...dragged);
      outlined.push(...dragged);
    } else {
      for (const id of selection) {
        const ref = this.objectById(id);
        if (!ref) continue;
        const rect = docRectToScreen(view, ref.docRect);
        selectedRects.push(rect);
        if (!hidden.has(id)) outlined.push(rect);
      }
    }
    const scopeBounds = this.toolScope()?.bounds;
    const preview = layered ? [] : dragged;
    const selectionBox = selectedRects.length ? unionRects(selectedRects) : null;
    const transform = this.transformPreview(view, selection, hidden);
    // 右键菜单开着时描的是清单里停在上面的那一项，鼠标最后在画布上的位置不算数
    const menu = state.canvasMenu?.documentId === this.documentId ? state.canvasMenu : null;
    const highlighted = menu?.highlight ? this.objectById(menu.highlight) : undefined;
    const hoverRect = menu
      ? highlighted
        ? docRectToScreen(view, highlighted.docRect)
        : null
      : this.hoverRect(view, selection);
    const current = this.currentPage ?? 0;
    const origin = this.layout.pageCount
      ? docToScreen(view, this.layout.pageRect(current))
      : { x: 0, y: 0 };
    const vp = this.viewport;
    const summary = state.showFrameStats ? state.frameStats : null;
    const ocr = this.ocrHighlightQuads(view, placed);
    const marks = this.fieldMarks(view);
    const snapped = this.snapMarks(view);
    const scene: OverlayScene = {
      colors: themes[shownTheme(state)],
      viewport: this.containerSize,
      devicePixelRatio: this.dpr,
      rulers: state.showRulers,
      rulerOrigin: origin,
      pxPerUnit: cssPxPerPt(view.zoom) * PT_PER_UNIT[state.settings.unit],
      pointer: this.hoverScreen,
      pages: pageRects.map((r) => docRectToScreen(view, r)),
      ocrMatches: ocr.matches,
      ocrFocus: ocr.focus,
      numberMarks: this.numberMarkQuads(view, placed),
      hover: hoverRect,
      // 自由变换、斜切时画跟着变的框，平时的选框不画
      selected: transform.frame ? [] : outlined,
      selectionBox: transform.frame ? null : selectionBox,
      scope: scopeBounds ? docRectToScreen(view, scopeBounds) : null,
      dim: this.scopeDim(view, placed),
      marks: this.selectionMarks(view),
      frame: transform.frame,
      quads: transform.quads,
      // 形状工具在用时不画控制点：按在上面是画下一个，不是缩放
      handles:
        state.activeTool !== 'shape' &&
        !layered &&
        !isImmovable(
          {
            pages: this.document?.snapshot.pages ?? [],
            objectById: (id) => this.objectById(id),
            uiLocked: new Set(this.document?.locked ?? []),
          },
          selection,
        ),
      marquee: this.overlay?.marquee ?? null,
      zoomRect: this.overlay?.zoomRect ?? null,
      crop: this.overlay?.crop
        ? {
            page: docRectToScreen(view, this.overlay.crop.page),
            rect: docRectToScreen(view, this.overlay.crop.rect),
          }
        : null,
      preview,
      fields: marks.fields,
      badges: marks.badges,
      boxPreview: this.overlay?.box ? docRectToScreen(view, this.overlay.box) : null,
      shape: this.overlay?.shape ? this.shapePreview(this.overlay.shape) : null,
      rotation: this.overlay?.rotation ?? null,
      scrollbars: this.scrollbars(view, vp),
      grid: this.gridMarks(view, placed),
      guides: this.guideLines(view, placed),
      snapLines: snapped.lines,
      gaps: snapped.gaps,
      measure: this.measureMark(),
      statsText: summary
        ? format(t.status.frameStats, {
            p50: formatMs(summary.intervalP50),
            p95: formatMs(summary.intervalP95),
            work95: formatMs(summary.workP95),
            n: summary.samples,
          })
        : null,
    };
    drawOverlay(ctx, scene);
  }

  /**
   * 选中对象上要提醒的记号（和图层面板同一套判断），画在各自选框右上角外侧；自由变换中跟着转过的角走。拖着、
   * 缩放着、松手等新瓦片时不画；选中超过 {@link MAX_CANVAS_MARKS} 个不画。
   */
  private selectionMarks(view: ViewState): readonly (CanvasMark & { readonly note: string })[] {
    const doc = this.document;
    const selection = doc?.selection ?? [];
    if (!doc || selection.length === 0 || selection.length > MAX_CANVAS_MARKS) return [];
    const overlay = this.overlay;
    const dragging =
      overlay?.preview ||
      overlay?.transform ||
      overlay?.box ||
      this.dragHeld ||
      this.transformState.kind === 'dragging';
    if (dragging) return [];
    const reads = barcodeMarks(doc);
    const hidden = new Set(doc.hidden ?? []);
    const editing = this.textEdit?.target?.object.id;
    const session = this.transformSession;
    const marks: (CanvasMark & { note: string })[] = [];
    for (const id of selection) {
      if (hidden.has(id) || id === editing) continue;
      const ref = this.objectById(id);
      const mark = ref && objectMark(ref.object, reads.get(id));
      if (!ref || !mark) continue;
      // 右上角和它朝外的方向
      const corners = frameCorners(ref.docRect, session?.pose.matrix ?? IDENTITY_MATRIX).map((p) =>
        docToScreen(view, p),
      );
      const corner = corners[1]!;
      const middle = corners.reduce((sum, p) => ({ x: sum.x + p.x / 4, y: sum.y + p.y / 4 }), {
        x: 0,
        y: 0,
      });
      const offset = (delta: number, fallback: number) =>
        (Math.abs(delta) < 0.5 ? fallback : Math.sign(delta)) * MARK_OFFSET;
      marks.push({
        center: {
          x: corner.x + offset(corner.x - middle.x, 1),
          y: corner.y + offset(corner.y - middle.y, -1),
        },
        kind: mark.kind,
        note: mark.note,
      });
    }
    return marks;
  }

  /** 光标停在对象记号上时的说明（记号只画在叠加层上，不挡点击和控制点）；没停在上面、按着鼠标时是空的。 */
  private markHover(): string {
    const screen = this.pointerDown ? null : this.hoverScreen;
    if (!screen) return '';
    const half = MARK_SIZE / 2 + 1;
    const found = this.selectionMarks(this.view).find(
      ({ center }) =>
        Math.abs(center.x - screen.x) <= half && Math.abs(center.y - screen.y) <= half,
    );
    return found?.note ?? '';
  }

  /**
   * 进到编组里面时盖在这一页别的对象上的那一层（见 `scopeDim.ts`）：组所在的页看不见时是 null。挖空跟着拖动、
   * 缩放、旋转和自由变换的预览走；松手以后等新瓦片的那一会儿挖在改好的位置上。
   */
  private scopeDim(view: ViewState, placed: readonly PagePlacement[]): DimScene | null {
    const scope = this.toolScope();
    const page = scope && placed.find((each) => each.page === scope.page);
    if (!scope || !page) return null;
    const held = this.dragHeld;
    const layered = this.dragLayers?.ready === true && !held;
    const session = this.transformSession;
    const changing = session
      ? { ids: session.ids, matrix: session.pose.matrix }
      : (this.overlay?.transform ?? null);
    const preview = this.overlay?.preview;
    return {
      page: docRectToScreen(view, page.docRect),
      ...scopeHoles({
        members: scope.members,
        hidden: new Set(this.document?.hidden ?? []),
        rectOf: (id) => this.objectById(id)?.docRect,
        moved: held ? held.expected : (preview ?? null),
        transform:
          !held && changing && !isIdentity(changing.matrix)
            ? { ids: new Set(changing.ids), matrix: changing.matrix }
            : null,
        // 分层预览起来之前对象还画在原处；拖的是复制品时原来的一直在
        keepOriginal: !held && (!layered || this.overlay?.copy === true),
        toScreenRect: (rect) => docRectToScreen(view, rect),
        toScreen: (point) => docToScreen(view, point),
      }),
    };
  }

  /**
   * 旋转、斜切、自由变换时叠加层多画的东西（屏幕坐标）：自由变换的框（斜切时是跟着斜的框，不带控制点），对象层没
   * 到齐（或者起不了分层）时各个对象变换后的虚线框。
   */
  private transformPreview(
    view: ViewState,
    selection: readonly string[],
    hidden: ReadonlySet<string>,
  ): { frame: TransformFrame | null; quads: readonly (readonly Point[])[] } {
    const toScreen = (p: Point) => docToScreen(view, p);
    const session = this.transformSession;
    const changing = session
      ? { ids: session.ids, matrix: session.pose.matrix }
      : (this.overlay?.transform ?? null);
    const layered = this.dragLayers?.ready === true && !this.dragHeld;
    const quads: (readonly Point[])[] = [];
    if (
      changing &&
      !layered &&
      changing.ids.length <= MAX_LAYER_OBJECTS &&
      !isIdentity(changing.matrix)
    ) {
      for (const id of changing.ids) {
        const ref = hidden.has(id) ? undefined : this.objectById(id);
        if (ref) quads.push(frameCorners(ref.docRect, changing.matrix).map(toScreen));
      }
    }
    let frame: TransformFrame | null = null;
    if (session) {
      const state = this.transformState;
      const rotating = state.kind === 'dragging' && state.target.kind === 'outside';
      frame = {
        corners: frameCorners(session.start, session.pose.matrix).map(toScreen),
        handles: screenHandles(session, toScreen).map((handle) => handle.center),
        pivot: toScreen(pivotPosition(session.pose)),
        angle: rotating ? session.pose.angle : null,
      };
    } else if (changing && this.overlay?.rotation === undefined) {
      // 斜切：框跟着斜过去
      const box = unionRects(selection.flatMap((id) => this.objectById(id)?.docRect ?? []));
      if (box) {
        const corners = frameCorners(box, changing.matrix).map(toScreen);
        frame = { corners, handles: [], pivot: null, angle: null };
      }
    }
    return { frame, quads };
  }

  /** 形状工具拖着画的样子：按形状设置的颜色、线宽、线型，换成屏幕像素。 */
  private shapePreview(shape: NonNullable<InteractionOverlay['shape']>): ShapePreview {
    const view = this.view;
    const scale = cssPxPerPt(view.zoom);
    const settings = this.store.getState().shapeSettings;
    const { fill, stroke } = shapePaint({ ...settings, shape: shape.kind });
    return {
      kind: shape.kind,
      from: docToScreen(view, shape.from),
      to: docToScreen(view, shape.to),
      fill,
      stroke,
      // 缩得很小时线也至少画一个设备像素，看得见
      lineWidth: Math.max(1 / this.dpr, settings.lineWidth * scale),
      dash: dashPattern(settings.dash, settings.lineWidth * scale),
      dotted: settings.dash === 'dotted',
      radius:
        cornerRadius(settings.radius, shape.to.x - shape.from.x, shape.to.y - shape.from.y) * scale,
    };
  }

  /**
   * 看得见的各页上要描出来的字段：套打页（有底图）上有框的文本描虚线框，放不下的在哪一页都标红；
   * “显示填写顺序”开着时每个字段描一圈、左上角标上序号；“填写”页正在填的那一格描蓝框。正在拖、正在改字的对象
   * 不描。屏幕坐标。
   */
  private fieldMarks(view: ViewState): {
    fields: readonly FieldMark[];
    badges: readonly FieldBadge[];
  } {
    const fields: FieldMark[] = [];
    const badges: FieldBadge[] = [];
    const doc = this.document;
    if (!doc || this.layout.pageCount === 0) return { fields, badges };
    const hidden = new Set(doc.hidden ?? []);
    const transform = this.transformSession;
    // 正在拖、正在变换的对象。一起拖几千个时这个集合不小，要描到谁身上时才建
    let moving: ReadonlySet<string> | null = null;
    const isMoving = (id: string) => {
      moving ??= new Set([
        ...(this.overlay?.copy ? [] : (this.overlay?.preview?.keys() ?? [])),
        ...(this.overlay?.transform?.ids ?? []),
        ...(transform && !isIdentity(transform.pose.matrix) ? transform.ids : []),
        ...(this.overlay?.box && doc.selection.length === 1 ? doc.selection : []),
        ...(this.dragHeld?.expected.keys() ?? []),
      ]);
      return moving.has(id);
    };
    const editing = this.textEdit?.kind === 'component' ? this.textEdit.target?.object.id : null;
    const height = this.viewport.height / cssPxPerPt(view.zoom);
    const [first, last] = this.layout.visiblePages(view.y, view.y + height);
    // 画在别的框上面
    let current: FieldMark | null = null;
    for (let index = first; index < last; index++) {
      const page = doc.snapshot.pages[index];
      if (!page) continue;
      const pageRect = this.layout.pageRect(index);
      const toScreen = (bbox: Rect) =>
        docRectToScreen(view, translateRect(bbox, pageRect.x, pageRect.y));
      const backdrop = hasBackdrop(page);
      for (const object of page.objects) {
        const focused = object.id === doc.fillFocus;
        const box = object.component?.box;
        const marked = box && (backdrop || box.overflow) ? box : null;
        if (!focused && !marked) continue;
        if (hidden.has(object.id) || isMoving(object.id) || object.id === editing) continue;
        if (focused) current = { rect: toScreen(object.bbox), kind: 'current' };
        if (marked) {
          fields.push({ rect: toScreen(object.bbox), kind: marked.overflow ? 'overflow' : 'box' });
        }
      }
      const ordering = doc.tabOrder;
      if (!ordering) continue;
      this.orderedFields(page.objects, ordering.clicked).forEach((object, position) => {
        if (hidden.has(object.id)) return;
        const rect = toScreen(object.bbox);
        fields.push({ rect, kind: 'order' });
        badges.push({
          x: rect.x,
          y: rect.y,
          number: position + 1,
          clicked: ordering.clicked.includes(object.id),
        });
      });
    }
    if (current) fields.push(current);
    return { fields, badges };
  }

  /** 一页上的字段按“显示填写顺序”里现在的顺序排：点过的在前。 */
  private orderedFields(objects: readonly PageObject[], clicked: readonly string[]): PageObject[] {
    const fields = fieldsInOrder(objects);
    const byId = new Map(fields.map((object) => [object.id, object]));
    return renumbered([...byId.keys()], clicked).map((id) => byId.get(id)!);
  }

  // ---------- “填写”页 ----------

  /**
   * “填写”页开着时在字段上点了一下（照样选中它）：把光标放进它的输入框。拖过、点在别处（旁边的旋转热区之类）
   * 不算。
   */
  private requestFieldInput(from: Point, to: Point): void {
    const state = this.store.getState();
    const doc = this.document;
    if (!state.fillViewOpen || !doc || doc.selection.length === 0) return;
    if (Math.hypot(to.x - from.x, to.y - from.y) >= state.toolOptions.dragThreshold) return;
    // 点在编组里的字段上时选中的是整组：正好是点到的这个单位就算
    let id = doc.selection.length === 1 ? doc.selection[0] : undefined;
    if (!id) {
      const hit = this.hitAt(to);
      const unit = hit ? this.units([hit]) : [];
      const selected = new Set(doc.selection);
      if (unit.length === selected.size && unit.every((each) => selected.has(each))) id = hit!;
    }
    if (!id) return;
    const found = findObject(doc, id);
    if (!found || !isField(found.object)) return;
    const pageRect = this.layout.pageRect(found.page);
    const point = screenToDoc(this.view, to);
    const local = { x: point.x - pageRect.x, y: point.y - pageRect.y };
    const tolerance = 3 / cssPxPerPt(this.view.zoom);
    if (!rectContainsPoint(inflateRect(found.object.bbox, tolerance), local)) return;
    state.requestFill(this.documentId, found.object.id, false);
  }

  // ---------- 显示填写顺序 ----------

  /** 现在左键点画布是不是在编填写顺序（抓手、缩放时照常拖动、缩放）。 */
  private get ordering(): boolean {
    const tool = this.tools.effective;
    return this.document?.tabOrder !== undefined && tool !== 'hand' && tool !== 'zoom';
  }

  /** 打开、关掉“视图 > 显示填写顺序”。只有套打的文档（有底图）能打开。 */
  private toggleTabOrder(): void {
    const doc = this.document;
    if (!doc) return;
    if (doc.tabOrder) {
      this.endTabOrder();
      return;
    }
    if (!doc.snapshot.pages.some(hasBackdrop)) return;
    this.commitTextEdit();
    const state = this.store.getState();
    state.setTabOrderMode(this.documentId, true);
    this.tools.forgetSelectionOverride();
    this.sayOrder(format(t.field.orderNext, { n: 1 }));
    this.updateCursor();
    this.invalidate();
  }

  private endTabOrder(): void {
    const state = this.store.getState();
    state.setTabOrderMode(this.documentId, false);
    if (this.orderHint !== null && this.store.getState().statusMessage?.text === this.orderHint) {
      state.setStatusMessage(null);
    }
    this.orderHint = null;
    this.updateCursor();
    this.invalidate();
  }

  private sayOrder(text: string, tone?: 'warning'): void {
    this.orderHint = text;
    this.store.getState().setStatusMessage(text, tone);
  }

  /** 屏幕上这一点在哪个字段上：序号徽章优先，其次是字段本身（上面的在先）。 */
  private fieldAt(screen: Point): { page: number; object: PageObject } | null {
    const doc = this.document;
    if (!doc) return null;
    const hit = this.layout.pageAtPoint(screenToDoc(this.view, screen));
    if (!hit) return null;
    const page = doc.snapshot.pages[hit.index];
    if (!page) return null;
    const hidden = new Set(doc.hidden ?? []);
    const pageRect = this.layout.pageRect(hit.index);
    const ordered = this.orderedFields(page.objects, doc.tabOrder?.clicked ?? []);
    const badge = ordered.find((object, position) => {
      if (hidden.has(object.id)) return false;
      const corner = docToScreen(this.view, {
        x: pageRect.x + object.bbox.x,
        y: pageRect.y + object.bbox.y,
      });
      return rectContainsPoint(badgeRect(corner, position + 1), screen);
    });
    if (badge) return { page: hit.index, object: badge };
    const tolerance = 3 / cssPxPerPt(this.view.zoom);
    for (let i = page.objects.length - 1; i >= 0; i--) {
      const object = page.objects[i]!;
      if (hidden.has(object.id) || !isField(object)) continue;
      if (rectContainsPoint(inflateRect(object.bbox, tolerance), hit.local)) {
        return { page: hit.index, object };
      }
    }
    return null;
  }

  /** “显示填写顺序”开着时点了一下：点到字段就把它排到下一个，并把这一页完整的顺序交给引擎。 */
  private orderClick(screen: Point): void {
    const doc = this.document;
    const found = this.fieldAt(screen);
    const mode = doc?.tabOrder;
    if (!doc || !mode) return;
    const index = found?.page ?? this.layout.pageAtPoint(screenToDoc(this.view, screen))?.index;
    const page = index === undefined ? undefined : doc.snapshot.pages[index];
    if (!page) return;
    const { fields, frozen, numbered } = orderState(page);
    if (fields.length === 0) {
      this.sayOrder(t.field.orderNone);
      return;
    }
    // 连添加都不行的页什么也改不了（编号要写进页面）
    const blocked = addBlockedByPage(doc, index!);
    if (blocked !== null) {
      this.sayOrder(blocked, 'warning');
      return;
    }
    if (found && !mode.clicked.includes(found.object.id)) {
      if (numbered || frozen.has(found.object.id)) {
        this.sayOrder(t.field.orderFrozen, 'warning');
        return;
      }
      const { page: at, object } = found;
      const number = () => this.numberField(at, object.id);
      // 整份文档不许修改：弹权限密码框，输对了给点中的这个格子编号
      const target = { pages: [at], objects: [object.id] };
      if (permitted(this.store, this.documentId, 'modify', number, target)) number();
      return;
    }
    const restricted = documentRestriction(doc, 'modify');
    if (restricted !== null) this.sayOrder(restricted, 'warning');
    else this.sayOrderProgress(page, mode.clicked);
  }

  /** 把这个字段排到下一个，并把这一页完整的顺序交给引擎。 */
  private numberField(index: number, id: string): void {
    const doc = this.document;
    const page = doc?.snapshot.pages[index];
    const mode = doc?.tabOrder;
    if (!page || !mode || mode.clicked.includes(id)) return;
    const { fields, frozen } = orderState(page);
    const clicked = [...mode.clicked, id];
    this.store.getState().setTabOrderClicks(this.documentId, clicked);
    const order = renumbered(fields, clicked)
      .filter((field) => !frozen.has(field))
      .slice(0, TAB_ORDER_MAX);
    if (this.editor) this.editor.setTabOrder?.(index, order);
    else this.store.getState().setFieldOrder(this.documentId, index, order);
    this.sayOrderProgress(page, clicked);
  }

  /** 状态栏说接下来点第几个，还是这一页都编好了。 */
  private sayOrderProgress(page: PageSnapshot, clicked: readonly string[]): void {
    const { fields, frozen } = orderState(page);
    // 隐藏的、动不了的格子点不到，不算在“还差几个”里
    const hidden = new Set(this.document?.hidden ?? []);
    const open = fields.filter((id) => !hidden.has(id) && !frozen.has(id));
    const done = open.filter((id) => clicked.includes(id)).length;
    if (open.length === 0) this.sayOrder(t.field.orderFrozen, 'warning');
    else if (done >= open.length) this.sayOrder(format(t.field.orderDone, { count: open.length }));
    else this.sayOrder(format(t.field.orderNext, { n: done + 1 }));
    this.invalidate();
  }

  /** 看得见的各页上要用虚线框标出的编号（校验位不对的箱号、空运单号），屏幕坐标的四点框。 */
  private numberMarkQuads(view: ViewState, placed: readonly PagePlacement[]): Point[][] {
    const doc = this.document;
    if (!doc || !this.store.getState().viewAids.markNumbers) return [];
    return placed.flatMap(({ page, docRect }) =>
      shownNumbers(doc, page).map((number) =>
        number.quad.map(([x, y]) => docToScreen(view, { x: docRect.x + x, y: docRect.y + y })),
      ),
    );
  }

  /** 看得见的各页上，识别面板要标出来的字和框，换成屏幕坐标的四点框。 */
  private ocrHighlightQuads(
    view: ViewState,
    placed: readonly PagePlacement[],
  ): { matches: Point[][]; focus: Point[][] } {
    const doc = this.document;
    const highlight = doc?.ocrHighlight;
    const matches: Point[][] = [];
    const focus: Point[][] = [];
    if (!doc || !highlight) return { matches, focus };
    for (const { page, docRect } of placed) {
      const { fill, outline } = pageHighlight(page, doc.ocr?.[page], highlight);
      const toScreen = (quad: readonly Point[]) =>
        quad.map((p) => docToScreen(view, { x: docRect.x + p.x, y: docRect.y + p.y }));
      matches.push(...fill.map(toScreen));
      focus.push(...outline.map(toScreen));
    }
    return { matches, focus };
  }

  private hoverRect(view: ViewState, selection: readonly string[]): Rect | null {
    if (!this.hoverScreen || this.overlay || this.tools.effective !== 'select' || this.ordering) {
      return null;
    }
    // 停在标尺、参考线上时抓到的是参考线，不描下面的对象
    if (this.transforming || this.guideDrag || onRuler(this.hoverScreen)) return null;
    if (this.guideAt(this.hoverScreen)) return null;
    const id = this.hitAt(this.hoverScreen);
    if (!id || selection.includes(id)) return null;
    // 编组里的对象描整个单位的外框，藏起来的成员不算
    const pages = this.toolPages();
    const rects = this.units([id]).flatMap((member) => {
      const ref = this.objectById(member);
      const shown = ref && pageIndex(pages[ref.page]!.objects).byId.has(member);
      return shown ? [ref.docRect] : [];
    });
    const box = unionRects(rects);
    return box ? docRectToScreen(view, box) : null;
  }

  private scrollbars(view: ViewState, vp: Size): OverlayScene['scrollbars'] {
    const s = cssPxPerPt(view.zoom);
    const docW = this.layout.totalWidth * s;
    const docH = this.layout.totalHeight * s;
    let vertical: Rect | null = null;
    let horizontal: Rect | null = null;
    if (docH > vp.height + 1) {
      const track = vp.height - 4;
      const length = Math.max(24, (vp.height / docH) * track);
      const pos = 2 + ((view.y * s) / (docH - vp.height)) * (track - length);
      vertical = {
        x: vp.width - SCROLLBAR_THICKNESS - 2,
        y: pos,
        width: SCROLLBAR_THICKNESS,
        height: length,
      };
    }
    if (docW > vp.width + 1) {
      const track = vp.width - 4;
      const length = Math.max(24, (vp.width / docW) * track);
      const pos = 2 + ((view.x * s) / (docW - vp.width)) * (track - length);
      horizontal = {
        x: pos,
        y: vp.height - SCROLLBAR_THICKNESS - 2,
        width: length,
        height: SCROLLBAR_THICKNESS,
      };
    }
    return { vertical, horizontal };
  }

  private pushPointer(now: number): void {
    const wait = 33 - (now - this.lastPointerPush);
    if (wait <= 0) {
      this.writePointer(now);
      return;
    }
    // 停下来以后可能再没有下一帧：过一会儿补一次，状态栏和信息面板才不会停在上一个位置
    this.pointerTimer ??= setTimeout(
      () => {
        this.pointerTimer = null;
        this.writePointer(performance.now());
      },
      Math.min(wait, 33),
    );
  }

  private writePointer(now: number): void {
    this.lastPointerPush = now;
    const state = this.store.getState();
    if (state.activeDocumentId !== this.documentId) return;
    if (!this.hoverScreen) {
      state.setPointer(null);
      return;
    }
    const doc = screenToDoc(this.view, this.hoverScreen);
    const hit = this.layout.pageAtPoint(doc);
    if (hit) {
      state.setPointer({ page: hit.index, x: hit.local.x, y: hit.local.y });
    } else {
      // 页外：相对当前页左上角
      const page = this.currentPage ?? 0;
      const rect = this.layout.pageRect(page);
      state.setPointer({ page, x: doc.x - rect.x, y: doc.y - rect.y });
    }
  }

  private updateCurrentPage(): void {
    if (this.layout.pageCount === 0) return;
    const view = this.view;
    const yMax = view.y + this.viewport.height / cssPxPerPt(view.zoom);
    const page = this.layout.dominantPage(view.y, yMax);
    const doc = this.document;
    if (!doc) return;
    // 和画布上一帧看到的比：缩略图、条码问题清单那样先改了当前页再滚过去的，也算翻页
    const turned = page !== this.seenPage;
    this.seenPage = page;
    if (doc.currentPage !== page) this.store.getState().setCurrentPage(this.documentId, page);
    if (turned || this.pagesAdded) this.dropUnseenPageSelection();
    this.pagesAdded = false;
  }

  /**
   * 页面面板里只选着一页、那一页在视口里已经一点都看不见了，就清掉（回到“没选过就是当前页”）：不然翻到别处以后
   * “页面”菜单改的是看不见的页。选了两页以上的不动；只改选中、没翻页的（缩略图上右键、拖动）也不动。
   */
  private dropUnseenPageSelection(): void {
    const selected = this.document?.pageSelection;
    const viewport = this.viewport;
    if (selected?.length !== 1 || viewport.width <= 0 || viewport.height <= 0) return;
    const view = this.view;
    const scale = cssPxPerPt(view.zoom);
    const page = this.layout.pageRect(selected[0]!);
    const seen =
      page.x < view.x + viewport.width / scale &&
      page.x + page.width > view.x &&
      page.y < view.y + viewport.height / scale &&
      page.y + page.height > view.y;
    if (!seen) this.store.getState().setPageSelection(this.documentId, []);
  }

  // ---------- 事件 ----------

  private attachEvents(): void {
    const el = this.overlayCanvas;
    el.addEventListener('pointerdown', this.onPointerDown);
    el.addEventListener('pointermove', this.onPointerMove);
    el.addEventListener('pointerup', this.onPointerUp);
    el.addEventListener('pointercancel', this.onPointerUp);
    el.addEventListener('pointerleave', this.onPointerLeave);
    el.addEventListener('wheel', this.onWheel, { passive: false });
    el.addEventListener('contextmenu', this.onContextMenu);
    el.addEventListener('dblclick', this.onDoubleClick);
    el.addEventListener('dragover', this.onDragOver);
    el.addEventListener('dragleave', this.onDragLeave);
    el.addEventListener('drop', this.onDrop);
  }

  private detachEvents(): void {
    const el = this.overlayCanvas;
    el.removeEventListener('pointerdown', this.onPointerDown);
    el.removeEventListener('pointermove', this.onPointerMove);
    el.removeEventListener('pointerup', this.onPointerUp);
    el.removeEventListener('pointercancel', this.onPointerUp);
    el.removeEventListener('pointerleave', this.onPointerLeave);
    el.removeEventListener('wheel', this.onWheel);
    el.removeEventListener('contextmenu', this.onContextMenu);
    el.removeEventListener('dblclick', this.onDoubleClick);
    el.removeEventListener('dragover', this.onDragOver);
    el.removeEventListener('dragleave', this.onDragLeave);
    el.removeEventListener('drop', this.onDrop);
  }

  private screenPoint(event: MouseEvent): Point {
    const rect = this.overlayCanvas.getBoundingClientRect();
    const offset = this.rulerOffset;
    return { x: event.clientX - rect.left - offset, y: event.clientY - rect.top - offset };
  }

  private toolEvent(type: ToolPointerEvent['type'], event: PointerEvent): ToolPointerEvent {
    const screen = this.screenPoint(event);
    return {
      type,
      screen,
      doc: screenToDoc(this.view, screen),
      button: event.button,
      shift: event.shiftKey,
      alt: event.altKey,
      ctrl: event.ctrlKey || event.metaKey,
    };
  }

  private readonly onPointerDown = (event: PointerEvent): void => {
    this.commitOnly = event === this.committingDown;
    this.committingDown = null;
    this.fieldPress = null;
    if (!this.document) return;
    this.store.getState().activateDocument(this.documentId);
    // 点了画布就是去做别的了：还没办成的“把光标放进格子”作废
    this.store.getState().clearFillRequest();
    // 下面的 preventDefault 会让焦点留在原处：属性面板的输入框还拿着焦点的话，方向键、Delete 都到不了画布。
    // 点画布就是离开输入框，输入框按失焦处理（改了的参数这时生效）。
    const focused = document.activeElement;
    if (focused instanceof HTMLElement && isTextInputTarget(focused)) focused.blur();
    // 别处（状态栏、面板里）拖选着的字也取消：接着按 Ctrl+C 复制的该是画布上的对象
    window.getSelection()?.removeAllRanges();
    const screen = this.screenPoint(event);
    if (onRuler(screen)) {
      // 标尺区域：左键往页面里拖是新建一条参考线
      const axis = event.button === 0 ? rulerAxis(screen) : null;
      if (axis) this.beginGuideDrag(event, screen, axis, null);
      return;
    }
    // 变换中左键是抓变换框，不交给选择工具；中键、空格临时换成抓手照常
    if (this.transformSession && this.tools.effective === 'select' && event.button === 0) {
      this.overlayCanvas.setPointerCapture(event.pointerId);
      this.hoverScreen = screen;
      this.ctrlHeld = event.ctrlKey || event.metaKey;
      this.pointerDown = true;
      this.dispatchTransform(this.toolEvent('pointerdown', event));
      event.preventDefault();
      return;
    }
    const placing = this.store.getState().placing;
    if (placing && event.button === 0) {
      // 在组件面板里点过组件：这一下是放组件，不交给工具
      const noSnap = event.ctrlKey || event.metaKey;
      if (this.placeComponent(placing, screen, noSnap)) this.store.getState().setPlacing(null);
      event.preventDefault();
      return;
    }
    if (event.button === 0 && this.ordering) {
      // “显示填写顺序”开着时左键只编号，不选中、不移动
      this.orderClick(screen);
      event.preventDefault();
      return;
    }
    // 选择工具按在参考线上：拖着挪（点在选区的控制点上时先算控制点）
    if (event.button === 0 && this.tools.effective === 'select' && this.grabGuide(event, screen)) {
      return;
    }
    this.overlayCanvas.setPointerCapture(event.pointerId);
    this.hoverScreen = screen;
    this.pointerDown = true;
    const modified = event.shiftKey || event.altKey || event.ctrlKey || event.metaKey;
    if (event.button === 0 && !modified && this.tools.effective === 'select') {
      this.fieldPress = screen;
    }
    this.applyEffects(
      this.tools.dispatch(this.toolEvent('pointerdown', event), this.toolContext()),
    );
    this.updateCursor();
    this.invalidate();
    event.preventDefault();
  };

  private readonly onPointerMove = (event: PointerEvent): void => {
    if (!this.document) return;
    this.hoverScreen = this.screenPoint(event);
    this.ctrlHeld = event.ctrlKey || event.metaKey;
    if (this.guideDrag) {
      this.updateGuideDrag(this.hoverScreen, this.ctrlHeld);
      return;
    }
    if (this.transformSession && this.tools.effective === 'select') {
      this.dispatchTransform(this.toolEvent('pointermove', event));
      return;
    }
    this.applyEffects(
      this.tools.dispatch(this.toolEvent('pointermove', event), this.toolContext()),
    );
    this.updateCursor();
    this.invalidate();
  };

  private readonly onPointerUp = (event: PointerEvent): void => {
    if (!this.document) return;
    if (this.overlayCanvas.hasPointerCapture(event.pointerId)) {
      this.overlayCanvas.releasePointerCapture(event.pointerId);
    }
    this.pointerDown = false;
    if (this.guideDrag) {
      this.endGuideDrag(event);
      this.stats.breakSequence();
      return;
    }
    const type = event.type === 'pointercancel' ? 'pointercancel' : 'pointerup';
    if (this.transformState.kind !== 'idle') {
      this.dispatchTransform(this.toolEvent(type, event));
      this.stats.breakSequence();
      return;
    }
    this.applyEffects(this.tools.dispatch(this.toolEvent(type, event), this.toolContext()));
    if (this.fieldPress && type === 'pointerup') {
      this.requestFieldInput(this.fieldPress, this.screenPoint(event));
    }
    this.fieldPress = null;
    this.commitOnly = false;
    this.stats.breakSequence();
    this.updateCursor();
    this.invalidate();
  };

  private readonly onPointerLeave = (): void => {
    this.hoverScreen = null;
    this.invalidate();
  };

  private readonly onWheel = (event: WheelEvent): void => {
    if (!this.document) return;
    event.preventDefault();
    // 画布自己挪视图，没有浏览器的滚动事件，右键菜单收不到：滚轮一动在这里收起来
    this.store.getState().setCanvasMenu(null);
    const screen = this.screenPoint(event);
    const delta = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? event.deltaY * 16 : event.deltaY;
    if (event.ctrlKey || event.metaKey || event.altKey) {
      const factor = Math.exp(-delta * WHEEL_ZOOM_SENSITIVITY);
      this.zoomAtPoint(screen, this.view.zoom * factor);
    } else if (event.shiftKey) {
      this.panBy(-delta, 0);
    } else {
      const dx = event.deltaMode === WheelEvent.DOM_DELTA_LINE ? event.deltaX * 16 : event.deltaX;
      this.panBy(-dx, -delta);
    }
    this.hoverScreen = screen;
    this.invalidate();
  };

  /**
   * 画布上的右键菜单（《交互设计》7）：选择工具点在对象上时开。点在没选中的对象上先改选它，点在选中的对象上选区
   * 不变；点在空白处、别的工具、正在放组件或编号填写顺序时什么也不弹。菜单由外壳画，这里只记开在哪里。
   */
  private readonly onContextMenu = (event: MouseEvent): void => {
    event.preventDefault();
    const doc = this.document;
    // 变换中不开右键菜单：里面的命令这时都做不了
    if (!doc || this.tools.effective !== 'select' || this.ordering || this.textEdit) return;
    if (this.transforming || this.guideDrag) return;
    const state = this.store.getState();
    if (state.placing) return;
    const screen = this.screenPoint(event);
    if (screen.x < 0 || screen.y < 0) return;
    const hit = this.layout.pageAtPoint(screenToDoc(this.view, screen));
    const page = hit ? this.toolPages()[hit.index] : undefined;
    const under =
      hit && page
        ? linearHitTester.objectsAtPoint(page, hit.local, 3 / cssPxPerPt(this.view.zoom))
        : [];
    // 光标下已经有选中的就不动选区（可能是从清单、图层面板里挑的、压在下面的那个）；没有就选最上面能选的
    let blank = !under.some((object) => doc.selection.includes(object.id));
    const top = blank ? this.hitAt(screen) : null;
    if (top) {
      state.setSelection(this.documentId, this.units([top]));
      blank = false;
    }
    state.setCanvasMenu({
      documentId: this.documentId,
      x: event.clientX,
      y: event.clientY,
      objects: under.map((object) => object.id),
      blank,
      ...(hit ? { at: { page: hit.index, point: hit.local } } : {}),
    });
  };

  private readonly onDoubleClick = (event: MouseEvent): void => {
    // 抓手工具双击：适合页面（Photoshop 习惯）
    if (this.tools.effective === 'hand') {
      this.fitPage();
      return;
    }
    const session = this.transformSession;
    if (session && this.tools.effective === 'select') {
      // 变换中双击框里：确定（框中间是参考点，也算框里）
      const view = this.view;
      const hit = hitFrame(session, (p) => docToScreen(view, p), this.screenPoint(event));
      if (event.button === 0 && (hit.kind === 'inside' || hit.kind === 'pivot')) {
        this.commitTransform();
      }
      return;
    }
    if (
      this.tools.effective !== 'select' ||
      this.ordering ||
      event.button !== 0 ||
      event.shiftKey ||
      event.altKey ||
      event.ctrlKey ||
      event.metaKey ||
      this.store.getState().placing
    ) {
      return;
    }
    const screen = this.screenPoint(event);
    if (screen.x < 0 || screen.y < 0) return;
    // 双击参考线：输入位置
    const guide = this.guideAt(screen);
    if (guide) {
      const page = this.document!.snapshot.pages[guide.page]!;
      this.store.getState().setGuideDialog({
        documentId: this.documentId,
        pageKey: guideKey(page),
        guideId: guide.guide.id,
      });
      return;
    }
    const id = this.hitAt(screen);
    const target = id ? this.objectById(id) : undefined;
    // 编组：一层一层进去，到最里面才是改字、拆内容组
    if (!target || this.enterGroup(target)) return;
    if (target.object.type === 'form') this.explodeAt(target);
    else this.beginTextEdit(target, screen);
  };

  /** 双击组里的对象：进到它在当前这一层里的那一组，选中里面一层的单位。它不在组里时返回 false。 */
  private enterGroup(target: ObjectRef): boolean {
    const doc = this.document;
    const page = doc?.snapshot.pages[target.page];
    const group = page && unitGroup(target.object, target.page, doc.groupScope);
    if (!group) return false;
    const groups = target.object.groups!;
    const depth = groups.findIndex((each) => each.id === group.id);
    const scope = { page: target.page, ids: groups.slice(0, depth + 1).map((each) => each.id) };
    const state = this.store.getState();
    state.setGroupScope(this.documentId, scope);
    state.setSelection(this.documentId, unitIds(page, target.object, scope));
    this.updateCursor();
    this.invalidate();
    return true;
  }

  /** 改一个组里的对象之前进到它所在的最里面一层：改的时候只选它一个。 */
  private enterAllGroups(target: ObjectRef): void {
    const groups = target.object.groups;
    if (!groups) return;
    this.store.getState().setGroupScope(this.documentId, {
      page: target.page,
      ids: groups.map((each) => each.id),
    });
  }

  /**
   * 就地修改一段已有的文字：普通文字开单行的输入框，“文本”组件开多行的文本框，别的什么也不做。
   * `screen` 是点下去的位置（画布内的 CSS 像素），整行改字时光标放在点到的字旁边；不知道时放在这段文字的末尾。
   */
  private beginTextEdit(target: ObjectRef, screen?: Point): void {
    const { object } = target;
    const plain = object.type === 'text';
    if (!plain && !(object.type === 'component' && object.component?.kind === 'text')) return;
    // 更新版本的软件做的“文本”组件改不了内容；所在的页本身不让改的下面说页的原因
    const outdated = tooNewReason(object);
    if (outdated !== null && !isFrozenByPage(this.document?.snapshot.pages[target.page], object)) {
      this.store.getState().setStatusMessage(outdated, 'warning');
      return;
    }
    // 改不了的页上原有的：说原因。整份文档不许修改：弹权限密码框，输对了接着改这一个
    const again = () => {
      const now = this.objectById(object.id);
      if (now && !this.disposed) this.beginTextEdit(now, screen);
    };
    if (!mayEditObject(this.store, this.documentId, target, t.canvas.textOverlayOnly, again)) {
      return;
    }
    if (plain) void this.openTextEdit(target, screen);
    else this.openComponentEdit(target);
  }

  /**
   * 双击内容组：拆开它（引擎改不了内容组里面的对象，只能拆开）。只能添加内容的页上原有的内容组不能拆，状态栏
   * 说一声，和双击文字一样（连添加都不行的页说引擎的原因）；整份文档不许修改时弹权限密码框。别的拆不了的
   * （识别出来的文字层、没有修改入口的模拟文档）什么也不做。
   */
  private explodeAt(target: ObjectRef): void {
    if (!this.document || !this.editor?.explodeForm || target.object.ocrText) return;
    const { id } = target.object;
    const explode = () => {
      if (this.disposed) return;
      this.commitTextEdit();
      explodeForm(this.store, this.documentId, id, this.editor);
    };
    if (mayEditObject(this.store, this.documentId, target, t.form.overlayOnly, explode)) explode();
  }

  /** 正在编辑的那个输入框（单行是 `<input>`，多行是 `<textarea>`）；单行的文字详情还没回来时是 undefined。 */
  private editElement(edit: InlineTextEdit): HTMLElement | undefined {
    return edit.kind === 'line' ? edit.field?.input : edit.field.element;
  }

  /**
   * 编辑框开着时点到它外面：把写的字交掉。文字详情回来前点到别处，也要取消这次编辑，避免迟到的输入框抢走焦点。
   * 点在选项栏的字号框上不算外面（改字号时编辑框要留着）。
   */
  private readonly onTextEditOutside = (event: PointerEvent): void => {
    const edit = this.textEdit;
    if (!edit || event.target === this.editElement(edit)) return;
    if (event.target instanceof Element && event.target.closest('[data-keeps-text-edit]')) return;
    if (edit.kind === 'line') this.commitTextEdit();
    else this.submitBox(edit, false);
    const onCanvas = event.target === this.overlayCanvas;
    const stillOpen = this.textEdit;
    if (stillOpen) {
      // 多行框里的内容没通过检查，框标了红留着：这一下不交给工具，不然选区一变框就被关掉、字就没了
      if (onCanvas) {
        event.stopPropagation();
        event.preventDefault();
      }
      this.focusTextEdit();
    } else if (onCanvas && this.tools.effective === 'text') {
      // 文字工具：点到外面只是把写的字交掉，这一下不再新建下一段；拖出框的话照样建下一个框（一格接一格地画）
      if (event.button === 0 && !this.store.getState().placing) {
        this.committingDown = event;
      } else {
        event.stopPropagation();
        event.preventDefault();
      }
    }
  };

  /**
   * 就地改一段已有的文字。编辑框盖住的是整行：先向引擎问这一行（`text.line`），框里是整行的字，光标放在点到的字旁边，
   * 提交时按整行改（没动的对象不动，后面的跟着平移，缺的字只换缺的那几个字的字体，做完选中这一行的全部对象）。
   * 问不到行（模拟文档、老引擎）、行里有锁定或隐藏的对象时，退回只改点到的这一个对象。
   * 等引擎回话的时候画面不动、不抢焦点；这时点到别处就取消这次编辑。
   */
  private async openTextEdit(target: ObjectRef, screen?: Point): Promise<void> {
    const doc = this.document;
    if (!doc) return;
    this.closeTextEdit();
    const state = this.store.getState();

    const object = target.object;
    this.enterAllGroups(target);
    state.setSelection(this.documentId, [object.id]);
    const edit: LineTextEdit = {
      kind: 'line',
      target,
      version: doc.snapshot.version,
      rect: target.docRect,
    };
    this.textEdit = edit;
    document.addEventListener('pointerdown', this.onTextEditOutside, true);

    const mock = object.appearance;
    let info: TextInfo | null;
    let line: TextLineInfo | null = null;
    if (this.editor) {
      [info, line] = await Promise.all([
        this.editor.readText(object.id).catch(() => null),
        // 问不到这一行（引擎不认、出错）就只改这一个对象
        this.editor.readTextLine?.(object.id).catch(() => null) ?? null,
      ]);
    } else {
      info =
        mock?.kind === 'text'
          ? { content: mock.text, font: '', size: mock.fontSize, editable: true }
          : null;
    }
    if (this.textEdit !== edit) return;
    if (!info?.editable || /[\r\n]/.test(info.content)) {
      this.closeTextEdit();
      state.setStatusMessage(
        info?.editable
          ? t.canvas.textSingleLine
          : info?.reason || line?.blocked || t.properties.textUnreadable,
        'warning',
      );
      return;
    }
    const whole = line && !/[\r\n]/.test(line.text) && this.lineEditable(line) ? line : null;
    if (whole?.bounds) {
      const origin = this.layout.pageRect(target.page);
      edit.rect = translateRect(whole.bounds, origin.x, origin.y);
    }
    const original = whole ? whole.text : info.content;

    const input = document.createElement('input');
    input.type = 'text';
    input.className = 'mg-canvas-text-edit';
    input.setAttribute('aria-label', t.canvas.editText);
    input.spellcheck = false;
    input.value = original;
    if (info.font) {
      input.style.fontFamily = JSON.stringify(info.font) + ', sans-serif';
      this.loadLineFont(edit, input, info.font);
    }
    edit.field = { input, fontSize: info.size };

    const submit = (leaving: boolean) => {
      if (this.textEdit !== edit) return;
      const value = input.value;
      const error = !value
        ? t.properties.textEmpty
        : /\p{Cc}/u.test(value)
          ? t.canvas.textSingleLine
          : null;
      if (error && value !== original) {
        state.setStatusMessage(error, 'warning');
        input.setAttribute('aria-invalid', 'true');
        if (!leaving) return;
      }
      this.closeTextEdit();
      if (error || value === original) return;
      if (!this.editor) state.setText(this.documentId, object.id, value);
      else if (whole) this.editor.setText(object.id, value, { scope: 'line' });
      else this.editor.setText(object.id, value);
    };

    let composing = false;
    input.addEventListener('compositionstart', () => (composing = true));
    input.addEventListener('compositionend', () => (composing = false));
    input.addEventListener('input', () => input.removeAttribute('aria-invalid'));
    this.guardTextCopy((type, guard) => input.addEventListener(type, guard));
    input.addEventListener('keydown', (event) => {
      if (composing || event.isComposing) return;
      if (event.key === 'Escape' || event.key === 'Enter') {
        event.preventDefault();
        if (event.key === 'Escape') this.closeTextEdit();
        else submit(false);
      }
    });
    input.addEventListener('blur', () => submit(true));
    this.container.append(input);
    const editor = this.editor;
    if (editor?.checkText) {
      const scope = whole ? 'line' : 'object';
      edit.check = new TextCheckHint(this.container, input, original, (text) =>
        editor.checkText!(object.id, text, scope),
      );
    }
    this.positionTextEdit();
    input.focus({ preventScroll: true });
    if (whole) {
      // 整行的字：不全选（一敲就把整行换掉），光标放在点到的字旁边。被剪切着的对象 `bbox` 只是露出来的那一段，
      // 按它估不出点在第几个字上，放在这个对象末尾
      const offset = caretOffset(
        whole,
        { id: object.id, bbox: object.bbox },
        screen && !object.clipped ? this.pagePoint(screen, target.page) : null,
      );
      input.setSelectionRange(offset, offset);
    } else {
      input.select();
    }
  }

  /**
   * 原有文字用的是内置字体（系统里没装，浏览器按名字找不到）：装进页面以后单行框换上它，PDF 里是粗体的用粗体
   * 文件。只改框的样式，框里的字、光标和正在选字的输入法都不动。
   */
  private loadLineFont(edit: LineTextEdit, input: HTMLInputElement, name: string): void {
    void this.editor?.useBuiltinFont?.(name, false).then((font) => {
      if (!font || this.textEdit !== edit) return;
      input.style.fontFamily = JSON.stringify(font.family) + ', sans-serif';
      input.style.fontWeight = font.weight;
      this.positionTextEdit();
    });
  }

  /** 引擎说的这一行能不能整行改：行里的对象都在页面上、没有锁定、没有隐藏（见 {@link lineIsEditable}）。 */
  private lineEditable(line: TextLineInfo): boolean {
    const doc = this.document;
    if (!doc) return false;
    const blocked = new Set([...(doc.hidden ?? []), ...(doc.locked ?? [])]);
    return lineIsEditable(line, (id) => this.objectById(id)?.object, blocked);
  }

  /** 屏幕上的一点（画布内的 CSS 像素）在第 `page` 页上的位置（页面坐标，pt）。 */
  private pagePoint(screen: Point, page: number): Point {
    const doc = screenToDoc(this.view, screen);
    const origin = this.layout.pageRect(page);
    return { x: doc.x - origin.x, y: doc.y - origin.y };
  }

  private positionTextEdit(): void {
    const edit = this.textEdit;
    if (!edit) return;
    if (edit.kind !== 'line') {
      this.layoutBox(edit);
      return;
    }
    if (!edit.field) return;
    const { input, fontSize } = edit.field;
    const rect = docRectToScreen(this.view, edit.rect);
    const font = Math.max(11, fontSize * cssPxPerPt(this.view.zoom));
    const height = Math.max(rect.height, font * 1.2) + 4;
    const left = rect.x + this.rulerOffset - 4;
    // 外框贴着墨迹，框里的字从笔尖起排：首尾两个字的空边和行尾的光标另留三成字号，不然最后一个字被切掉一点
    const room = 8 + font * 0.3;
    const width = Math.min(Math.max(64, rect.width + room), this.containerSize.width - left);
    input.style.left = left + 'px';
    input.style.top = rect.y + this.rulerOffset + (rect.height - height) / 2 + 'px';
    input.style.width = Math.max(0, width) + 'px';
    input.style.height = height + 'px';
    input.style.fontSize = font + 'px';
    edit.check?.place(this.containerSize);
  }

  private closeTextEdit(): void {
    const edit = this.textEdit;
    if (!edit) return;
    this.textEdit = null;
    document.removeEventListener('pointerdown', this.onTextEditOutside, true);
    if (edit.kind === 'line') {
      edit.check?.destroy();
      edit.field?.input.remove();
    } else edit.field.destroy();
  }

  // ---------- 多行编辑框：文字工具新建文字、改“文本”组件 ----------

  /**
   * 文字工具点在空白处：在这一页的 `at`（页面坐标，pt）开一个空的多行编辑框，第一行的竖直中线和左边缘就在这个点上；
   * 拖出框（给了 `box`）时 `at` 是框的左上角，编辑框和框一样宽、自动换行。样式是新建文字现在用的样式（选项栏、
   * 字符面板、段落面板里定的）；写完提交时才在引擎里建一个“文本”组件。
   */
  private openNewText(page: number, at: Point, box?: Size): void {
    const doc = this.document;
    if (!doc || page >= this.layout.pageCount) return;
    this.closeTextEdit();
    this.startBoxEdit({
      kind: 'new',
      version: doc.snapshot.version,
      target: null,
      page,
      anchor: at,
      anchorAt: box ? 'box' : 'middle',
      box: box ?? null,
      style: newTextStyle(this.store.getState()),
      original: '',
      values: null,
      field: new TextBoxField(this.container, t.canvas.newText, '', box !== undefined),
    });
  }

  /**
   * 引擎没收新建的文字（比如选的字体系统里没有）：状态栏说原因，把编辑框原样再打开、标红，字不丢，
   * 用户可以换个字体或者改了字再交。这时用户已经去做别的了（开了别的编辑框、换了工具或文档、那一页没了）就只在
   * 状态栏说。
   */
  private reopenNewText(failed: BoxTextEdit, content: string, message: string): void {
    const state = this.store.getState();
    state.setStatusMessage(message, 'warning');
    const doc = this.document;
    if (
      this.disposed ||
      this.textEdit ||
      !doc ||
      state.activeDocumentId !== this.documentId ||
      state.activeTool !== 'text' ||
      failed.page >= this.layout.pageCount
    ) {
      return;
    }
    const field = new TextBoxField(this.container, t.canvas.newText, content, failed.box !== null);
    this.startBoxEdit({
      ...failed,
      version: doc.snapshot.version,
      // 这一段时间里新建文字的样式可能又改过：框跟着现在的
      style: newTextStyle(state),
      field,
    });
    field.element.setAttribute('aria-invalid', 'true');
    field.element.title = message;
  }

  /**
   * 就地修改“文本”组件：多行编辑框盖在原来的字上，内容、字号、行距、对齐都按组件现在的参数
   * （引擎已经把缩放折进了字号）。有框的文本：编辑框和框一样宽、自动换行，字号用框里实际用的（缩小过的、
   * 放大过的）。只能叠加内容的页上，原有的组件不能改，新加的可以。
   */
  private openComponentEdit(target: ObjectRef): void {
    const doc = this.document;
    const component = target.object.component;
    if (!doc || component?.kind !== 'text') return;
    this.closeTextEdit();
    const state = this.store.getState();
    this.enterAllGroups(target);
    state.setSelection(this.documentId, [target.object.id]);
    const { values } = component;
    const settings = boxSettings(values);
    const written = textStyleOf(values);
    // 有框的：字号用框里实际用的（缩小过的、放大过的）；缩进是长度，缩小字号时不缩，整个放大时跟着放大
    const style = settings
      ? {
          ...written,
          size: (component.box?.size ?? written.size) * (component.box?.scale ?? 1),
          indent: written.indent * (component.box?.scale ?? 1),
        }
      : written;
    const original = values.content.replace(/\r\n?/g, '\n');
    const bbox = target.object.bbox;
    this.startBoxEdit({
      kind: 'component',
      version: doc.snapshot.version,
      target,
      page: target.page,
      // 有框的：框的左上角；没框的：框盖在原来的字上，第一行的基线在组件框顶往下“框顶到基线”那么远。没框的
      // 外框是字的墨迹，首行缩进时每一行都缩进了，往左让回去
      anchor: settings
        ? { x: bbox.x, y: bbox.y }
        : { x: bbox.x - style.indent, y: bbox.y + engineAscentEm(original) * style.size },
      anchorAt: settings ? 'box' : 'baseline',
      box: settings ? { width: bbox.width, height: settings.height > 0 ? bbox.height : 0 } : null,
      style,
      original,
      values,
      field: new TextBoxField(
        this.container,
        t.canvas.editComponentText,
        original,
        settings !== null,
      ),
    });
  }

  /** 登记一个多行编辑框：接上键盘和失焦的处理，量好大小、放到位置，聚焦。 */
  private startBoxEdit(edit: BoxTextEdit): void {
    this.textEdit = edit;
    document.addEventListener('pointerdown', this.onTextEditOutside, true);
    // 监听都挂在 `field` 上：有框又有首行缩进时编辑框换成另一种元素，监听跟着挂过去
    const { field } = edit;
    // 新建的字是用户自己写的，随便复制；改已有的组件时照文档的权限
    if (edit.kind === 'component') {
      this.guardTextCopy((type, guard) => field.listen(type, guard));
    }
    let composing = false;
    field.listen('compositionstart', () => (composing = true));
    field.listen('compositionend', () => (composing = false));
    field.listen('input', () => {
      field.element.removeAttribute('aria-invalid');
      field.element.removeAttribute('title');
      this.layoutBox(edit);
    });
    field.listen('keydown', (event) => {
      // 输入法选字时的回车、Esc 是输入法的：不提交，也不放弃
      if (composing || event.isComposing) return;
      if (event.key === 'Escape') {
        event.preventDefault();
        this.closeTextEdit();
      } else if (event.key === 'Enter' && (event.ctrlKey || event.metaKey)) {
        event.preventDefault();
        this.submitBox(edit, false);
      }
    });
    field.listen('blur', (event) => {
      // 焦点去了选项栏的字号框：编辑框留着
      const to = event.relatedTarget;
      if (to instanceof Element && to.closest('[data-keeps-text-edit]')) return;
      this.submitBox(edit, false);
    });
    this.layoutBox(edit);
    field.focus();
    this.loadBoxFont(edit);
  }

  /**
   * 框里选的是内置字体：文件还没到时先用后备字体显示，装进页面以后按真的字体重新量基线、定框的大小和位置。只改
   * 样式和位置，框里的字、光标和正在选字的输入法都不动。
   */
  private loadBoxFont(edit: BoxTextEdit): void {
    const { font, bold } = edit.style;
    if (font === '') return;
    void this.editor?.useBuiltinFont?.(font, bold).then((used) => {
      if (!used || this.textEdit !== edit) return;
      edit.field.fontsChanged();
      this.layoutBox(edit);
    });
  }

  /** 编辑框里是页面上原有的字：文档不许复制时，在框里复制、剪切也拦下。`listen` 给编辑框挂监听。 */
  private guardTextCopy(
    listen: (type: 'copy' | 'cut', guard: (event: Event) => void) => void,
  ): void {
    const guard = (event: Event) => guardNativeCopy(this.store, this.documentId, event);
    listen('copy', guard);
    listen('cut', guard);
  }

  /** 第一行的锚点现在在屏幕上哪里（画布内的 CSS 像素）。 */
  private boxAnchorScreen(edit: BoxTextEdit): Point {
    const origin = this.layout.pageRect(edit.page);
    return docToScreen(this.view, { x: origin.x + edit.anchor.x, y: origin.y + edit.anchor.y });
  }

  /**
   * 编辑框里文字区的顶在屏幕上哪里（y）。新建文字：第一行的竖直中线在锚点上；改组件：第一行的基线在锚点上；
   * 有框的文本：锚点是框顶，第一行基线在框顶往下“框顶到基线”那么远（按现在写的内容算，和引擎一样）。
   * 对齐到设备像素：浏览器画出来的基线落在整数像素上，按对齐了的位置算，建出来的文字才不会差半个像素。
   */
  private boxContentTop(edit: BoxTextEdit): number {
    const y = this.boxAnchorScreen(edit).y;
    const { size, lineHeight } = edit.style;
    const fontPx = size * cssPxPerPt(this.view.zoom);
    let raw: number;
    if (edit.anchorAt === 'middle') raw = y - (fontPx * lineHeight) / 2;
    else {
      const ascent = edit.anchorAt === 'box' ? engineAscentEm(edit.field.value) * fontPx : 0;
      raw = y + ascent - edit.field.baselineOffset;
    }
    return Math.round(raw * this.dpr) / this.dpr;
  }

  /** 按现在的缩放、滚动、样式和内容，摆好多行编辑框：字体、字号、大小、位置。 */
  private layoutBox(edit: BoxTextEdit): void {
    if (edit.page >= this.layout.pageCount) return;
    const scale = cssPxPerPt(this.view.zoom);
    const { font, bold, italic, size, color, align, lineHeight, tracking, indent } = edit.style;
    const fontPx = size * scale;
    // 框比缩进窄时缩进按框宽减一个字算（和引擎一样）
    const indentPx = edit.box
      ? Math.min(indent * scale, Math.max(0, edit.box.width * scale - fontPx))
      : indent * scale;
    edit.field.setFormat({
      fontPx,
      linePx: fontPx * lineHeight,
      align,
      family: font,
      bold,
      italic,
      color,
      trackingPx: (tracking / 1000) * fontPx,
      indentPx,
    });
    const left = this.boxAnchorScreen(edit).x + this.rulerOffset - TEXT_BOX_INSET;
    const top = this.boxContentTop(edit);
    if (edit.box) {
      // 有框的：和框一样宽，至少盖住框（改组件时盖住原来的字）
      const cover = this.boxCover(edit, top, scale);
      const bottom = this.boxAnchorScreen(edit).y + edit.box.height * scale;
      edit.field.fitWrapped(edit.box.width * scale, Math.max(cover?.height ?? 0, bottom - top));
    } else {
      edit.field.fit(
        Math.max(64, this.containerSize.width - left),
        this.boxCover(edit, top, scale),
      );
    }
    edit.field.moveTo(left, top + this.rulerOffset - TEXT_BOX_BORDER);
  }

  /**
   * 改已有的“文本”组件时，框至少要盖住原来的外框：原来的字在编辑期间还画在下面，内容删短以后框缩得比它小，
   * 就会看见两层字。`contentTop` 是文字区顶（画布内的 CSS 像素）。新建文字下面没有东西，不用盖。
   */
  private boxCover(
    edit: BoxTextEdit,
    contentTop: number,
    scale: number,
  ): { width: number; height: number } | undefined {
    const bbox = edit.kind === 'component' ? edit.target?.object.bbox : undefined;
    if (!bbox) return undefined;
    const origin = this.layout.pageRect(edit.page);
    const bottom = docToScreen(this.view, { x: 0, y: origin.y + bbox.y + bbox.height }).y;
    return { width: bbox.width * scale, height: Math.max(0, bottom - contentTop) };
  }

  /**
   * 新建文字的“文本”组件放在哪里：框的左上角（页面坐标，pt）。组件的第一行基线要落在编辑框里第一行基线那里
   * （文字区顶往下 `baselineOffset`），框顶在基线之上 `engineAscentEm` 个字号；左边缘就是锚点的 x。
   */
  private boxPlacement(edit: BoxTextEdit, content: string): Point {
    // 拖出框建的：左上角就是框的左上角
    if (edit.box) return edit.anchor;
    const baselineScreen = this.boxContentTop(edit) + edit.field.baselineOffset;
    const baseline = screenToDoc(this.view, { x: 0, y: baselineScreen }).y;
    const origin = this.layout.pageRect(edit.page);
    return {
      x: edit.anchor.x,
      y: baseline - origin.y - engineAscentEm(content) * edit.style.size,
    };
  }

  /**
   * 提交多行编辑框里写的字。`leaving` 为真是不得不关了（换工具、换文档、打印……）：写得不对的丢掉，在状态栏说
   * 一声；否则写得不对的框标红留着，让用户接着改。返回框关了没有。
   */
  private submitBox(edit: BoxTextEdit, leaving: boolean): boolean {
    if (this.textEdit !== edit) return true;
    const state = this.store.getState();
    const value = edit.field.value;
    if (edit.kind === 'new') {
      // 没写什么（空的、只有空白）就什么也不建，也不报错；套打页上拖出的框照样建（空的格子）
      const content = value.trim() === '' ? '' : value.trimEnd();
      const page = this.document?.snapshot.pages[edit.page];
      const backdrop = page !== undefined && hasBackdrop(page);
      if (content === '' && !(edit.box && backdrop)) {
        this.closeTextEdit();
        return true;
      }
      const written = newTextValues(content, edit.style);
      const values: ComponentValues = edit.box
        ? {
            ...written,
            extra: {
              ...written.extra,
              boxWidth: roundBoxLength(edit.box.width),
              boxHeight: roundBoxLength(edit.box.height),
              // 套打的格子放不下时缩小字号
              ...(backdrop ? { overflow: 'shrink' } : {}),
            },
          }
        : written;
      const problem = checkComponent('text', { ...componentDefaults('text'), ...values });
      if (problem) return this.rejectBox(edit, problem.message, leaving);
      // 写的时候这一页才查出连添加都不行
      const blocked = addBlockedReason(this.document, edit.page);
      if (blocked !== null) return this.rejectBox(edit, blocked, leaving);
      const at = this.boxPlacement(edit, content);
      this.closeTextEdit();
      if (this.editor) {
        // 引擎不收（选的字体不能用）：框再打开、标红，字不丢
        this.editor.placeComponent(edit.page, 'text', at, values, {
          failed: (message) => this.reopenNewText(edit, content, message),
        });
      } else {
        state.placeComponent(this.documentId, edit.page, 'text', at, values);
      }
      this.invalidate();
      return true;
    }
    // 改“文本”组件：没改就不发命令；清空了、写得不对的不收
    if (value === edit.original) {
      this.closeTextEdit();
      return true;
    }
    const problem = checkComponent('text', {
      ...(edit.values ?? componentDefaults('text')),
      content: value,
    });
    if (problem) return this.rejectBox(edit, problem.message, leaving);
    const id = edit.target?.object.id;
    this.closeTextEdit();
    if (id === undefined) return true;
    if (this.editor) this.editor.updateComponent(id, { content: value });
    else state.updateComponent(this.documentId, id, { content: value });
    return true;
  }

  /** 多行编辑框里的内容不能收：状态栏、框的提示里说原因；不是非关不可的话，框标红留着。返回框关了没有。 */
  private rejectBox(edit: BoxTextEdit, message: string, leaving: boolean): boolean {
    this.store.getState().setStatusMessage(message, 'warning');
    if (leaving) {
      this.closeTextEdit();
      return true;
    }
    edit.field.element.setAttribute('aria-invalid', 'true');
    edit.field.element.title = message;
    return false;
  }

  /** 从组件面板拖过来的才接，别的（文件、文字）不接。拖到连添加都不行的页上时不让放，说原因。 */
  private readonly onDragOver = (event: DragEvent): void => {
    if (!this.document || !event.dataTransfer?.types.includes(COMPONENT_DRAG_TYPE)) return;
    event.preventDefault();
    const blocked = this.addBlockedAt(this.screenPoint(event));
    event.dataTransfer.dropEffect = blocked === null ? 'copy' : 'none';
    // 不让放就不会有 drop：拖到这样的页上时说一次
    if (blocked !== null && blocked !== this.dragRefused) {
      this.store.getState().setStatusMessage(blocked, 'warning');
    }
    this.dragRefused = blocked;
  };

  private readonly onDragLeave = (): void => {
    this.dragRefused = null;
  };

  /** 屏幕上这一点落在的页为什么不能往上加东西；能加、不在页上是 null。 */
  private addBlockedAt(screen: Point): string | null {
    const hit = this.layout.pageAtPoint(screenToDoc(this.view, screen));
    return hit ? addBlockedReason(this.document, hit.index) : null;
  }

  private readonly onDrop = (event: DragEvent): void => {
    this.dragRefused = null;
    const kind = event.dataTransfer?.getData(COMPONENT_DRAG_TYPE);
    const shape = SHAPE_KINDS.find((item) => item === kind);
    if (!this.document || !kind || (!shape && !isPlaceable(kind))) return;
    event.preventDefault();
    this.store.getState().activateDocument(this.documentId);
    const screen = this.screenPoint(event);
    if (screen.x < 0 || screen.y < 0) return;
    const noSnap = event.ctrlKey || event.metaKey;
    if (shape) this.placeShape(shape, screen, noSnap);
    else if (isPlaceable(kind)) this.placeComponent(kind, screen, noSnap);
    this.store.getState().setPlacing(null);
  };

  /**
   * 从组件面板拖过来的形状：默认尺寸，左上角（线的左端）放在这一点，开着吸附时整个外框吸过去。点在页面外面时什么
   * 也不做。
   */
  private placeShape(shape: ShapeKind, screen: Point, noSnap: boolean): void {
    const hit = this.layout.pageAtPoint(screenToDoc(this.view, screen));
    if (!hit || this.refuseAdd(hit.index)) return;
    let { from, to } = defaultShapeGeometry(shape, hit.local, this.layout.pageSize(hit.index));
    const snap = this.dropSnap(noSnap);
    if (snap) {
      const page = this.layout.pageRect(hit.index);
      const box = translateRect(rectFromPoints(from, to), page.x, page.y);
      const moved = snapMove(snap.targets(hit.index, []), box, 0, 0, snap);
      from = { x: from.x + moved.x, y: from.y + moved.y };
      to = { x: to.x + moved.x, y: to.y + moved.y };
    }
    this.insertShape(hit.index, shape, from, to);
    this.invalidate();
  }

  /**
   * 把组件的左上角放在屏幕上这一点。组件多大界面事先不知道，开着吸附时只吸落点。点在页面外面时什么也不做，返回
   * false。这一页连添加都不行时不放、放置状态留着（可以点别的页）；整份文档不许修改时弹权限密码框，输对了放在点的
   * 地方。
   */
  private placeComponent(placement: Placement, screen: Point, noSnap: boolean): boolean {
    const hit = this.layout.pageAtPoint(screenToDoc(this.view, screen));
    if (!hit) return false;
    let at = hit.local;
    const snap = this.dropSnap(noSnap);
    if (snap) {
      const page = this.layout.pageRect(hit.index);
      const point = { x: page.x + at.x, y: page.y + at.y };
      const snapped = snapPoint(snap.targets(hit.index, []), point, snap);
      at = { x: snapped.x - page.x, y: snapped.y - page.y };
    }
    const later = () => {
      if (!this.disposed && this.putComponent(placement, hit.index, at)) {
        this.store.getState().setPlacing(null);
      }
    };
    return (
      mayAddOnPage(this.store, this.documentId, hit.index, later) &&
      this.putComponent(placement, hit.index, at)
    );
  }

  /** 在第 `page` 页的 `at`（页面坐标）放下：组件，或者置入的图片（只放在选它时的那份文档里）。放了返回 true。 */
  private putComponent(placement: Placement, page: number, at: Point): boolean {
    if (typeof placement === 'string') {
      const placed = () => this.store.getState().noteComponentUsed(placement);
      if (this.editor) {
        this.editor.placeComponent(page, placement, at, undefined, undefined, placed);
      } else {
        this.store.getState().placeComponent(this.documentId, page, placement, at);
        placed();
      }
    } else {
      if (placement.documentId !== this.documentId || !this.editor?.placeImage) return false;
      const { file, kind } = placement;
      this.editor.placeImage(page, file, at, kind, () =>
        this.store.getState().noteComponentUsed(kind),
      );
    }
    this.invalidate();
    return true;
  }

  /** 这一页连添加都不行时在状态栏说原因，返回 true（调用的人不做）。 */
  private refuseAdd(page: number): boolean {
    const blocked = addBlockedReason(this.document, page);
    if (blocked === null) return false;
    this.store.getState().setStatusMessage(blocked, 'warning');
    return true;
  }

  private dropSnap(noSnap: boolean): SnapContext | null {
    const { viewAids } = this.store.getState();
    return viewAids.snap && !noSnap ? this.snapFor(viewAids.snapTo) : null;
  }

  // ---------- 吸附、参考线（《交互设计》2.2、8） ----------

  /** 按“吸附到”的几项组出吸附；参考线、网格没显示时不吸它们。能吸的东西到用的时候才算。 */
  private snapFor(to: SnapToggles): SnapContext {
    const doc = this.document;
    const { showGuides, showGrid, grid } = this.store.getState().viewAids;
    return snapContext({
      layout: this.layout,
      pages: this.toolPages(),
      zoom: this.view.zoom,
      to,
      ...(showGuides && doc?.guides ? { guides: doc.guides } : {}),
      ...(showGrid ? { grid } : {}),
      ...(doc?.groupScope ? { scope: doc.groupScope } : {}),
    });
  }

  /** 这一点抓得住哪一条参考线：看得见、没锁定，不在选区的控制点上。 */
  private guideAt(screen: Point): { readonly page: number; readonly guide: Guide } | null {
    const { viewAids, guidesLocked } = this.store.getState();
    const doc = this.document;
    if (!doc?.guides?.size || !viewAids.showGuides || guidesLocked) return null;
    const tolerance = GUIDE_GRAB_PX / cssPxPerPt(this.view.zoom);
    const point = screenToDoc(this.view, screen);
    const found = findGuide(this.layout, doc.snapshot.pages, doc.guides, point, tolerance);
    return found && !onSelectionHandle(this.toolContext(), screen) ? found : null;
  }

  private grabGuide(event: PointerEvent, screen: Point): boolean {
    const found = this.guideAt(screen);
    if (!found) return false;
    const page = this.document!.snapshot.pages[found.page]!;
    const from = { pageKey: guideKey(page), id: found.guide.id };
    this.beginGuideDrag(event, screen, found.guide.axis, from);
    return true;
  }

  private beginGuideDrag(
    event: PointerEvent,
    screen: Point,
    axis: GuideAxis,
    from: GuideDrag['from'],
  ): void {
    this.overlayCanvas.setPointerCapture(event.pointerId);
    this.hoverScreen = screen;
    this.pointerDown = true;
    this.guideDrag = {
      axis,
      from,
      startScreen: screen,
      moved: false,
      at: null,
      targets: new Map(),
    };
    this.updateCursor();
    this.invalidate();
    event.preventDefault();
  }

  /** 拖着的参考线挪到指针这里；`noSnap` 是按着 Ctrl。在标尺上、页外时没有落点。 */
  private updateGuideDrag(screen: Point, noSnap: boolean): void {
    const drag = this.guideDrag;
    if (!drag) return;
    const { viewAids, toolOptions } = this.store.getState();
    if (!drag.moved && distance(drag.startScreen, screen) < toolOptions.dragThreshold) return;
    drag.moved = true;
    const snap =
      viewAids.snap && !noSnap
        ? this.snapFor({ ...viewAids.snapTo, guides: false, grid: false })
        : null;
    drag.at = onRuler(screen)
      ? null
      : placeGuide(this.layout, drag.axis, screenToDoc(this.view, screen), snap, drag.targets);
    this.updateCursor();
    this.invalidate();
  }

  private endGuideDrag(event: PointerEvent): void {
    const screen = this.screenPoint(event);
    const cancelled = event.type === 'pointercancel';
    if (!cancelled) this.updateGuideDrag(screen, event.ctrlKey || event.metaKey);
    const drag = this.guideDrag;
    this.guideDrag = null;
    if (drag?.moved && !cancelled) this.dropGuide(drag, screen);
    this.updateCursor();
    this.invalidate();
  }

  /** 放下：标尺上是删掉（从标尺拖出来又拖回去就是不建），页上是挪过去、新建，页外的空白处什么也不变。 */
  private dropGuide(drag: GuideDrag, screen: Point): void {
    const state = this.store.getState();
    const target = drag.at ? this.document?.snapshot.pages[drag.at.page] : undefined;
    if (drag.from && onRuler(screen)) {
      state.removeGuide(this.documentId, drag.from.pageKey, drag.from.id);
    } else if (drag.at && target) {
      const key = guideKey(target);
      if (drag.from) {
        const { pageKey, id } = drag.from;
        state.moveGuide(this.documentId, pageKey, id, key, drag.at.position);
      } else {
        state.addGuide(this.documentId, key, drag.axis, drag.at.position);
      }
    }
  }

  private cancelGuideDrag(): void {
    if (!this.guideDrag) return;
    this.guideDrag = null;
    this.updateCursor();
    this.invalidate();
  }

  /** 看得见的各页上的网格线（屏幕坐标）。 */
  private gridMarks(view: ViewState, pages: readonly PagePlacement[]): GridMarks[] {
    const { viewAids } = this.store.getState();
    const steps = viewAids.showGrid ? gridSteps(viewAids.grid, cssPxPerPt(view.zoom)) : null;
    if (!steps) return [];
    const visible = visibleDocRect(view, this.viewport);
    return pages.flatMap(({ docRect }) => {
      const shown = intersectRect(docRect, visible);
      if (!shown) return [];
      const left = shown.x - docRect.x;
      const top = shown.y - docRect.y;
      const xs = gridLines(docRect.width, steps, left, left + shown.width);
      const ys = gridLines(docRect.height, steps, top, top + shown.height);
      return [
        {
          page: docRectToScreen(view, docRect),
          x: xs.map((line) => ({
            ...line,
            at: docToScreen(view, { x: docRect.x + line.at, y: docRect.y }).x,
          })),
          y: ys.map((line) => ({
            ...line,
            at: docToScreen(view, { x: docRect.x, y: docRect.y + line.at }).y,
          })),
        },
      ];
    });
  }

  /** 看得见的各页上的参考线；拖着的那条画在现在的位置（拖到标尺上时不画）。 */
  private guideLines(view: ViewState, pages: readonly PagePlacement[]): ScreenLine[] {
    const doc = this.document;
    if (!doc || !this.store.getState().viewAids.showGuides) return [];
    const drag = this.guideDrag?.moved ? this.guideDrag : null;
    const moving = drag?.from;
    const hidden = moving && (drag.at || (this.hoverScreen && onRuler(this.hoverScreen)));
    const line = (rect: Rect, axis: GuideAxis, position: number): ScreenLine =>
      axis === 'x'
        ? {
            from: docToScreen(view, { x: rect.x + position, y: rect.y }),
            to: docToScreen(view, { x: rect.x + position, y: rect.y + rect.height }),
          }
        : {
            from: docToScreen(view, { x: rect.x, y: rect.y + position }),
            to: docToScreen(view, { x: rect.x + rect.width, y: rect.y + position }),
          };
    return pages.flatMap(({ page, docRect }) => {
      const snapshot = doc.snapshot.pages[page];
      const guides = snapshot ? guidesOnPage(doc.guides, snapshot) : [];
      const lines = guides
        .filter((guide) => !(hidden && guide.id === moving.id))
        .map((guide) => line(docRect, guide.axis, guide.position));
      if (drag?.at?.page === page) lines.push(line(docRect, drag.axis, drag.at.position));
      return lines;
    });
  }

  /** 吸住时的对齐线、等距标注（屏幕坐标）。 */
  private snapMarks(view: ViewState): { lines: ScreenLine[]; gaps: GapMark[] } {
    const unit = this.store.getState().settings.unit;
    const feedback = this.overlay?.snap ?? this.transformHint?.snap;
    if (!feedback) return { lines: [], gaps: [] };
    const lines = feedback.lines.map(({ axis, at, from, to }) =>
      axis === 'x'
        ? { from: docToScreen(view, { x: at, y: from }), to: docToScreen(view, { x: at, y: to }) }
        : { from: docToScreen(view, { x: from, y: at }), to: docToScreen(view, { x: to, y: at }) },
    );
    const gaps = feedback.gaps.map(({ axis, from, to, cross }) => {
      const at = (v: number) => (axis === 'x' ? { x: v, y: cross } : { x: cross, y: v });
      const start = docToScreen(view, at(from));
      const end = docToScreen(view, at(to));
      return {
        axis,
        from: axis === 'x' ? start.x : start.y,
        to: axis === 'x' ? end.x : end.y,
        cross: axis === 'x' ? start.y : start.x,
        label: lengthWithUnit(to - from, unit),
      };
    });
    return { lines, gaps };
  }

  /** 光标旁的数：拖对象时的 ΔX/ΔY、W/H，拖参考线时的位置。 */
  private measureMark(): { at: Point; text: string } | null {
    const at = this.hoverScreen;
    if (!at) return null;
    const unit = this.store.getState().settings.unit;
    const number = (pt: number) => lengthNumber(pt, unit);
    const drag = this.guideDrag;
    if (drag) {
      if (!drag.moved || !drag.at) return null;
      const label = drag.axis === 'x' ? t.measure.guideX : t.measure.guideY;
      return { at, text: format(label, { v: number(drag.at.position), unit }) };
    }
    const measure = this.overlay?.measure ?? this.transformHint?.measure;
    if (!measure) return null;
    const text =
      measure.kind === 'move'
        ? format(t.measure.move, { x: number(measure.dx), y: number(measure.dy), unit })
        : format(t.measure.size, { w: number(measure.width), h: number(measure.height), unit });
    return { at, text };
  }

  // ---------- 拖动预览（方案 3.2） ----------
  //
  // 拖动（拖控制点缩放、旋转、斜切、自由变换也一样）一开始，向瓦片来源要两层：去掉被拖对象的底图，和只有被拖
  // 对象的透明图层。两层到齐之前照旧画虚线框；到齐之后每一帧只是把对象层挪到（缩放到、按矩阵画到）新的位置叠在
  // 底图上，不再向引擎要任何东西。松手后预览留着，等这一页重画好的瓦片到齐再撤，中间不会闪回原来的位置。

  /**
   * 这一帧分层预览要画什么：自由变换的框、旋转和斜切的变换（文档坐标里的矩阵），或者拖动、缩放后各个对象的外框。
   * 什么也不画时是 null。自由变换刚进来还没动过时也不起分层：页面平常的样子就是对的。
   */
  private previewSource(): PreviewSource | null {
    const session = this.transformSession;
    if (session) {
      const { matrix } = session.pose;
      if (isIdentity(matrix) && !this.dragLayers) return null;
      return { ids: session.ids, matrix, rects: null };
    }
    const transform = this.overlay?.transform;
    if (transform) return { ids: transform.ids, matrix: transform.matrix, rects: null };
    const rects = this.overlay?.preview;
    return rects ? { ids: [...rects.keys()], matrix: null, rects } : null;
  }

  /** 每一帧开头：按工具的拖动状态起、停两层瓦片。 */
  private syncDragLayers(plan: RenderPlan, now: number): void {
    const source = this.previewSource();
    let layers = this.dragLayers;

    // 松手之后留着的预览：新瓦片到齐了（或者等不到了）就撤；这时又拖起别的来也撤
    if (layers && this.dragHeld) {
      if (!source && !this.dragSettled(layers, plan, now)) return;
      this.endDragLayers();
      layers = null;
    }
    // 拖动中：取消了、换了对象、缩放档变了、有瓦片没渲染出来
    if (
      layers &&
      (!source ||
        !sameIds(layers.objects, source.ids) ||
        layers.level !== plan.targetLevel ||
        layers.failed ||
        this.renderer?.isLost)
    ) {
      // 渲染不出来的话这一次拖动不再试；缩放档变了则按新的档位重新来
      if (source && layers.failed) this.dragGaveUp = source.ids;
      this.endDragLayers();
      layers = null;
    }
    if (!source) {
      this.dragGaveUp = null;
      return;
    }
    if (!layers) {
      if (this.dragGaveUp && sameIds(this.dragGaveUp, source.ids)) return;
      layers = this.startDragLayers(source.ids, plan);
      if (!layers) {
        this.dragGaveUp = source.ids;
        return;
      }
    }
    const { matrix, rects } = source;
    this.dragMatrix = matrix;
    this.dragTo = matrix ? transformRect(matrix, this.dragFrom!) : unionRects([...rects!.values()]);
    // 拖动途中视口挪了（滚轮）：这一页新露出来的部分补要底图
    layers.requestBase(this.visibleLayerSpecs(layers.page, layers.level));
  }

  /** 起两层瓦片。这一次拖动做不了分层预览时返回 null，画布照旧画虚线框。 */
  private startDragLayers(ids: readonly string[], plan: RenderPlan): DragLayers | null {
    const doc = this.document;
    const renderer = this.renderer;
    // 只对交给修改入口的文档（引擎打开的）做；瓦片来源要能按层渲染
    if (!doc || !this.editor || !this.provider.layers || !renderer || renderer.isLost) return null;
    if (ids.length === 0 || ids.length > MAX_LAYER_OBJECTS) return null;
    const refs: ObjectRef[] = [];
    for (const id of ids) {
      const ref = this.objectById(id);
      if (!ref) return null;
      refs.push(ref);
    }
    // 两层是按页渲染的：选区跨页时不做
    const page = refs[0]!.page;
    if (refs.some((ref) => ref.page !== page)) return null;
    const from = unionRects(refs.map((ref) => ref.docRect));
    if (!from) return null;
    const level = plan.targetLevel;
    const baseSpecs = this.visibleLayerSpecs(page, level);
    // 对象层盖住对象现在所在的地方，四周多留一圈。对象比视口大很多时只取视口周围各一个视口的范围：
    // 拖动中够得着的基本就是这些
    const margin = LAYER_MARGIN_PX / levelPxPerPt(level);
    const visible = visibleDocRect(this.view, this.viewport);
    const reach: Rect = {
      x: visible.x - visible.width,
      y: visible.y - visible.height,
      width: visible.width * 3,
      height: visible.height * 3,
    };
    const region = intersectRect(
      {
        x: from.x - margin,
        y: from.y - margin,
        width: from.width + 2 * margin,
        height: from.height + 2 * margin,
      },
      reach,
    );
    if (!region) return null;
    const pageRect = this.layout.pageRect(page);
    const objectSpecs = layerTileSpecs(
      this.layout.pageSize(page),
      page,
      level,
      translateRect(region, -pageRect.x, -pageRect.y),
    );
    if (baseSpecs.length === 0 || objectSpecs.length === 0) return null;
    if (objectSpecs.length > MAX_OBJECT_TILES) return null;

    const layers = new DragLayers({
      provider: this.provider,
      page,
      level,
      objects: ids,
      hidden: this.hiddenLayer(page)?.objects ?? [],
      documentVersion: doc.snapshot.version,
      upload: (pixels, width, height) => renderer.uploadTexture(pixels, width, height),
      release: (texture) => renderer.deleteTexture(texture),
      onChange: () => this.invalidate(),
    });
    layers.requestBase(baseSpecs);
    layers.requestObjects(objectSpecs);
    this.dragLayers = layers;
    this.dragFrom = from;
    this.dragTo = from;
    this.dragMatrix = null;
    this.dragHeld = null;
    return layers;
  }

  /** 一页在视口里的那部分，在 `level` 档位下的瓦片。 */
  private visibleLayerSpecs(page: number, level: number): TileRequestSpec[] {
    const pageRect = this.layout.pageRect(page);
    const visible = intersectRect(visibleDocRect(this.view, this.viewport), pageRect);
    if (!visible) return [];
    return layerTileSpecs(
      this.layout.pageSize(page),
      page,
      level,
      translateRect(visible, -pageRect.x, -pageRect.y),
    );
  }

  /** 两层到齐之后：底图盖在这一页平常的瓦片上面，对象层画在被拖到的位置。 */
  private drawDragLayers(r: GlTileRenderer, view: ViewState, scale: number): void {
    const layers = this.dragLayers;
    const from = this.dragFrom;
    const to = this.dragTo;
    const matrix = this.dragMatrix;
    if (!layers?.ready || !from || !to) return;
    // 自由变换退回原样时页面平常的样子就是对的（两层叠起来反而会把对象挪到最上面）
    if (matrix && isIdentity(matrix)) return;
    const pageRect = this.layout.pageRect(layers.page);
    const toDoc = (tile: Rect) => translateRect(tile, pageRect.x, pageRect.y);
    // 拖的是复制品时原来的对象不动：页面平常的样子就是底图
    const copying = this.dragHeld ? this.dragHeld.copy : this.overlay?.copy === true;
    for (const tile of copying ? [] : layers.base()) {
      r.drawQuad(
        tileDeviceRect(toDoc(tile.pageRect), pageRect, view, scale),
        tile.texture as WebGLTexture,
      );
    }
    // 转过、斜过、翻过的：每块瓦片按四个角画成平行四边形
    if (matrix && !isUprightScale(matrix)) {
      const device = (x: number, y: number): Point => {
        const p = applyMatrix(matrix, x, y);
        return { x: (p.x - view.x) * scale, y: (p.y - view.y) * scale };
      };
      for (const tile of layers.objectLayer()) {
        const docRect = toDoc(tile.pageRect);
        const origin = device(docRect.x, docRect.y);
        const right = device(docRect.x + docRect.width, docRect.y);
        const down = device(docRect.x, docRect.y + docRect.height);
        r.drawParallelogram(
          origin,
          { x: right.x - origin.x, y: right.y - origin.y },
          { x: down.x - origin.x, y: down.y - origin.y },
          tile.texture as WebGLTexture,
        );
      }
      return;
    }
    const resized =
      Math.abs(to.width - from.width) > 1e-6 || Math.abs(to.height - from.height) > 1e-6;
    // 只是挪动：偏移取整到设备像素，对象层和渲染出来时一样清楚
    const dx = Math.round((to.x - from.x) * scale);
    const dy = Math.round((to.y - from.y) * scale);
    for (const tile of layers.objectLayer()) {
      const docRect = toDoc(tile.pageRect);
      if (resized) {
        // 缩放：把这块瓦片按“原来的外框 → 现在的外框”拉伸。相邻瓦片共用一条边，不各自取整，免得出缝
        const mapped = mapRectBetween(docRect, from, to);
        r.drawQuad(
          {
            x: (mapped.x - view.x) * scale,
            y: (mapped.y - view.y) * scale,
            width: mapped.width * scale,
            height: mapped.height * scale,
          },
          tile.texture as WebGLTexture,
        );
      } else {
        const rect = tileDeviceRect(docRect, pageRect, view, scale);
        r.drawQuad({ ...rect, x: rect.x + dx, y: rect.y + dy }, tile.texture as WebGLTexture);
      }
    }
  }

  /**
   * 松手了，修改正要交给修改入口。预览已经在用的话留着它，`to` 是被拖对象（`copy` 时是复制品）最后的外框；
   * 还没准备好就不留了（之后到的瓦片可能是修改之后渲染的，位置对不上）。旋转、斜切、自由变换时给 `matrix`。
   */
  private holdDragLayers(
    ids: readonly string[],
    to: Rect,
    copy = false,
    matrix: Matrix | null = null,
  ): void {
    const layers = this.dragLayers;
    const from = this.dragFrom;
    if (!layers) return;
    // 上一次松手留下的预览还在，这又来了一次修改（比如紧接着按方向键）：那份预览已经对不上了
    if (this.dragHeld || !layers.ready || !from || !sameIds(layers.objects, ids)) {
      this.endDragLayers();
      return;
    }
    // 复制时原来的对象不动，新对象还没有编号：只等这一页重画好
    const expected = new Map<string, Rect>();
    for (const id of copy ? [] : ids) {
      const ref = this.objectById(id);
      if (!ref) continue;
      const rect = matrix
        ? transformRect(matrix, ref.docRect)
        : mapRectBetween(ref.docRect, from, to);
      expected.set(id, rect);
    }
    this.dragTo = to;
    this.dragMatrix = matrix;
    this.dragHeld = {
      revision: this.document?.snapshot.pages[layers.page]?.revision,
      deadline: performance.now() + HOLD_LIMIT_MS,
      expected,
      exact: matrix === null || isAxisAligned(matrix),
      copy,
    };
  }

  /** Alt 拖动松手：在同一页上复制一份到拖到的地方。预览留着，等这一页重画好；复制不成就撤掉。 */
  private duplicateDragged(ids: readonly string[], dx: number, dy: number): void {
    this.altDragged = true;
    if (this.editor && this.dragFrom) {
      this.holdDragLayers(ids, translateRect(this.dragFrom, dx, dy), true);
    }
    const held = this.dragHeld;
    duplicateObjects(this.store, this.documentId, ids, this.editor, { x: dx, y: dy }, () => {
      if (held && this.dragHeld === held) this.endDragLayers();
    });
  }

  /** 松手之后留着的预览可以撤了吗。 */
  private dragSettled(layers: DragLayers, plan: RenderPlan, now: number): boolean {
    const held = this.dragHeld;
    if (!held || layers.failed || now > held.deadline) return true;
    const repainted = this.document?.snapshot.pages[layers.page]?.revision !== held.revision;
    // 对象不在该在的位置上：修改被拒绝了、撤回了，或者引擎给的结果不一样
    for (const [id, expected] of held.exact || !repainted ? held.expected : []) {
      const ref = this.objectById(id);
      if (!ref || !rectsClose(ref.docRect, expected, HOLD_TOLERANCE_PT)) return true;
    }
    // 这一页重画过了，而且视口里它的瓦片都换成了新的
    return repainted && !plan.missing.some((spec) => spec.key.page === layers.page);
  }

  private endDragLayers(): void {
    const layers = this.dragLayers;
    if (!layers) return;
    this.lastDrag = this.describeDrag(layers);
    layers.dispose();
    this.dragLayers = null;
    this.dragFrom = null;
    this.dragTo = null;
    this.dragMatrix = null;
    this.dragHeld = null;
    this.invalidate();
  }

  private describeDrag(layers: DragLayers): DragPreviewInfo {
    const counts = layers.counts;
    return {
      ready: layers.ready,
      readyMs: layers.readyMs,
      baseTiles: counts.base,
      objectTiles: counts.objects,
      held: this.dragHeld !== null,
    };
  }

  // ---------- 工具上下文与副作用 ----------

  /** 这一页的瓦片要去掉的对象（图层面板里隐藏的）；没有时为 undefined。 */
  private hiddenLayer(page: number): TileLayer | undefined {
    const doc = this.document;
    const snapshot = doc?.snapshot.pages[page];
    const objects = snapshot ? hiddenOnPage(doc.hidden, snapshot) : [];
    return objects.length > 0 ? { mode: 'without', objects } : undefined;
  }

  /**
   * 交给工具的页面：隐藏的对象拿掉，锁定的标上 `locked`，点选、框选、全选就都跳过它们。
   * 按快照和两份记录缓存，指针每动一下都要用。
   */
  private toolPages(): readonly PageSnapshot[] {
    const doc = this.document;
    if (!doc) return [];
    const { snapshot, hidden, locked } = doc;
    const cached = this.toolPagesCache;
    if (
      cached &&
      cached.snapshot === snapshot &&
      cached.hidden === hidden &&
      cached.locked === locked
    ) {
      return cached.pages;
    }
    const hiddenIds = new Set(hidden ?? []);
    const lockedIds = new Set(locked ?? []);
    const pages =
      hiddenIds.size === 0 && lockedIds.size === 0
        ? snapshot.pages
        : snapshot.pages.map((page) =>
            page.objects.some((o) => hiddenIds.has(o.id) || lockedIds.has(o.id))
              ? {
                  ...page,
                  objects: page.objects
                    .filter((o) => !hiddenIds.has(o.id))
                    .map((o) => (lockedIds.has(o.id) ? { ...o, locked: true } : o)),
                }
              : page,
          );
    this.toolPagesCache = { snapshot, hidden, locked, pages, uiLocked: lockedIds };
    return pages;
  }

  /** 进到编组里面时给工具的范围：这一层里的对象和它们的外框（文档坐标）。 */
  private toolScope(): ToolContext['scope'] {
    const doc = this.document;
    const scope = doc?.groupScope;
    if (!doc || !scope || scope.page >= this.layout.pageCount) return undefined;
    const { snapshot } = doc;
    const layout = this.layout;
    const cached = this.toolScopeCache;
    if (cached?.snapshot === snapshot && cached.scope === scope && cached.layout === layout) {
      return cached.value;
    }
    const members = scopeMembers(snapshot.pages, scope);
    const box = unionRects(members.map((object) => object.bbox));
    const pageRect = layout.pageRect(scope.page);
    const value = box
      ? {
          page: scope.page,
          members: new Set(members.map((object) => object.id)),
          bounds: translateRect(box, pageRect.x, pageRect.y),
        }
      : undefined;
    this.toolScopeCache = { snapshot, scope, layout, value };
    return value;
  }

  private toolContext(): ToolContext {
    const doc = this.document;
    const view = this.view;
    const pages = this.toolPages();
    const scope = this.toolScope();
    const uiLocked = this.toolPagesCache?.uiLocked;
    const { viewAids } = this.store.getState();
    return {
      view,
      viewport: this.viewport,
      layout: this.layout,
      pages,
      hitTester: linearHitTester,
      selection: doc?.selection ?? [],
      objectById: (id) => this.objectById(id),
      docToScreen: (p) => docToScreen(view, p),
      screenToDoc: (p) => screenToDoc(view, p),
      options: this.store.getState().toolOptions,
      shapeKind: this.store.getState().shapeSettings.shape,
      expand: (ids) => this.units(ids),
      addBlocked: (page) => addBlockedByPage(this.document, page),
      ...(doc?.permissions ? { permissions: doc.permissions } : {}),
      ...(doc
        ? {
            limits: {
              distort: (ids: readonly string[]) => distortReason(doc, ids, this.editor !== null),
              rotate: (ids: readonly string[]) => rotateReason(doc, ids, this.editor !== null),
              uniform: (ids: readonly string[]) => uniformReason(doc, ids),
            },
          }
        : {}),
      ...(scope ? { scope } : {}),
      ...(uiLocked?.size ? { uiLocked } : {}),
      ...(viewAids.snap ? { snap: this.snapFor(viewAids.snapTo) } : {}),
    };
  }

  /** 点到这些对象时要一起选中的（编组、进到的那一层）。 */
  private units(ids: readonly string[]): readonly string[] {
    const doc = this.document;
    return doc ? expandToUnits(doc.snapshot.pages, ids, doc.groupScope) : ids;
  }

  private objectById(id: string): ObjectRef | undefined {
    const doc = this.document;
    const found = doc && findObject(doc, id);
    if (!found || found.page >= this.layout.pageCount) return undefined;
    const pageRect = this.layout.pageRect(found.page);
    return {
      page: found.page,
      object: found.object,
      docRect: translateRect(found.object.bbox, pageRect.x, pageRect.y),
    };
  }

  /** 把对象按所在的页分组（页序号 → 对象 id），找不到的对象略过。 */
  private idsByPage(ids: readonly string[]): Map<number, string[]> {
    const pages = new Map<number, string[]>();
    for (const id of ids) {
      const ref = this.objectById(id);
      if (!ref) continue;
      const list = pages.get(ref.page);
      if (list) list.push(id);
      else pages.set(ref.page, [id]);
    }
    return pages;
  }

  /** 把文档坐标里的一个变换交给修改入口：按页分开，各页换成自己的页面坐标里的矩阵。 */
  private transformViaEditor(
    editor: DocumentEditor,
    ids: readonly string[],
    inDocument: Matrix,
  ): void {
    const changes: PageTransform[] = [];
    for (const [page, pageIds] of this.idsByPage(ids)) {
      changes.push({
        page,
        ids: pageIds,
        matrix: documentTransformToPage(inDocument, this.layout.pageRect(page)),
      });
    }
    if (changes.length > 0) editor.transformObjects(changes);
  }

  private hitAt(screen: Point): string | null {
    return this.document ? hitObjectAtScreen(this.toolContext(), screen) : null;
  }

  private applyEffects(effects: readonly ToolEffect[]): void {
    const state = this.store.getState();
    for (const effect of effects) {
      switch (effect.type) {
        case 'setSelection':
          state.setSelection(this.documentId, effect.ids);
          break;
        case 'leaveGroup':
          state.setGroupScope(this.documentId, null);
          break;
        case 'moveObjects':
          if (this.editor) {
            // 拖动预览在用的话留着它，等重画好的瓦片到齐（要赶在快照被改之前记下预期的位置）
            if (this.dragFrom) {
              this.holdDragLayers(effect.ids, translateRect(this.dragFrom, effect.dx, effect.dy));
            }
            this.transformViaEditor(
              this.editor,
              effect.ids,
              translationMatrix(effect.dx, effect.dy),
            );
          } else {
            state.moveObjects(this.documentId, effect.ids, effect.dx, effect.dy);
          }
          break;
        case 'duplicateObjects':
          this.duplicateDragged(effect.ids, effect.dx, effect.dy);
          break;
        case 'resizeObjects': {
          if (this.editor) {
            const ids = [...effect.rects.keys()];
            this.holdDragLayers(ids, effect.to);
            this.transformViaEditor(this.editor, ids, rectToRectMatrix(effect.from, effect.to));
            break;
          }
          const local = new Map<string, Rect>();
          for (const [id, docRect] of effect.rects) {
            const ref = this.objectById(id);
            if (!ref) continue;
            const pageRect = this.layout.pageRect(ref.page);
            local.set(id, translateRect(docRect, -pageRect.x, -pageRect.y));
          }
          state.resizeObjects(this.documentId, local);
          break;
        }
        case 'rotateObjects':
          // 模拟文档的对象只有轴对齐的包围盒，转不了；引擎的文档绕选区中心转，和移动、缩放一样是一条变换
          if (this.editor) {
            const matrix = rotationMatrix(effect.center, effect.degrees);
            this.transformHeld(this.editor, effect.ids, matrix);
          }
          break;
        case 'transformObjects':
          if (this.editor) this.transformHeld(this.editor, effect.ids, effect.matrix);
          break;
        case 'status':
          state.setStatusMessage(effect.message, 'warning');
          break;
        case 'askPermission': {
          if (this.commitOnly) break;
          // 弹出密码框以后，这一下的抬起画布收不到
          this.pointerDown = false;
          const { need, page, resume } = effect;
          const later =
            resume &&
            (() => {
              if (!this.disposed) this.applyEffects([resume]);
            });
          permitted(this.store, this.documentId, need, later, { pages: [page] });
          break;
        }
        case 'deleteObjects':
          // 选中的里有骑缝章的分片时先问用户（外壳弹确认框），回答之前什么也不删；
          // 问的时候对象还在，工具临时记着的“删掉之后的选区”作废，免得取消之后再按一次 Delete 没有反应
          if (!requestDelete(this.store, this.documentId, effect.ids, this.editor)) {
            this.tools.forgetSelectionOverride();
          }
          break;
        case 'cropPage':
          // 模拟文档没有可见区域可改
          if (this.editor?.cropPage) this.editor.cropPage(effect.page, effect.rect);
          else state.setStatusMessage(t.status.cropUnavailable);
          break;
        case 'insertShape':
          this.insertShape(effect.page, effect.shape, effect.from, effect.to);
          break;
        case 'pickColor':
          if (!this.commitOnly) this.pickColor(effect.page, effect.at, effect.alt);
          break;
        case 'editText': {
          if (this.commitOnly) break;
          const target = this.objectById(effect.id);
          if (target) this.beginTextEdit(target, this.hoverScreen ?? undefined);
          break;
        }
        case 'newText':
          if (!this.commitOnly || effect.box) this.openNewText(effect.page, effect.at, effect.box);
          break;
        case 'resizeBox':
          this.resizeBox(effect);
          break;
        case 'setView':
          this.setView(effect.view);
          break;
        case 'setTool':
          state.setTool(effect.tool);
          break;
        case 'overlay':
          this.overlay = effect.overlay;
          break;
        case 'cursor':
          this.setCursor(effect.cursor);
          break;
      }
    }
  }

  /** 旋转、斜切、自由变换的修改：预览留着等重画好，再交给修改入口。 */
  private transformHeld(editor: DocumentEditor, ids: readonly string[], matrix: Matrix): void {
    if (this.dragFrom) {
      this.holdDragLayers(ids, transformRect(matrix, this.dragFrom), false, matrix);
    }
    this.transformViaEditor(editor, ids, matrix);
  }

  /** 画一个形状，样子照现在的形状设置。模拟文档画不了。 */
  private insertShape(page: number, shape: ShapeKind, from: Point, to: Point): void {
    const state = this.store.getState();
    if (!this.editor?.insertShape) {
      state.setStatusMessage(t.status.shapeUnavailable);
      return;
    }
    const request = shapeRequest({ ...state.shapeSettings, shape }, from, to);
    // 组件面板上的形状只有线条和矩形，画成了记进“最近使用”（圆角矩形、椭圆不记）
    const placed =
      shape === 'line' || shape === 'rect'
        ? () => this.store.getState().noteComponentUsed(shape)
        : undefined;
    this.editor.insertShape(page, request, undefined, placed);
  }

  /**
   * 吸管：吸这一页上这个点（页面坐标）的颜色，用到按下时的选区上（没有选区时用到形状工具上），`alt` 时用到另一样。
   * 引擎问回来之前又点了的话，只用后点的那一次。
   */
  private pickColor(page: number, at: Point, alt: boolean): void {
    const state = this.store.getState();
    const role = alt ? otherRole(state.paintRole) : state.paintRole;
    const selection = state.documents[this.documentId]?.selection ?? [];
    const sequence = ++this.pickSequence;
    const current = () => sequence === this.pickSequence && !this.disposed;
    if (!this.editor?.pickColor) {
      // 模拟文档：取点上那个对象的填充色；点上没有对象什么也不做
      const color = this.mockColorAt(page, at);
      if (color) this.usePicked(color, role, selection);
      return;
    }
    const scale = cssPxPerPt(this.view.zoom) * this.dpr;
    this.editor.pickColor(page, at, scale).then(
      (picked) => {
        if (current()) this.usePicked(picked.color, role, selection);
      },
      (error: unknown) => {
        if (!current()) return;
        const message = format(t.colors.pickFailed, { reason: reasonOf(error) });
        this.store.getState().setStatusMessage(message, 'warning');
      },
    );
  }

  /** 吸到了：记下来（选项栏里显示），用到选区或形状工具上，状态栏说一声。 */
  private usePicked(color: AppColor, role: PaintRole, selection: readonly string[]): void {
    this.store.getState().setLastPicked(color);
    applyColor({
      store: this.store,
      documentId: this.documentId,
      editor: this.editor ?? undefined,
      selection,
      role,
      color,
      done: (result) => this.store.getState().setStatusMessage(pickedMessage(color, result)),
      failed: (reason) =>
        this.store.getState().setStatusMessage(pickRefusedMessage(color, reason), 'warning'),
    });
  }

  private mockColorAt(page: number, at: Point): AppColor | null {
    const shown = this.toolPages()[page];
    if (!shown) return null;
    const object = linearHitTester.hitPoint(shown, at, 3 / cssPxPerPt(this.view.zoom));
    const fill = object ? mockStyle(object).fill : null;
    return fill ? { hex: fill } : null;
  }

  private updateCursor(): void {
    const cursor = this.currentCursor();
    this.setCursor(cursor);
    // 悬在缩放控制点上、宽高只能一起改时说为什么；停在编号检查的虚线框上时说校验位应为几
    const resizing = cursor.endsWith('-resize') && !GUIDE_CURSORS.has(cursor);
    const hint = resizing ? this.uniformHint() : this.markHover() || this.numberHover();
    if (this.overlayCanvas.title !== hint) this.overlayCanvas.title = hint;
  }

  /** 光标停在编号检查的虚线框上时的说明（框只画在叠加层上，不挡点击）；没停在上面、按着鼠标时是空的。 */
  private numberHover(): string {
    const screen = this.pointerDown ? null : this.hoverScreen;
    if (!screen || !this.store.getState().viewAids.markNumbers) return '';
    const hit = this.layout.pageAtPoint(screenToDoc(this.view, screen));
    const number = hit ? numberAt(this.document, hit.index, hit.local) : undefined;
    return number ? numberHint(number) : '';
  }

  private uniformHint(): string {
    if (this.tools.effective !== 'select') return '';
    const session = this.transformSession;
    if (session) return session.uniform ?? '';
    const doc = this.document;
    return doc ? (uniformReason(doc, doc.selection) ?? '') : '';
  }

  private currentCursor(): string {
    if (this.guideDrag) return guideCursor(this.guideDrag.axis);
    const hover = this.pointerDown ? null : this.hoverScreen;
    const ruler = hover ? rulerAxis(hover) : null;
    if (ruler) return guideCursor(ruler);
    if (this.store.getState().placing) {
      const hovered = this.hoverScreen ? this.addBlockedAt(this.hoverScreen) : null;
      return hovered === null ? 'copy' : 'not-allowed';
    }
    if (this.ordering) {
      return this.hoverScreen && this.fieldAt(this.hoverScreen) ? 'pointer' : 'default';
    }
    const session = this.transformSession;
    if (session && this.tools.effective === 'select') {
      const context = this.transformContext(session);
      return transformCursor(this.transformState, context, this.hoverScreen, this.ctrlHeld);
    }
    if (hover && this.tools.effective === 'select') {
      const guide = this.guideAt(hover);
      if (guide) return guideCursor(guide.guide.axis);
    }
    return this.tools.cursor(this.toolContext(), this.hoverScreen);
  }

  /**
   * 拖控制点改有框的文本：改框的宽、高（字号不变）。框的大小是组件自己坐标里的，页面上的大小除掉整体放大
   * 倍数；拖左边、上边时左上角一起挪，算一步。
   */
  private resizeBox(effect: Extract<ToolEffect, { type: 'resizeBox' }>): void {
    const ref = this.objectById(effect.id);
    const component = ref?.object.component;
    const scale = component?.box?.scale;
    if (!ref || !component || scale === undefined || !boxSettings(component.values)) return;
    const { from, to } = effect;
    const points = (value: number) => roundBoxLength(value / scale);
    // 只改真的变了的那一项。框高只在拖上下的边时改：原来不限高的这时变成限高
    const extra: Record<string, number> = {};
    if (Math.abs(to.width - from.width) > 1e-6) extra.boxWidth = points(to.width);
    if (effect.vertical && Math.abs(to.height - from.height) > 1e-6) {
      extra.boxHeight = points(to.height);
    }
    const origin = this.layout.pageRect(ref.page);
    const at =
      to.x === from.x && to.y === from.y ? undefined : { x: to.x - origin.x, y: to.y - origin.y };
    if (this.editor) this.editor.updateComponent(effect.id, { extra }, undefined, at);
    else this.store.getState().updateComponent(this.documentId, effect.id, { extra }, at);
  }

  private setCursor(cursor: string): void {
    if (cursor === this.cursor) return;
    this.cursor = cursor;
    this.overlayCanvas.style.cursor = cursor;
  }
}

/**
 * 一页上的填写顺序现在能动什么：字段按顺序的编号、改不了的（只能叠加内容的页上原有的组件：不给它们编号）、这些改不了
 * 的里有没有带着编号的（有的话这一页的顺序整个动不了）。
 */
function orderState(page: PageSnapshot): {
  readonly fields: string[];
  readonly frozen: ReadonlySet<string>;
  readonly numbered: boolean;
} {
  const originals = page.overlayOnly ? page.objects.filter((o) => isField(o) && !o.added) : [];
  return {
    fields: fieldsInOrder(page.objects).map((object) => object.id),
    frozen: new Set(originals.map((o) => o.id)),
    numbered: originals.some((o) => o.component!.field?.tab !== undefined),
  };
}

/** 引擎拒绝的原因（可以直接显示）。 */
function reasonOf(error: unknown): string {
  return typeof error === 'object' && error !== null && 'message' in error
    ? String(error.message)
    : String(error);
}

function buildLayout(snapshot: DocumentSnapshot | undefined): PageLayout {
  return new PageLayout(
    snapshot ? snapshot.pages.map((p) => ({ width: p.width, height: p.height })) : [],
  );
}

/**
 * 这一页的画面变了没有、变了哪里：`null` 没变；`'page'` 整页重画；矩形（页面坐标，pt）只重画和它相交的瓦片。
 * 给了修订号的页只看修订号，修订号正是从上一个变过来、又说了变的是哪一块（`damage`），就只重画那一块；
 * 没给修订号的（模拟文档）页面对象换了就算整页变了。
 */
export function repaintedArea(before: PageSnapshot, after: PageSnapshot): Rect | 'page' | null {
  if (before === after) return null;
  if (before.revision === undefined && after.revision === undefined) return 'page';
  if (before.revision === after.revision) return null;
  return after.damage && after.damage.since === before.revision ? after.damage.rect : 'page';
}

function pagesResized(a: DocumentSnapshot, b: DocumentSnapshot): boolean {
  for (let i = 0; i < a.pages.length; i++) {
    const pa = a.pages[i]!;
    const pb = b.pages[i]!;
    if (pa.width !== pb.width || pa.height !== pb.height) return true;
  }
  return false;
}

/** 一页上隐藏的对象，按层级从下到上。 */
function hiddenOnPage(hidden: readonly string[] | undefined, page: PageSnapshot): string[] {
  if (!hidden || hidden.length === 0) return [];
  const set = new Set(hidden);
  return page.objects.filter((object) => set.has(object.id)).map((object) => object.id);
}

/** 两组对象 id 是不是同一组（顺序也一样）。 */
function sameIds(a: readonly string[], b: readonly string[]): boolean {
  // 变换时每一帧比的常是同一个数组
  return a === b || (a.length === b.length && a.every((id, i) => id === b[i]));
}

/** 两个矩形的四条边都相差不超过 `tolerance`。 */
function rectsClose(a: Rect, b: Rect, tolerance: number): boolean {
  return (
    Math.abs(a.x - b.x) <= tolerance &&
    Math.abs(a.y - b.y) <= tolerance &&
    Math.abs(a.x + a.width - (b.x + b.width)) <= tolerance &&
    Math.abs(a.y + a.height - (b.y + b.height)) <= tolerance
  );
}

/** 文档矩形 → 设备像素矩形 */
function deviceRect(r: Rect, view: ViewState, scale: number): Rect {
  const x = Math.round((r.x - view.x) * scale);
  const y = Math.round((r.y - view.y) * scale);
  return {
    x,
    y,
    width: Math.round((r.x + r.width - view.x) * scale) - x,
    height: Math.round((r.y + r.height - view.y) * scale) - y,
  };
}

/** 瓦片矩形：以页面左上角的整数像素为基准，档位与缩放一致时正好落在像素格上 */
function tileDeviceRect(tile: Rect, pageRect: Rect, view: ViewState, scale: number): Rect {
  const originX = Math.round((pageRect.x - view.x) * scale);
  const originY = Math.round((pageRect.y - view.y) * scale);
  return {
    x: originX + (tile.x - pageRect.x) * scale,
    y: originY + (tile.y - pageRect.y) * scale,
    width: tile.width * scale,
    height: tile.height * scale,
  };
}
